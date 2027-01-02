//! Phase 7E integration coverage for provider management wired through the
//! production runtime seam with offline injected fakes (ADR 0080).

use mote::headless::PreparedRoute;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::stream;
use mote::contracts::{
    CancelToken, Fault, Message, Model, ModelError, Pending, Reply, Request, ResultOf, Stop,
};
use mote::effort::{EffortLevel, EffortSupport};
use mote::headless::ProviderActions;
use mote::providers::auth::{
    AccountRecord, AccountSignOut, AccountSource, AuthFailure, ModelDiscovery, TokenRefresher,
};
use mote::providers::catalog::management::{CATALOG_CACHE_FILE, ModelKey, SettingsError};
use mote::providers::endpoints::Endpoints;
use mote::providers::openai::OpenAiDecoder;
use mote::providers::opencode_go::{
    DEEPSEEK_V4_1_FLASH_MODEL_ID, GoCatalog, GoModelDiscovery, GoModelSpec, GoProtocol,
};
use mote::providers::transport::{
    ByteStream, Transport, TransportError, TransportRequest, TransportResponse,
};
use mote::terminal::frontend::picker::ProviderActionReply;
use tempfile::TempDir;
use tokio::sync::watch;

#[path = "../src/launcher.rs"]
#[expect(dead_code, reason = "this suite uses part of the binary's launcher")]
mod launcher;
use launcher::runtime::{BrowserLogin, Runtime, RuntimeDeps};

const CHATGPT: &str = "chatgpt";
const API_KEY: &str = "api-key";

/// A runtime whose settings, accounts and cache all live under `root`.
fn open_at(
    root: PathBuf,
    conversation: String,
    headless: bool,
    deps: RuntimeDeps,
) -> Result<Arc<Runtime>, SettingsError> {
    Runtime::open_paths(
        root.clone(),
        root.clone(),
        root,
        conversation,
        headless,
        deps,
    )
}

async fn within<F: std::future::Future>(future: F) -> Result<F::Output, ()> {
    tokio::time::timeout(Duration::from_secs(15), future)
        .await
        .map_err(|_| ())
}

fn openai_sse(text: &str) -> String {
    format!(
        "event: response.output_text.delta\ndata: {{\"type\":\"response.output_text.delta\",\"delta\":\"{text}\"}}\n\n\
         event: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-test\",\"output\":[{{\"type\":\"message\",\"id\":\"msg_1\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"{text}\"}}]}}]}}}}\n\n"
    )
}

fn go_sse(text: &str) -> String {
    format!(
        "data: {{\"id\":\"chatcmpl_go_1\",\"object\":\"chat.completion.chunk\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":\"{text}\"}},\"finish_reason\":null}}]}}\n\n\
         data: {{\"id\":\"chatcmpl_go_1\",\"object\":\"chat.completion.chunk\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
         data: {{\"id\":\"chatcmpl_go_1\",\"object\":\"chat.completion.chunk\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[],\"usage\":{{\"prompt_tokens\":1,\"completion_tokens\":1,\"total_tokens\":2}}}}\n\n\
         data: [DONE]\n\n"
    )
}

fn response(body: String) -> TransportResponse {
    TransportResponse {
        status: 200,
        headers: Vec::new(),
        body: Box::pin(stream::iter(vec![Ok(body.into_bytes())])) as ByteStream,
    }
}

#[derive(Clone)]
struct Capture {
    connection: String,
    route: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

struct TestTransport {
    replies: Mutex<VecDeque<TransportResponse>>,
    captures: Mutex<Vec<Capture>>,
}

impl TestTransport {
    fn new() -> Arc<TestTransport> {
        Arc::new(TestTransport {
            replies: Mutex::new(VecDeque::new()),
            captures: Mutex::new(Vec::new()),
        })
    }

    fn push(&self, body: String) {
        self.replies.lock().unwrap().push_back(response(body));
    }

    fn captures(&self) -> Vec<Capture> {
        self.captures.lock().unwrap().clone()
    }

    fn header(&self, name: &str) -> Option<String> {
        self.captures().first().and_then(|capture| {
            capture
                .headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.clone())
        })
    }
}

impl Transport for TestTransport {
    fn send<'a>(
        &'a self,
        req: TransportRequest,
    ) -> Pending<'a, Result<TransportResponse, TransportError>> {
        let reply = self.replies.lock().unwrap().pop_front();
        self.captures.lock().unwrap().push(Capture {
            connection: req.connection_id,
            route: req.route,
            headers: req.headers,
            body: req.body,
        });
        Box::pin(async move {
            reply.ok_or_else(|| TransportError::transient("no_reply", "scripted transport empty"))
        })
    }
}

struct AuthState {
    accounts: Vec<AccountRecord>,
    discovery: HashMap<String, Result<Vec<String>, AuthFailure>>,
    browser_failure: Option<AuthFailure>,
}

struct FakeAuth {
    state: Mutex<AuthState>,
    accounts_calls: AtomicUsize,
    discovery_calls: AtomicUsize,
    sign_out_calls: Mutex<Vec<String>>,
    browser_calls: AtomicUsize,
    discovery_gate: Mutex<Option<watch::Receiver<bool>>>,
    /// Accounts whose discovery has ended, whether answered or dropped.
    discovery_ended: Arc<Mutex<Vec<String>>>,
    sign_out_failure: Mutex<Option<AuthFailure>>,
}

impl FakeAuth {
    fn new(accounts: Vec<AccountRecord>) -> Arc<FakeAuth> {
        let mut discovery = HashMap::new();
        for account in &accounts {
            discovery.insert(account.account_id.clone(), Ok(vec!["gpt-test".to_string()]));
        }
        Arc::new(FakeAuth {
            state: Mutex::new(AuthState {
                accounts,
                discovery,
                browser_failure: None,
            }),
            accounts_calls: AtomicUsize::new(0),
            discovery_calls: AtomicUsize::new(0),
            sign_out_calls: Mutex::new(Vec::new()),
            browser_calls: AtomicUsize::new(0),
            discovery_gate: Mutex::new(None),
            discovery_ended: Arc::default(),
            sign_out_failure: Mutex::new(None),
        })
    }

    fn set_discovery(&self, account: &str, result: Result<Vec<String>, AuthFailure>) {
        self.state
            .lock()
            .unwrap()
            .discovery
            .insert(account.to_string(), result);
    }

    fn hold_discovery(&self, gate: watch::Receiver<bool>) {
        *self.discovery_gate.lock().unwrap() = Some(gate);
    }

    fn release_discovery(&self) {
        *self.discovery_gate.lock().unwrap() = None;
    }

    fn set_browser_failure(&self, failure: AuthFailure) {
        self.state.lock().unwrap().browser_failure = Some(failure);
    }

    fn set_sign_out_failure(&self, failure: Option<AuthFailure>) {
        *self.sign_out_failure.lock().unwrap() = failure;
    }

    fn sign_out_calls(&self) -> Vec<String> {
        self.sign_out_calls.lock().unwrap().clone()
    }
}

impl AccountSource for FakeAuth {
    fn accounts<'a>(
        &'a self,
        _cancel: CancelToken,
    ) -> Pending<'a, Result<Vec<AccountRecord>, AuthFailure>> {
        self.accounts_calls.fetch_add(1, Ordering::SeqCst);
        let accounts = self.state.lock().unwrap().accounts.clone();
        Box::pin(async move { Ok(accounts) })
    }
}

/// Records an account when its discovery future goes away.
struct Ended {
    account: String,
    ended: Arc<Mutex<Vec<String>>>,
}

impl Drop for Ended {
    fn drop(&mut self) {
        self.ended.lock().unwrap().push(self.account.clone());
    }
}

impl ModelDiscovery for FakeAuth {
    fn models<'a>(
        &'a self,
        account_id: &'a str,
        cancel: CancelToken,
    ) -> Pending<'a, Result<Vec<String>, AuthFailure>> {
        self.discovery_calls.fetch_add(1, Ordering::SeqCst);
        let gate = self.discovery_gate.lock().unwrap().clone();
        let result = self
            .state
            .lock()
            .unwrap()
            .discovery
            .get(account_id)
            .cloned()
            .unwrap_or_else(|| Err(AuthFailure::unavailable("no_account", "no such account")));
        let ended = Ended {
            account: account_id.to_string(),
            ended: Arc::clone(&self.discovery_ended),
        };
        Box::pin(async move {
            let _ended = ended;
            if let Some(mut gate) = gate {
                loop {
                    if *gate.borrow() {
                        break;
                    }
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err(AuthFailure::cancelled()),
                        changed = gate.changed() => {
                            if changed.is_err() {
                                break;
                            }
                        }
                    }
                }
            }
            result
        })
    }
}

impl AccountSignOut for FakeAuth {
    fn sign_out<'a>(
        &'a self,
        account_id: &'a str,
        _cancel: CancelToken,
    ) -> Pending<'a, Result<(), AuthFailure>> {
        self.sign_out_calls
            .lock()
            .unwrap()
            .push(account_id.to_string());
        let failure = self.sign_out_failure.lock().unwrap().clone();
        if failure.is_none() {
            let mut state = self.state.lock().unwrap();
            state
                .accounts
                .retain(|account| account.account_id != account_id);
        }
        Box::pin(async move {
            match failure {
                Some(failure) => Err(failure),
                None => Ok(()),
            }
        })
    }
}

impl TokenRefresher for FakeAuth {
    fn access_token<'a>(
        &'a self,
        account_id: &'a str,
        _cancel: CancelToken,
    ) -> Pending<'a, Result<String, AuthFailure>> {
        let token = format!("token-{account_id}");
        Box::pin(async move { Ok(token) })
    }
}

impl BrowserLogin for FakeAuth {
    fn login<'a>(
        &'a self,
        account: Option<&'a str>,
        cancel: CancelToken,
    ) -> Pending<'a, Result<String, AuthFailure>> {
        self.browser_calls.fetch_add(1, Ordering::SeqCst);
        let state = &self.state;
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(AuthFailure::cancelled());
            }
            let mut state = state.lock().unwrap();
            if let Some(failure) = state.browser_failure.clone() {
                return Err(failure);
            }
            let id = account.unwrap_or("browser-account").to_string();
            if !state.accounts.iter().any(|item| item.account_id == id) {
                state.accounts.push(AccountRecord::signed_in(id.clone()));
            }
            state
                .discovery
                .insert(id.clone(), Ok(vec!["gpt-browser".to_string()]));
            Ok(id)
        })
    }
}

fn open_runtime(
    store: PathBuf,
    conversation: &str,
    headless: bool,
    auth: Arc<FakeAuth>,
    transport: Arc<TestTransport>,
    env: Arc<Mutex<HashMap<String, String>>>,
) -> Arc<Runtime> {
    open_at(
        store,
        conversation.to_string(),
        headless,
        RuntimeDeps {
            accounts: auth.clone(),
            discovery: auth.clone(),
            sign_out: auth.clone(),
            refresher: auth.clone(),
            env: Arc::new(move |name| env.lock().unwrap().get(name).cloned()),
            client: launcher::ClientDeps {
                transport,
                decoder: Arc::new(OpenAiDecoder::new()),
            },
            endpoints: Arc::default(),
            anthropic_http: Arc::new(|_| Err(anyhow::anyhow!("offline test"))),
            browser: auth,
            go_discovery: Arc::new(mote::providers::opencode_go::NoopGoDiscovery),
        },
    )
    .unwrap()
}

fn request(model: &str, connection: &str) -> Arc<Request> {
    Arc::new(Request {
        web_search: false,
        effort: Default::default(),
        model: model.to_string(),
        connection: connection.to_string(),
        input: vec![Message::Instruction("hello".to_string())],
        tools: Vec::new(),
    })
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

async fn attempt_ok(
    model: &Arc<dyn Model>,
    model_id: &str,
    connection: &str,
) -> Result<Reply, ModelError> {
    model
        .attempt(
            request(model_id, connection),
            CancelToken::new(),
            Arc::new(|_| {}),
        )
        .await
}

struct GoDiscoveryReply {
    result: anyhow::Result<Vec<GoModelSpec>>,
    gate: Option<watch::Receiver<bool>>,
}

struct ScriptedGoDiscovery {
    replies: Mutex<VecDeque<GoDiscoveryReply>>,
    keys: Mutex<Vec<Option<String>>>,
    started: watch::Sender<usize>,
}

impl ScriptedGoDiscovery {
    fn new() -> Arc<Self> {
        let (started, _) = watch::channel(0);
        Arc::new(Self {
            replies: Mutex::new(VecDeque::new()),
            keys: Mutex::new(Vec::new()),
            started,
        })
    }

    fn push(&self, result: anyhow::Result<Vec<GoModelSpec>>) {
        self.replies
            .lock()
            .unwrap()
            .push_back(GoDiscoveryReply { result, gate: None });
    }

    fn hold(&self, specs: Vec<GoModelSpec>) -> watch::Sender<bool> {
        let (release, gate) = watch::channel(false);
        self.replies.lock().unwrap().push_back(GoDiscoveryReply {
            result: Ok(specs),
            gate: Some(gate),
        });
        release
    }

    async fn wait_for_calls(&self, count: usize) {
        let mut started = self.started.subscribe();
        within(async {
            while *started.borrow_and_update() < count {
                started.changed().await.unwrap();
            }
        })
        .await
        .expect("Go discovery started");
    }

    fn keys(&self) -> Vec<Option<String>> {
        self.keys.lock().unwrap().clone()
    }

    fn assert_drained(&self) {
        assert!(
            self.replies.lock().unwrap().is_empty(),
            "unused Go discovery fixture"
        );
    }
}

impl GoModelDiscovery for ScriptedGoDiscovery {
    fn fetch<'a>(
        &'a self,
        key: Option<String>,
        cancel: CancelToken,
    ) -> Pending<'a, anyhow::Result<Vec<GoModelSpec>>> {
        let calls = {
            let mut keys = self.keys.lock().unwrap();
            keys.push(key);
            keys.len()
        };
        self.started.send_replace(calls);
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("Go discovery requires a queued offline fixture");
        Box::pin(async move {
            if let Some(mut gate) = reply.gate {
                while !*gate.borrow_and_update() {
                    tokio::select! {
                        _ = cancel.cancelled() => anyhow::bail!("fixture cancelled"),
                        changed = gate.changed() => changed.expect("release Go discovery fixture"),
                    }
                }
            }
            reply.result
        })
    }
}

struct HeldGoTransport {
    inner: Arc<TestTransport>,
    gate: Mutex<Option<watch::Receiver<bool>>>,
    sent: watch::Sender<bool>,
}

impl Transport for HeldGoTransport {
    fn send<'a>(
        &'a self,
        request: TransportRequest,
    ) -> Pending<'a, Result<TransportResponse, TransportError>> {
        let response = self.inner.send(request);
        let gate = self.gate.lock().unwrap().take();
        self.sent.send_replace(true);
        Box::pin(async move {
            if let Some(mut gate) = gate {
                while !*gate.borrow_and_update() {
                    gate.changed().await.expect("release Go transport fixture");
                }
            }
            response.await
        })
    }
}

fn go_spec(id: &str, protocol: GoProtocol) -> GoModelSpec {
    let mut spec = GoModelSpec::unlisted(id);
    spec.protocol = protocol;
    spec.base_url = match protocol {
        GoProtocol::Messages => "https://opencode.ai/inference/go/anthropic/v1",
        GoProtocol::ChatCompletions | GoProtocol::Responses => {
            "https://opencode.ai/inference/go/openai/v1"
        }
    }
    .to_string();
    spec.context_window = Some(180_000);
    spec.max_output_tokens = Some(8_000);
    spec.images = true;
    spec.effort.support =
        EffortSupport::validated(vec![EffortLevel::Off, EffortLevel::Low]).unwrap();
    spec
}

fn open_go_runtime(
    root: PathBuf,
    transport: Arc<dyn Transport>,
    discovery: Arc<ScriptedGoDiscovery>,
    env: Arc<Mutex<HashMap<String, String>>>,
) -> Arc<Runtime> {
    open_go_runtime_with_http(
        root,
        transport,
        discovery,
        env,
        Arc::new(|_| Err(anyhow::anyhow!("Go Messages HTTP sentinel"))),
    )
}

fn open_go_runtime_with_http(
    root: PathBuf,
    transport: Arc<dyn Transport>,
    discovery: Arc<ScriptedGoDiscovery>,
    env: Arc<Mutex<HashMap<String, String>>>,
    anthropic_http: launcher::runtime::AnthropicHttpFactory,
) -> Arc<Runtime> {
    let auth = FakeAuth::new(Vec::new());
    open_at(
        root.join("store"),
        "ses_before_open".to_string(),
        false,
        RuntimeDeps {
            accounts: auth.clone(),
            discovery: auth.clone(),
            sign_out: auth.clone(),
            refresher: auth.clone(),
            env: Arc::new(move |name| env.lock().unwrap().get(name).cloned()),
            client: launcher::ClientDeps {
                transport,
                decoder: Arc::new(OpenAiDecoder::new()),
            },
            endpoints: Arc::default(),
            anthropic_http,
            browser: auth,
            go_discovery: discovery,
        },
    )
    .unwrap()
}

fn go_env() -> Arc<Mutex<HashMap<String, String>>> {
    Arc::new(Mutex::new(HashMap::from([(
        "OPENCODE_GO_API_KEY".to_string(),
        "fixture-go-key".to_string(),
    )])))
}

#[tokio::test]
async fn go_refresh_cache_restart_keeps_native_protocol_and_failed_discovery_keeps_cache() {
    let root = TempDir::new().unwrap();
    let transport = TestTransport::new();
    let discovery = ScriptedGoDiscovery::new();
    let specs = vec![
        go_spec("fixture-chat", GoProtocol::ChatCompletions),
        go_spec("fixture-responses", GoProtocol::Responses),
        go_spec("fixture-messages", GoProtocol::Messages),
    ];
    discovery.push(Ok(specs.clone()));
    let env = go_env();
    let runtime = open_go_runtime(
        root.path().to_path_buf(),
        transport.clone(),
        discovery.clone(),
        env.clone(),
    );
    let entries = within(runtime.list_models(true)).await.unwrap().unwrap();
    for spec in &specs {
        assert!(entries.iter().any(|entry| entry.key.model == spec.id));
    }
    let cache_path = root.path().join("store").join(CATALOG_CACHE_FILE);
    let cached = std::fs::read(&cache_path).unwrap();
    let cache: serde_json::Value = serde_json::from_slice(&cached).unwrap();
    let catalog = cache["catalogs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|catalog| catalog["connection"] == "opencode-go")
        .unwrap();
    let mut persisted: Vec<GoModelSpec> =
        serde_json::from_value(catalog["go_models"].clone()).unwrap();
    let mut expected = specs.clone();
    persisted.sort_by(|a, b| a.id.cmp(&b.id));
    expected.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(persisted, expected);
    assert!(!String::from_utf8_lossy(&cached).contains("fixture-go-key"));
    runtime.close().await;

    discovery.push(Err(anyhow::anyhow!("offline discovery unavailable")));
    let restarted = open_go_runtime(
        root.path().to_path_buf(),
        transport.clone(),
        discovery.clone(),
        env,
    );
    assert_eq!(
        discovery.keys().len(),
        1,
        "opening a runtime reads only the cache"
    );
    for refresh in [false, true] {
        let entries = within(restarted.list_models(refresh))
            .await
            .unwrap()
            .unwrap();
        for spec in &specs {
            assert!(entries.iter().any(|entry| entry.key.model == spec.id));
            assert!(restarted.accepts_images("opencode-go", &spec.id));
        }
    }
    for (id, body, suffix, field) in [
        (
            "fixture-chat",
            go_sse("chat reply"),
            "/chat/completions",
            "messages",
        ),
        (
            "fixture-responses",
            openai_sse("responses reply"),
            "/responses",
            "input",
        ),
    ] {
        let route = restarted
            .prepare_route(&ModelKey::new("opencode-go", None, id))
            .await
            .unwrap();
        assert_eq!(route.effort.support(id), specs[0].effort.support);
        transport.push(body);
        let reply = attempt_ok(&route.model, id, "opencode-go").await.unwrap();
        assert!(reply.text.ends_with("reply"));
        let capture = transport.captures().pop().unwrap();
        assert!(capture.route.ends_with(suffix), "{}", capture.route);
        assert_eq!(capture.connection, "opencode-go");
        let body: serde_json::Value = serde_json::from_slice(&capture.body).unwrap();
        assert_eq!(body["model"], id);
        assert!(body[field].is_array(), "{body}");
    }
    let messages = restarted
        .prepare_route(&ModelKey::new("opencode-go", None, "fixture-messages"))
        .await;
    let Err(Fault::Model(error)) = messages else {
        panic!("Messages must use the injected Anthropic HTTP factory")
    };
    assert_eq!(error.code.as_deref(), Some("http_client_failed"));
    assert!(
        error
            .message
            .as_deref()
            .unwrap()
            .contains("Go Messages HTTP sentinel")
    );
    assert_eq!(
        transport.captures().len(),
        2,
        "Messages never reaches the OpenAI transport"
    );
    assert_eq!(std::fs::read(cache_path).unwrap(), cached);
    assert_eq!(
        discovery.keys(),
        vec![Some("fixture-go-key".to_string()); 2]
    );
    discovery.assert_drained();
    assert!(transport.replies.lock().unwrap().is_empty());
    restarted.close().await;
}

#[tokio::test]
async fn go_shutdown_drops_pending_startup_discovery() {
    let root = TempDir::new().unwrap();
    let discovery = ScriptedGoDiscovery::new();
    let release = discovery.hold(vec![go_spec("pending", GoProtocol::Responses)]);
    let runtime = open_go_runtime(
        root.path().to_path_buf(),
        TestTransport::new(),
        discovery.clone(),
        go_env(),
    );
    runtime.start_background_refresh();
    discovery.wait_for_calls(1).await;
    within(runtime.close())
        .await
        .expect("shutdown cancels pending Go discovery");
    assert!(release.is_closed(), "the discovery future was dropped");
    discovery.assert_drained();
}

#[tokio::test]
async fn go_web_search_is_rejected_before_any_native_adapter_sends() {
    let root = TempDir::new().unwrap();
    let discovery = ScriptedGoDiscovery::new();
    let transport = TestTransport::new();
    let specs = vec![
        go_spec("chat", GoProtocol::ChatCompletions),
        go_spec("responses", GoProtocol::Responses),
        go_spec("messages", GoProtocol::Messages),
    ];
    discovery.push(Ok(specs.clone()));
    let runtime = open_go_runtime_with_http(
        root.path().to_path_buf(),
        transport.clone(),
        discovery.clone(),
        go_env(),
        Arc::new(|_| {
            Ok(reqwest::Client::builder()
                .proxy(reqwest::Proxy::all("http://127.0.0.1:1")?)
                .build()?)
        }),
    );
    runtime.list_models(true).await.unwrap();
    for spec in specs {
        let route = runtime
            .prepare_route(&ModelKey::new("opencode-go", None, &spec.id))
            .await
            .unwrap();
        let mut req = (*request(&spec.id, "opencode-go")).clone();
        req.web_search = true;
        let error = within(route.model.attempt(
            Arc::new(req),
            CancelToken::new(),
            Arc::new(|_| {}),
        ))
        .await
        .unwrap()
        .expect_err("Go has no web search on any protocol");
        assert_eq!(error.code.as_deref(), Some("web_search_unsupported"));
    }
    assert!(transport.captures().is_empty());
    discovery.assert_drained();
    runtime.close().await;
}

#[tokio::test]
async fn go_discovery_requires_a_key_and_login_refreshes_with_the_stored_key() {
    let root = TempDir::new().unwrap();
    let discovery = ScriptedGoDiscovery::new();
    let runtime = open_go_runtime(
        root.path().to_path_buf(),
        TestTransport::new(),
        discovery.clone(),
        Arc::new(Mutex::new(HashMap::new())),
    );
    runtime.start_background_refresh();
    assert!(
        within(runtime.list_models(true))
            .await
            .unwrap()
            .unwrap()
            .is_empty()
    );
    assert!(
        discovery.keys().is_empty(),
        "no credential means no discovery call"
    );
    discovery.push(Ok(vec![go_spec("fixture-login", GoProtocol::Responses)]));
    runtime
        .login(vec!["opencode-go".to_string()])
        .await
        .unwrap();
    within(runtime.submit_secret("stored-go-key".to_string()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(discovery.keys(), vec![Some("stored-go-key".to_string())]);
    assert!(
        runtime
            .list_models(false)
            .await
            .unwrap()
            .iter()
            .any(|entry| entry.key.model == "fixture-login")
    );
    discovery.assert_drained();
    runtime.close().await;
}

#[tokio::test]
async fn go_prepared_protocol_and_effort_stay_pinned_during_refresh_but_session_header_is_live() {
    for (initial, next) in [
        (GoProtocol::Responses, GoProtocol::ChatCompletions),
        (GoProtocol::ChatCompletions, GoProtocol::Responses),
    ] {
        let root = TempDir::new().unwrap();
        let discovery = ScriptedGoDiscovery::new();
        let initial_spec = go_spec("fixture-switch", initial);
        let mut next_spec = go_spec("fixture-switch", next);
        next_spec.effort.support =
            EffortSupport::validated(vec![EffortLevel::Off, EffortLevel::High]).unwrap();
        discovery.push(Ok(vec![initial_spec.clone()]));
        discovery.push(Ok(vec![next_spec.clone()]));
        let transport = TestTransport::new();
        let (release, gate) = watch::channel(false);
        let (sent, mut received) = watch::channel(false);
        let held = Arc::new(HeldGoTransport {
            inner: transport.clone(),
            gate: Mutex::new(Some(gate)),
            sent,
        });
        let runtime = open_go_runtime(root.path().to_path_buf(), held, discovery.clone(), go_env());
        runtime.list_models(true).await.unwrap();
        let key = ModelKey::new("opencode-go", None, "fixture-switch");
        let prepared = runtime.prepare_route(&key).await.unwrap();
        runtime.session_opened(root.path(), "opened-after-preparation");
        let first_header = Runtime::conversation_id(root.path(), "opened-after-preparation");
        let fixture = |protocol, text| match protocol {
            GoProtocol::Responses => openai_sse(text),
            GoProtocol::ChatCompletions => go_sse(text),
            GoProtocol::Messages => unreachable!(),
        };
        transport.push(fixture(initial, "pinned reply"));
        let attempt = attempt_ok(&prepared.model, &key.model, &key.connection);
        tokio::pin!(attempt);
        assert!(futures_util::poll!(attempt.as_mut()).is_pending());
        within(async {
            while !*received.borrow_and_update() {
                received.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        runtime.list_models(true).await.unwrap();
        assert_eq!(
            prepared.effort.support(&key.model),
            initial_spec.effort.support
        );
        release.send(true).unwrap();
        assert_eq!(within(attempt).await.unwrap().unwrap().text, "pinned reply");

        runtime.session_opened(root.path(), "next-session");
        let next_header = Runtime::conversation_id(root.path(), "next-session");
        transport.push(fixture(initial, "same route"));
        assert_eq!(
            attempt_ok(&prepared.model, &key.model, &key.connection)
                .await
                .unwrap()
                .text,
            "same route"
        );
        let refreshed = runtime.prepare_route(&key).await.unwrap();
        assert_eq!(
            refreshed.effort.support(&key.model),
            next_spec.effort.support
        );
        transport.push(fixture(next, "new route"));
        assert_eq!(
            attempt_ok(&refreshed.model, &key.model, &key.connection)
                .await
                .unwrap()
                .text,
            "new route"
        );
        let captures = transport.captures();
        let suffix = |protocol| match protocol {
            GoProtocol::Responses => "/responses",
            GoProtocol::ChatCompletions => "/chat/completions",
            GoProtocol::Messages => unreachable!(),
        };
        for (capture, protocol, session) in [
            (&captures[0], initial, &first_header),
            (&captures[1], initial, &next_header),
            (&captures[2], next, &next_header),
        ] {
            assert!(
                capture.route.ends_with(suffix(protocol)),
                "{}",
                capture.route
            );
            assert_eq!(
                capture
                    .headers
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case("x-opencode-session"))
                    .map(|(_, value)| value),
                Some(session)
            );
        }
        assert_ne!(first_header, next_header);
        discovery.assert_drained();
        assert!(transport.replies.lock().unwrap().is_empty());
        runtime.close().await;
    }
}

#[tokio::test]
async fn go_concurrent_explicit_refreshes_share_one_discovery() {
    let root = TempDir::new().unwrap();
    let discovery = ScriptedGoDiscovery::new();
    let release = discovery.hold(vec![go_spec("fixture-coalesced", GoProtocol::Responses)]);
    let runtime = open_go_runtime(
        root.path().to_path_buf(),
        TestTransport::new(),
        discovery.clone(),
        go_env(),
    );
    let first = runtime.list_models(true);
    tokio::pin!(first);
    assert!(futures_util::poll!(first.as_mut()).is_pending());
    discovery.wait_for_calls(1).await;
    let second = runtime.list_models(true);
    tokio::pin!(second);
    assert!(futures_util::poll!(second.as_mut()).is_pending());
    assert_eq!(discovery.keys().len(), 1);
    release.send(true).unwrap();
    let (first, second) = within(async { tokio::join!(first, second) }).await.unwrap();
    for entries in [first.unwrap(), second.unwrap()] {
        assert!(
            entries
                .iter()
                .any(|entry| entry.key.model == "fixture-coalesced")
        );
    }
    assert_eq!(discovery.keys().len(), 1);
    discovery.assert_drained();
    runtime.close().await;
}

#[tokio::test]
async fn go_logout_rejects_an_inflight_catalog_and_removes_its_cache() {
    let root = TempDir::new().unwrap();
    let discovery = ScriptedGoDiscovery::new();
    discovery.push(Ok(vec![go_spec(
        "fixture-before-logout",
        GoProtocol::Responses,
    )]));
    let runtime = open_go_runtime(
        root.path().to_path_buf(),
        TestTransport::new(),
        discovery.clone(),
        Arc::new(Mutex::new(HashMap::new())),
    );
    runtime
        .login(vec!["opencode-go".to_string()])
        .await
        .unwrap();
    runtime
        .submit_secret("stored-go-key".to_string())
        .await
        .unwrap();
    let release = discovery.hold(vec![go_spec(
        "fixture-stale-logout",
        GoProtocol::ChatCompletions,
    )]);
    let refreshing = runtime.list_models(true);
    tokio::pin!(refreshing);
    assert!(futures_util::poll!(refreshing.as_mut()).is_pending());
    discovery.wait_for_calls(2).await;
    runtime
        .logout(vec!["opencode-go".to_string()])
        .await
        .unwrap();
    release.send(true).unwrap();
    assert!(within(refreshing).await.unwrap().unwrap().is_empty());
    assert!(runtime.list_models(true).await.unwrap().is_empty());
    assert_eq!(
        discovery.keys().len(),
        2,
        "logout prevents another discovery"
    );
    let cache =
        std::fs::read_to_string(root.path().join("store").join(CATALOG_CACHE_FILE)).unwrap();
    assert!(!cache.contains("fixture-before-logout"));
    assert!(!cache.contains("fixture-stale-logout"));
    assert!(!runtime.accepts_images("opencode-go", "fixture-stale-logout"));
    discovery.assert_drained();
    runtime.close().await;
}

#[tokio::test]
async fn go_key_replacement_installs_new_catalog_and_rejects_the_old_refresh() {
    let root = TempDir::new().unwrap();
    let discovery = ScriptedGoDiscovery::new();
    discovery.push(Ok(vec![go_spec(
        "fixture-old-key",
        GoProtocol::ChatCompletions,
    )]));
    let transport = TestTransport::new();
    let runtime = open_go_runtime(
        root.path().to_path_buf(),
        transport.clone(),
        discovery.clone(),
        Arc::new(Mutex::new(HashMap::new())),
    );
    runtime
        .login(vec!["opencode-go".to_string()])
        .await
        .unwrap();
    runtime
        .submit_secret("old-go-key".to_string())
        .await
        .unwrap();
    let release = discovery.hold(vec![go_spec(
        "fixture-stale-key",
        GoProtocol::ChatCompletions,
    )]);
    let refreshing = runtime.list_models(true);
    tokio::pin!(refreshing);
    assert!(futures_util::poll!(refreshing.as_mut()).is_pending());
    discovery.wait_for_calls(2).await;
    discovery.push(Ok(vec![go_spec("fixture-new-key", GoProtocol::Responses)]));
    runtime
        .login(vec!["opencode-go".to_string()])
        .await
        .unwrap();
    within(runtime.submit_secret("new-go-key".to_string()))
        .await
        .unwrap()
        .unwrap();
    release.send(true).unwrap();
    let entries = within(refreshing).await.unwrap().unwrap();
    assert!(
        entries
            .iter()
            .any(|entry| entry.key.model == "fixture-new-key")
    );
    assert!(!entries.iter().any(
        |entry| entry.key.model == "fixture-stale-key" || entry.key.model == "fixture-old-key"
    ));
    assert_eq!(
        discovery.keys(),
        vec![
            Some("old-go-key".to_string()),
            Some("old-go-key".to_string()),
            Some("new-go-key".to_string())
        ]
    );
    let cache =
        std::fs::read_to_string(root.path().join("store").join(CATALOG_CACHE_FILE)).unwrap();
    assert!(cache.contains("fixture-new-key"));
    assert!(!cache.contains("fixture-stale-key"));
    let route = runtime
        .prepare_route(&ModelKey::new("opencode-go", None, "fixture-new-key"))
        .await
        .unwrap();
    transport.push(openai_sse("new key reply"));
    assert_eq!(
        attempt_ok(&route.model, "fixture-new-key", "opencode-go")
            .await
            .unwrap()
            .text,
        "new key reply"
    );
    assert_eq!(
        transport.header("authorization").as_deref(),
        Some("Bearer new-go-key")
    );
    assert!(transport.captures()[0].route.ends_with("/responses"));
    discovery.assert_drained();
    assert!(transport.replies.lock().unwrap().is_empty());
    runtime.close().await;
}

/// Each route is budgeted by its own model, and `connections.json` can change
/// one model on a built-in connection.
#[tokio::test]
async fn routes_take_the_size_of_their_model_and_the_users_override() {
    use mote::context_usage::WindowSource::{Budget, Stated};
    for headless in [false, true] {
        let auth = FakeAuth::new(vec![AccountRecord::signed_in("acct-1")]);
        auth.set_discovery(
            "acct-1",
            Ok(vec!["gpt-6.2-sol".to_string(), "gpt-new".to_string()]),
        );
        let root = TempDir::new().unwrap();
        let endpoints = Endpoints::parse(
            r#"{
                "anthropic": {"models": [{"id": "claude-opus-5-6", "context_window": 1000000}]},
                "chatgpt": {"models": [{"id": "gpt-new", "context_window": 400000}]}
            }"#,
        )
        .unwrap();
        let transport = TestTransport::new();
        let runtime = open_at(
            root.path().join("store"),
            "sizes".to_string(),
            headless,
            RuntimeDeps {
                accounts: auth.clone(),
                discovery: auth.clone(),
                sign_out: auth.clone(),
                refresher: auth.clone(),
                env: Arc::new(|name| name.ends_with("_API_KEY").then(|| "sk-test".to_string())),
                client: launcher::ClientDeps {
                    transport: transport.clone(),
                    decoder: Arc::new(OpenAiDecoder::new()),
                },
                endpoints: Arc::new(endpoints),
                anthropic_http: Arc::new(|_| Ok(reqwest::Client::new())),
                browser: auth.clone(),
                go_discovery: Arc::new(mote::providers::opencode_go::NoopGoDiscovery),
            },
        )
        .unwrap();
        for (connection, model, window, source) in [
            ("anthropic", "claude-opus-5-6", 1_000_000, Stated),
            ("anthropic", "claude-sonnet-5-6", 272_000, Budget),
            ("anthropic", "claude-haiku-5-5", 100_000, Budget),
            (API_KEY, "gpt-4o", 128_000, Stated),
            (API_KEY, "gpt-unlisted", 100_000, Budget),
            (CHATGPT, "gpt-6.2-sol", 272_000, Budget),
            (CHATGPT, "gpt-new", 400_000, Stated),
        ] {
            let key = ModelKey::new(connection, None, model);
            let route = within(runtime.prepare_route(&key)).await.unwrap().unwrap();
            assert_eq!(
                (route.limits.window, runtime.window_source(&key)),
                (window, source),
                "{model}, headless {headless}"
            );
        }
        assert!(transport.captures().is_empty(), "sizes are never fetched");
        runtime.close().await;
    }
}

#[test]
fn explicit_refresh_sees_changed_upstream_and_coalesces_concurrent_refresh() {
    block_on(async {
        let auth = FakeAuth::new(vec![AccountRecord::signed_in("acct-1")]);
        let transport = TestTransport::new();
        transport.push(openai_sse("validated"));
        let env = Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let root = TempDir::new().unwrap();
        let store = root.path().join("store");
        let runtime = open_at(
            store,
            "conv-refresh".to_string(),
            true,
            RuntimeDeps {
                accounts: auth.clone(),
                discovery: auth.clone(),
                sign_out: auth.clone(),
                refresher: auth.clone(),
                env: Arc::new(move |name| env.lock().unwrap().get(name).cloned()),
                client: launcher::ClientDeps {
                    transport: transport.clone(),
                    decoder: Arc::new(OpenAiDecoder::new()),
                },
                endpoints: Arc::default(),
                anthropic_http: Arc::new(|_| Err(anyhow::anyhow!("offline test"))),
                browser: auth.clone(),
                go_discovery: Arc::new(mote::providers::opencode_go::NoopGoDiscovery),
            },
        )
        .unwrap();

        let first = runtime.list_models(true).await.unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].key.model, "gpt-test");

        let route = runtime
            .prepare_route(&ModelKey::new(
                CHATGPT,
                Some("acct-1".to_string()),
                "gpt-test",
            ))
            .await
            .unwrap();

        auth.set_discovery("acct-1", Ok(vec!["gpt-next".to_string()]));
        let (tx, rx) = watch::channel(false);
        auth.hold_discovery(rx);
        let calls_before = auth.discovery_calls.load(Ordering::SeqCst);
        let first_refresh = {
            let runtime = runtime.clone();
            tokio::spawn(async move { runtime.list_models(true).await })
        };
        let second_refresh = {
            let runtime = runtime.clone();
            tokio::spawn(async move { runtime.list_models(true).await })
        };
        within(async {
            while auth.discovery_calls.load(Ordering::SeqCst) < calls_before + 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            auth.discovery_calls.load(Ordering::SeqCst),
            calls_before + 1,
            "concurrent explicit refreshes coalesce onto one discovery call"
        );
        assert!(!first_refresh.is_finished());
        assert!(!second_refresh.is_finished());

        tx.send(true).unwrap();
        let (first, second) =
            within(async { (first_refresh.await.unwrap(), second_refresh.await.unwrap()) })
                .await
                .unwrap();
        for result in [first, second] {
            let entries = result.unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].key.model, "gpt-next");
        }
        assert_eq!(
            auth.discovery_calls.load(Ordering::SeqCst),
            calls_before + 1
        );
        auth.release_discovery();

        let reply = attempt_ok(&route.model, "gpt-test", CHATGPT).await.unwrap();
        assert_eq!(reply.text, "validated");
        assert_eq!(transport.captures().len(), 1);

        auth.set_discovery("acct-1", Ok(vec!["gpt-final".to_string()]));
        let entries = runtime.list_models(true).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].key.model, "gpt-final");
        assert_eq!(
            auth.discovery_calls.load(Ordering::SeqCst),
            calls_before + 2
        );
        runtime.close().await;
    });
}

#[test]
fn login_secret_masked_logout_env_warning_and_revoked_routes_fail_closed() {
    block_on(async {
        let auth = FakeAuth::new(Vec::new());
        let transport = TestTransport::new();
        let env = Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let root = TempDir::new().unwrap();
        let store = root.path().join("store");
        let runtime = open_at(
            store.clone(),
            "conv-login".to_string(),
            true,
            RuntimeDeps {
                accounts: auth.clone(),
                discovery: auth.clone(),
                sign_out: auth.clone(),
                refresher: auth.clone(),
                env: Arc::new({
                    let env = env.clone();
                    move |name| env.lock().unwrap().get(name).cloned()
                }),
                client: launcher::ClientDeps {
                    transport: transport.clone(),
                    decoder: Arc::new(OpenAiDecoder::new()),
                },
                endpoints: Arc::default(),
                anthropic_http: Arc::new(|_| Err(anyhow::anyhow!("offline test"))),
                browser: auth.clone(),
                go_discovery: Arc::new(mote::providers::opencode_go::NoopGoDiscovery),
            },
        )
        .unwrap();

        let reply = runtime.login(vec!["api-key".to_string()]).await.unwrap();
        match reply {
            mote::terminal::ProviderActionReply::Secret { prompt } => {
                assert_eq!(prompt, "Enter API key for api-key");
            }
            other => panic!("expected secret prompt, got {other:?}"),
        }
        let overlap = runtime
            .login(vec!["chatgpt".to_string()])
            .await
            .unwrap_err();
        assert!(
            matches!(&overlap, Fault::Model(error) if error.code.as_deref() == Some("login_in_progress")),
            "{overlap:?}"
        );
        assert_eq!(auth.browser_calls.load(Ordering::SeqCst), 0);
        runtime.cancel_secret().await.unwrap();
        runtime.login(vec!["api-key".to_string()]).await.unwrap();
        runtime
            .submit_secret("sk-secret-value".to_string())
            .await
            .unwrap();

        let key = ModelKey::new(API_KEY, None, "gpt-test");
        let route = runtime.prepare_route(&key).await.unwrap();
        transport.push(openai_sse("from-key"));
        let reply = attempt_ok(&route.model, "gpt-test", API_KEY).await.unwrap();
        assert_eq!(reply.text, "from-key");
        assert_eq!(
            transport.header("authorization").as_deref(),
            Some("Bearer sk-secret-value")
        );

        runtime.login(vec!["chatgpt".to_string()]).await.unwrap();
        let entries = runtime.list_models(true).await.unwrap();
        assert!(
            entries
                .iter()
                .any(|entry| entry.key.connection == CHATGPT && entry.key.model == "gpt-browser")
        );

        env.lock()
            .unwrap()
            .insert("OPENAI_API_KEY".to_string(), "env-key".to_string());
        let message = runtime.logout(vec!["api-key".to_string()]).await.unwrap();
        assert!(message.contains("OPENAI_API_KEY is still set"), "{message}");

        let before = transport.captures().len();
        let error = attempt_ok(&route.model, "gpt-test", API_KEY)
            .await
            .unwrap_err();
        assert_eq!(error.stop, Stop::AuthDenied, "{error:?}");
        assert_eq!(error.code.as_deref(), Some("route_revoked"), "{error:?}");
        let message = error.message.clone().unwrap_or_default();
        assert!(message.contains("/login or /models"), "{error:?}");
        assert_eq!(transport.captures().len(), before, "no fallback dispatch");

        let resolver_error = route.resolver.resolve(Some("gpt-test")).unwrap_err();
        assert!(
            matches!(&resolver_error, Fault::Model(error) if error.code.as_deref() == Some("route_revoked")),
            "{resolver_error:?}"
        );

        auth.set_browser_failure(AuthFailure::denied("browser_denied", "declined"));
        let failure = runtime
            .login(vec!["chatgpt".to_string()])
            .await
            .unwrap_err();
        assert!(
            matches!(&failure, Fault::Model(error) if error.stop == Stop::AuthDenied
                && error.code.as_deref() == Some("browser_denied")
                && error.connection.as_deref() == Some(CHATGPT)),
            "{failure:?}"
        );
        runtime.close().await;
    });
}

#[test]
fn logout_cancels_account_scope_and_keeps_other_account() {
    block_on(async {
        let auth = FakeAuth::new(vec![
            AccountRecord::signed_in("acct-1"),
            AccountRecord::signed_in("acct-2"),
        ]);
        auth.set_discovery("acct-2", Ok(vec!["gpt-two".to_string()]));
        let transport = TestTransport::new();
        let env = Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let root = TempDir::new().unwrap();
        let runtime = open_at(
            root.path().join("store"),
            "conv-accounts".to_string(),
            true,
            RuntimeDeps {
                accounts: auth.clone(),
                discovery: auth.clone(),
                sign_out: auth.clone(),
                refresher: auth.clone(),
                env: Arc::new(move |name| env.lock().unwrap().get(name).cloned()),
                client: launcher::ClientDeps {
                    transport: transport.clone(),
                    decoder: Arc::new(OpenAiDecoder::new()),
                },
                endpoints: Arc::default(),
                anthropic_http: Arc::new(|_| Err(anyhow::anyhow!("offline test"))),
                browser: auth.clone(),
                go_discovery: Arc::new(mote::providers::opencode_go::NoopGoDiscovery),
            },
        )
        .unwrap();
        let entries = runtime.list_models(true).await.unwrap();
        assert_eq!(entries.len(), 2);
        let message = runtime
            .logout(vec!["chatgpt".to_string(), "acct-1".to_string()])
            .await
            .unwrap();
        assert!(message.contains("acct-1"), "{message}");
        assert_eq!(auth.sign_out_calls(), vec!["acct-1".to_string()]);
        let remaining = runtime.list_models(true).await.unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].key.account.as_deref(), Some("acct-2"));
        assert_eq!(remaining[0].key.model, "gpt-two");
        runtime.close().await;
    });
}

#[test]
fn logout_of_one_account_stops_only_its_background_discovery() {
    block_on(async {
        let auth = FakeAuth::new(vec![
            AccountRecord::signed_in("acct-1"),
            AccountRecord::signed_in("acct-2"),
        ]);
        let (_held, gate) = watch::channel(false);
        *auth.discovery_gate.lock().unwrap() = Some(gate);
        let root = TempDir::new().unwrap();
        let runtime = open_runtime(
            root.path().join("store"),
            "conv-logout-tasks",
            false,
            auth.clone(),
            TestTransport::new(),
            Arc::new(Mutex::new(HashMap::new())),
        );
        for account in ["acct-1", "acct-2"] {
            let key = ModelKey::new(CHATGPT, Some(account.to_string()), "gpt-test");
            within(runtime.prepare_route(&key)).await.unwrap().unwrap();
        }
        while auth.discovery_calls.load(Ordering::SeqCst) < 2 {
            tokio::task::yield_now().await;
        }
        assert!(auth.discovery_ended.lock().unwrap().is_empty());
        runtime
            .logout(vec!["chatgpt".to_string(), "acct-1".to_string()])
            .await
            .unwrap();
        assert_eq!(*auth.discovery_ended.lock().unwrap(), ["acct-1"]);
        runtime.close().await;
    });
}

#[test]
fn bare_logout_shows_usage_without_mutating_credentials() {
    block_on(async {
        let auth = FakeAuth::new(vec![
            AccountRecord::signed_in("acct-1"),
            AccountRecord::signed_in("acct-2"),
        ]);
        let transport = TestTransport::new();
        let env = Arc::new(Mutex::new(HashMap::new()));
        let root = TempDir::new().unwrap();
        let runtime = open_runtime(
            root.path().join("store"),
            "conv-bare-logout",
            true,
            auth.clone(),
            transport.clone(),
            env.clone(),
        );
        runtime.login(vec!["api-key".to_string()]).await.unwrap();
        runtime
            .submit_secret("sk-still-here".to_string())
            .await
            .unwrap();
        let route = runtime
            .prepare_route(&ModelKey::new(API_KEY, None, "gpt-test"))
            .await
            .unwrap();
        let before = runtime.list_models(true).await.unwrap();
        assert!(before.len() >= 3, "{before:?}");

        let message = runtime.logout(Vec::new()).await.unwrap();
        assert!(message.starts_with("usage: /logout"), "{message}");
        assert!(
            message.contains("chatgpt") && message.contains("api-key"),
            "{message}"
        );
        assert!(auth.sign_out_calls().is_empty());
        let after = runtime.list_models(true).await.unwrap();
        assert_eq!(
            after.iter().map(|entry| &entry.key).collect::<Vec<_>>(),
            before.iter().map(|entry| &entry.key).collect::<Vec<_>>(),
            "bare /logout must not remove any provider credential"
        );
        assert!(route.resolver.resolve(Some("gpt-test")).is_ok());
        runtime.close().await;
    });
}

#[test]
fn targeted_logout_surfaces_sign_out_failure_without_claiming_success() {
    block_on(async {
        let auth = FakeAuth::new(vec![AccountRecord::signed_in("acct-1")]);
        let transport = TestTransport::new();
        let env = Arc::new(Mutex::new(HashMap::new()));
        let root = TempDir::new().unwrap();
        let runtime = open_runtime(
            root.path().join("store"),
            "conv-logout-failure",
            true,
            auth.clone(),
            transport,
            env,
        );
        let _ = runtime.list_models(true).await.unwrap();
        auth.set_sign_out_failure(Some(AuthFailure::denied(
            "sign_out_denied",
            "sign-out refused",
        )));
        let failure = runtime
            .logout(vec!["chatgpt".to_string(), "acct-1".to_string()])
            .await
            .unwrap_err();
        assert!(
            matches!(&failure, Fault::Model(error) if error.stop == Stop::AuthDenied
                && error.code.as_deref() == Some("sign_out_denied")),
            "{failure:?}"
        );
        assert_eq!(auth.sign_out_calls(), vec!["acct-1".to_string()]);
        let entries = runtime.list_models(true).await.unwrap();
        assert!(
            entries
                .iter()
                .any(|entry| entry.key.account.as_deref() == Some("acct-1"))
        );
        runtime.close().await;
    });
}

#[test]
fn the_saved_default_survives_a_restart_and_a_logged_out_route_fails_closed() {
    block_on(async {
        let auth = FakeAuth::new(vec![AccountRecord::signed_in("acct-1")]);
        auth.set_discovery("acct-1", Ok(vec!["gpt-test".to_string()]));
        let transport = TestTransport::new();
        let env = Arc::new(Mutex::new(HashMap::from([(
            "OPENCODE_GO_API_KEY".to_string(),
            "go-key-not-real".to_string(),
        )])));
        let root = TempDir::new().unwrap();
        let store = root.path().join("store");
        let make = || {
            open_runtime(
                store.clone(),
                "conv-launch-key",
                true,
                auth.clone(),
                transport.clone(),
                env.clone(),
            )
        };
        let go_default = ModelKey::new("opencode-go", None, DEEPSEEK_V4_1_FLASH_MODEL_ID);
        let explicit = ModelKey::new(CHATGPT, Some("acct-1".to_string()), "gpt-test");

        let runtime = make();
        runtime.login(vec!["api-key".to_string()]).await.unwrap();
        runtime.submit_secret("sk-key".to_string()).await.unwrap();
        runtime.save_default(Some(&go_default)).unwrap();
        assert_eq!(runtime.default_model().unwrap(), Some(go_default.clone()));
        let failure = runtime
            .logout(vec!["chatgpt".to_string(), "acct-1".to_string()])
            .await
            .unwrap();
        assert!(failure.contains("acct-1"));
        runtime.close().await;

        let restarted = make();
        assert_eq!(restarted.default_model().unwrap(), Some(go_default));
        let error = restarted
            .prepare_route(&explicit)
            .await
            .err()
            .expect("logged-out route must fail");
        assert!(
            matches!(&error, Fault::Model(model) if model.stop == Stop::AuthDenied),
            "{error:?}"
        );
        assert!(transport.captures().is_empty(), "no fallback dispatch");
        restarted.close().await;
    });
}

#[test]
fn merged_models_include_local_key_entries_and_all_go_models_only_with_key() {
    block_on(async {
        let auth = FakeAuth::new(Vec::new());
        let transport = TestTransport::new();
        let env = Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let root = TempDir::new().unwrap();
        let runtime = open_at(
            root.path().join("store"),
            "conv-merged".to_string(),
            true,
            RuntimeDeps {
                accounts: auth.clone(),
                discovery: auth.clone(),
                sign_out: auth.clone(),
                refresher: auth.clone(),
                env: Arc::new(move |name| env.lock().unwrap().get(name).cloned()),
                client: launcher::ClientDeps {
                    transport,
                    decoder: Arc::new(OpenAiDecoder::new()),
                },
                endpoints: Arc::default(),
                anthropic_http: Arc::new(|_| Err(anyhow::anyhow!("offline test"))),
                browser: auth.clone(),
                go_discovery: Arc::new(mote::providers::opencode_go::NoopGoDiscovery),
            },
        )
        .unwrap();

        runtime.login(vec!["api-key".to_string()]).await.unwrap();
        runtime.submit_secret("sk-key".to_string()).await.unwrap();
        let api = ModelKey::new(API_KEY, None, "gpt-local");
        runtime.save_default(Some(&api)).unwrap();
        let entries = runtime.list_models(false).await.unwrap();
        assert!(entries.iter().any(|entry| entry.key == api));

        assert!(
            !entries
                .iter()
                .any(|entry| entry.key.connection == "opencode-go")
        );
        runtime
            .login(vec!["opencode-go".to_string()])
            .await
            .unwrap();
        runtime.submit_secret("go-key".to_string()).await.unwrap();
        let entries = runtime.list_models(false).await.unwrap();
        for model in GoCatalog::bundled().specs() {
            assert!(entries.iter().any(|entry| {
                entry.key.connection == "opencode-go" && entry.key.model == model.id
            }));
        }
        runtime.close().await;
    });
}

#[test]
fn a_configured_endpoint_signs_in_answers_and_signs_out_like_a_built_in_one() {
    block_on(async {
        let auth = FakeAuth::new(Vec::new());
        let transport = TestTransport::new();
        let root = TempDir::new().unwrap();
        let endpoints = Endpoints::parse(
            r#"{
                "box": {"api": "openai-chat", "base_url": "https://box.example/v1",
                        "models": [{"id": "m", "context_window": 32000}]},
                "free": {"api": "openai-chat", "base_url": "http://localhost:1/v1", "auth": "none"}
            }"#,
        )
        .unwrap();
        let runtime = open_at(
            root.path().join("store"),
            "conv-endpoint".to_string(),
            true,
            RuntimeDeps {
                accounts: auth.clone(),
                discovery: auth.clone(),
                sign_out: auth.clone(),
                refresher: auth.clone(),
                env: Arc::new(|_| None),
                client: launcher::ClientDeps {
                    transport: transport.clone(),
                    decoder: Arc::new(OpenAiDecoder::new()),
                },
                endpoints: Arc::new(endpoints),
                anthropic_http: Arc::new(|_| Err(anyhow::anyhow!("offline test"))),
                browser: auth.clone(),
                go_discovery: Arc::new(mote::providers::opencode_go::NoopGoDiscovery),
            },
        )
        .unwrap();
        let key = ModelKey::new("box", None, "m");
        let listed = || async {
            let entries = runtime.list_models(false).await.unwrap();
            entries.iter().any(|entry| entry.key == key)
        };

        // No key yet: not offered, not usable, and the name is suggested.
        assert!(!listed().await);
        assert!(runtime.prepare_route(&key).await.is_err());
        assert_eq!(
            login_states(&runtime).await,
            [
                ("chatgpt".to_string(), None),
                ("api-key".to_string(), None),
                ("anthropic".to_string(), None),
                ("opencode-go".to_string(), None),
                ("box".to_string(), None),
                ("free".to_string(), Some("no key needed".to_string())),
            ]
        );

        runtime.login(vec!["box".to_string()]).await.unwrap();
        runtime.submit_secret("sk-box".to_string()).await.unwrap();
        assert!(listed().await);
        let route = runtime.prepare_route(&key).await.unwrap();
        assert_eq!(route.limits.window, 32_000);

        transport.push(go_sse("from the box"));
        let reply = attempt_ok(&route.model, "m", "box").await.unwrap();
        assert_eq!(reply.text, "from the box");
        assert_eq!(reply.metadata.unwrap().provider, "box");
        let sent = transport.captures().remove(0);
        assert_eq!(sent.connection, "box");
        assert_eq!(sent.route, "https://box.example/v1/chat/completions");
        assert_eq!(
            transport.header("authorization").as_deref(),
            Some("Bearer sk-box")
        );
        assert_eq!(transport.header("x-opencode-session"), None);

        // Signing out stops the open route as well as new ones.
        let message = runtime.logout(vec!["box".to_string()]).await.unwrap();
        assert_eq!(message, "signed out box");
        let error = attempt_ok(&route.model, "m", "box").await.unwrap_err();
        assert_eq!(error.stop, Stop::AuthDenied);
        assert!(!listed().await);
        assert_eq!(transport.captures().len(), 1);

        let error = runtime.login(vec!["free".to_string()]).await.unwrap_err();
        assert!(format!("{error:?}").contains("does not use a key"));
        let gone = ModelKey::new("removed", None, "m");
        let Err(error) = runtime.prepare_route(&gone).await else {
            panic!("a connection that is gone must not route");
        };
        assert!(format!("{error:?}").contains("connections.json"));
        runtime.close().await;
    });
}

#[cfg(unix)]
#[test]
fn a_key_command_connection_ignores_stored_keys_and_needs_no_login() {
    block_on(async {
        let auth = FakeAuth::new(Vec::new());
        let transport = TestTransport::new();
        let root = TempDir::new().unwrap();
        let store = root.path().join("store");
        let open = |source: &str| {
            let endpoints = Endpoints::parse(&format!(
                r#"{{"work": {{"api": "openai-chat", "base_url": "https://work.example/v1"{source}}}}}"#
            ))
            .unwrap();
            open_at(
                store.clone(),
                "conv-key-command".to_string(),
                true,
                RuntimeDeps {
                    accounts: auth.clone(),
                    discovery: auth.clone(),
                    sign_out: auth.clone(),
                    refresher: auth.clone(),
                    env: Arc::new(|_| None),
                    client: launcher::ClientDeps {
                        transport: transport.clone(),
                        decoder: Arc::new(OpenAiDecoder::new()),
                    },
                    endpoints: Arc::new(endpoints),
                    anthropic_http: Arc::new(|_| Err(anyhow::anyhow!("offline test"))),
                    browser: auth.clone(),
                    go_discovery: Arc::new(mote::providers::opencode_go::NoopGoDiscovery),
                },
            )
            .unwrap()
        };

        // A key saved before the connection had a command.
        let runtime = open("");
        runtime.login(vec!["work".to_string()]).await.unwrap();
        runtime
            .submit_secret("sk-stored".to_string())
            .await
            .unwrap();
        runtime.close().await;

        let runtime = open(r#", "key_command": ["sh", "-c", "echo sk-command"]"#);
        assert_eq!(
            login_states(&runtime).await.last().unwrap(),
            &("work".to_string(), Some("key_command".to_string()))
        );
        for refused in [
            runtime.login(vec!["work".to_string()]).await.map(drop),
            runtime.logout(vec!["work".to_string()]).await.map(drop),
        ] {
            let error = format!("{:?}", refused.unwrap_err());
            assert!(error.contains("its key_command"), "{error}");
        }

        let route = runtime
            .prepare_route(&ModelKey::new("work", None, "m"))
            .await
            .unwrap();
        transport.push(go_sse("from work"));
        attempt_ok(&route.model, "m", "work").await.unwrap();
        assert_eq!(
            transport.header("authorization").as_deref(),
            Some("Bearer sk-command")
        );

        // The server turns the key down: `/login` would not help.
        transport
            .replies
            .lock()
            .unwrap()
            .push_back(TransportResponse {
                status: 401,
                ..response(String::new())
            });
        let error = attempt_ok(&route.model, "m", "work").await.unwrap_err();
        assert_eq!(error.stop, Stop::AuthDenied);
        let message = error.message.unwrap_or_default();
        assert!(message.contains("check key_command"), "{message}");
        assert!(!message.contains("/login"), "{message}");
        runtime.close().await;
    });
}

#[test]
fn go_session_header_is_stable_across_restarts_and_unique_across_projects() {
    block_on(async {
        let auth = FakeAuth::new(Vec::new());
        let transport = TestTransport::new();
        let env = Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let root = TempDir::new().unwrap();
        let store = root.path().join("store");
        let work_a = root.path().join("project-a");
        let work_b = root.path().join("project-b");
        std::fs::create_dir_all(&work_a).unwrap();
        std::fs::create_dir_all(&work_b).unwrap();
        let conversation_a = Runtime::conversation_id(&work_a, "session-1");
        assert!(conversation_a.starts_with("ses_"), "{conversation_a}");
        assert_eq!(
            conversation_a,
            Runtime::conversation_id(&work_a, "session-1"),
            "same project and session keeps the same conversation header"
        );
        assert_ne!(
            conversation_a,
            Runtime::conversation_id(&work_b, "session-1"),
            "different projects get different conversation headers"
        );

        let make = |conversation: String| {
            open_at(
                store.clone(),
                conversation,
                true,
                RuntimeDeps {
                    accounts: auth.clone(),
                    discovery: auth.clone(),
                    sign_out: auth.clone(),
                    refresher: auth.clone(),
                    env: Arc::new({
                        let env = env.clone();
                        move |name| env.lock().unwrap().get(name).cloned()
                    }),
                    client: launcher::ClientDeps {
                        transport: transport.clone(),
                        decoder: Arc::new(OpenAiDecoder::new()),
                    },
                    endpoints: Arc::default(),
                    anthropic_http: Arc::new(|_| Err(anyhow::anyhow!("offline test"))),
                    browser: auth.clone(),
                    go_discovery: Arc::new(mote::providers::opencode_go::NoopGoDiscovery),
                },
            )
            .unwrap()
        };
        let runtime = make(conversation_a.clone());
        runtime
            .login(vec!["opencode-go".to_string()])
            .await
            .unwrap();
        runtime.submit_secret("go-key".to_string()).await.unwrap();
        let key = ModelKey::new("opencode-go", None, DEEPSEEK_V4_1_FLASH_MODEL_ID);
        let route = runtime.prepare_route(&key).await.unwrap();
        transport.push(go_sse("hello"));
        let reply = attempt_ok(&route.model, DEEPSEEK_V4_1_FLASH_MODEL_ID, "opencode-go")
            .await
            .unwrap();
        assert_eq!(reply.text, "hello");
        let first_header = transport.header("x-opencode-session").unwrap();
        assert_eq!(first_header, conversation_a);
        let first = transport.captures().remove(0);
        assert!(first.route.contains("chat/completions"), "{}", first.route);
        let body = String::from_utf8_lossy(&first.body);
        assert!(body.contains(DEEPSEEK_V4_1_FLASH_MODEL_ID), "{body}");
        runtime.close().await;

        let restarted = make(conversation_a.clone());
        let route = restarted.prepare_route(&key).await.unwrap();
        transport.push(go_sse("again"));
        attempt_ok(&route.model, DEEPSEEK_V4_1_FLASH_MODEL_ID, "opencode-go")
            .await
            .unwrap();
        assert_eq!(
            transport.header("x-opencode-session").as_deref(),
            Some(conversation_a.as_str())
        );
        restarted.close().await;

        let other = make(Runtime::conversation_id(&work_b, "session-1"));
        let route = other.prepare_route(&key).await.unwrap();
        transport.push(go_sse("other"));
        attempt_ok(&route.model, DEEPSEEK_V4_1_FLASH_MODEL_ID, "opencode-go")
            .await
            .unwrap();
        let headers: Vec<String> = transport
            .captures()
            .iter()
            .map(|capture| {
                capture
                    .headers
                    .iter()
                    .find(|(name, _)| name == "x-opencode-session")
                    .unwrap()
                    .1
                    .clone()
            })
            .collect();
        assert_eq!(headers[0], headers[1]);
        assert_ne!(headers[1], headers[2]);
        other.close().await;
    });
}

#[test]
fn fail_closed_errors_are_typed_and_never_dispatch_another_route() {
    block_on(async {
        let auth = FakeAuth::new(vec![AccountRecord::signed_in("acct-1")]);
        auth.set_discovery(
            "acct-1",
            Err(AuthFailure::denied(
                "discovery_denied",
                "provider denied discovery",
            )),
        );
        let transport = TestTransport::new();
        let env = Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let root = TempDir::new().unwrap();
        let runtime = open_at(
            root.path().join("store"),
            "conv-fail".to_string(),
            true,
            RuntimeDeps {
                accounts: auth.clone(),
                discovery: auth.clone(),
                sign_out: auth.clone(),
                refresher: auth.clone(),
                env: Arc::new(move |name| env.lock().unwrap().get(name).cloned()),
                client: launcher::ClientDeps {
                    transport: transport.clone(),
                    decoder: Arc::new(OpenAiDecoder::new()),
                },
                endpoints: Arc::default(),
                anthropic_http: Arc::new(|_| Err(anyhow::anyhow!("offline test"))),
                browser: auth.clone(),
                go_discovery: Arc::new(mote::providers::opencode_go::NoopGoDiscovery),
            },
        )
        .unwrap();
        let failure = match runtime
            .prepare_route(&ModelKey::new(
                CHATGPT,
                Some("acct-1".to_string()),
                "gpt-test",
            ))
            .await
        {
            Ok(_) => panic!("expected discovery denial"),
            Err(failure) => failure,
        };
        match failure {
            Fault::Model(error) => {
                assert_eq!(error.stop, Stop::AuthDenied, "{error:?}");
                assert_eq!(error.code.as_deref(), Some("discovery_denied"));
                assert_eq!(error.provider.as_deref(), Some("openai"));
                assert_eq!(error.connection.as_deref(), Some(CHATGPT));
            }
            other => panic!("expected typed model fault, got {other:?}"),
        }
        assert!(
            runtime.list_models(true).await.unwrap().is_empty(),
            "denied discovery drops cached availability instead of authorizing"
        );
        let missing = match runtime
            .prepare_route(&ModelKey::new(API_KEY, None, "gpt-test"))
            .await
        {
            Ok(_) => panic!("expected missing credential error"),
            Err(failure) => failure,
        };
        assert!(
            matches!(&missing, Fault::Model(error) if error.stop == Stop::AuthDenied
                && error.code.as_deref() == Some("credential_unavailable")),
            "{missing:?}"
        );
        assert!(transport.captures().is_empty());
        runtime.close().await;
    });
}

/// What `/login` offers: each connection and how it is connected.
async fn login_states(runtime: &Runtime) -> Vec<(String, Option<String>)> {
    match runtime.login(Vec::new()).await.unwrap() {
        ProviderActionReply::Choose(choices) => choices
            .into_iter()
            .map(|choice| (choice.connection, choice.connected))
            .collect(),
        other => panic!("expected the list of connections, got {other:?}"),
    }
}

#[test]
fn a_missing_credential_gives_no_route_and_says_how_to_connect() {
    block_on(async {
        for interactive in [false, true] {
            let auth = FakeAuth::new(Vec::new());
            let transport = TestTransport::new();
            let env = Arc::new(Mutex::new(HashMap::<String, String>::new()));
            let root = TempDir::new().unwrap();
            let runtime = open_runtime(
                root.path().join("store"),
                "conv-missing",
                interactive,
                auth,
                transport.clone(),
                env,
            );
            for connection in [CHATGPT, API_KEY] {
                let key = ModelKey::new(connection, None, "gpt-test");
                assert!(!runtime.connected(&key).await.unwrap());
            }
            let failure = runtime
                .prepare_route(&ModelKey::new(API_KEY, None, "gpt-test"))
                .await
                .err()
                .expect("no route without a key");
            assert!(
                matches!(&failure, Fault::Model(error) if error.stop == Stop::AuthDenied
                    && error.code.as_deref() == Some("credential_unavailable")
                    && error
                        .message
                        .as_deref()
                        .is_some_and(|message| message.contains("/login or /models"))),
                "{failure:?}"
            );
            assert!(transport.captures().is_empty());
            runtime.close().await;
        }
    });
}

#[test]
fn login_lists_a_key_from_the_environment_by_name_only() {
    block_on(async {
        let env = Arc::new(Mutex::new(HashMap::from([(
            "ANTHROPIC_API_KEY".to_string(),
            "sk-from-environment".to_string(),
        )])));
        let root = TempDir::new().unwrap();
        let runtime = open_runtime(
            root.path().join("store"),
            "conv-env",
            true,
            FakeAuth::new(vec![AccountRecord::signed_in("acct-1")]),
            TestTransport::new(),
            env,
        );
        let states = login_states(&runtime).await;
        assert_eq!(states[0], ("chatgpt".to_string(), Some("signed in".into())));
        assert_eq!(states[1], ("api-key".to_string(), None));
        assert_eq!(
            states[2],
            (
                "anthropic".to_string(),
                Some("ANTHROPIC_API_KEY set".into())
            )
        );
        let listed = format!("{:?}", runtime.login(Vec::new()).await.unwrap());
        assert!(!listed.contains("sk-from-environment"), "{listed}");
        runtime.close().await;
    });
}

mod terminal_management {
    use super::*;
    use mote::contracts::{ModelAddress, ModelResolver};
    use mote::headless::{PersistentConfig, PersistentHeadless, ProviderActions};
    use mote::terminal::{
        CaptureSink, Clock, InputEvent, LoopConfig, ManualClock, SharedQueueInput, TraceEntry,
        WriteKind, run_terminal,
    };

    struct UnusedModel;

    impl Model for UnusedModel {
        fn attempt(
            &self,
            _req: Arc<Request>,
            _cancel: CancelToken,
            _emit: Arc<dyn Fn(mote::contracts::Preview) + Send + Sync>,
        ) -> Pending<'_, Result<Reply, ModelError>> {
            Box::pin(async {
                Err(ModelError::with_code(
                    Stop::Failed,
                    "unused",
                    "launch model should not be called",
                ))
            })
        }
    }

    struct InitialResolver;

    impl ModelResolver for InitialResolver {
        fn resolve(&self, _alias: Option<&str>) -> ResultOf<ModelAddress> {
            Ok(ModelAddress {
                model: "scripted-launch".to_string(),
                connection: "scripted".to_string(),
            })
        }
    }

    fn live_contains(trace: &Arc<Mutex<Vec<TraceEntry>>>, needle: &str) -> bool {
        trace
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Live)
            .is_some_and(|entry| entry.lines.iter().any(|line| line.contains(needle)))
    }

    fn any_contains(trace: &Arc<Mutex<Vec<TraceEntry>>>, needle: &str) -> bool {
        trace
            .lock()
            .unwrap()
            .iter()
            .any(|entry| entry.lines.iter().any(|line| line.contains(needle)))
    }

    async fn wait_until(label: &str, condition: impl Fn() -> bool) {
        within(async {
            while !condition() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("terminal condition timed out: {label}"));
    }

    fn push_line(input: &SharedQueueInput, text: &str) {
        for ch in text.chars() {
            input.push(InputEvent::Char(ch));
        }
        input.push(InputEvent::Enter);
    }

    async fn finish(input: SharedQueueInput, handle: tokio::task::JoinHandle<ResultOf<()>>) {
        input.push(InputEvent::InterruptKey);
        let mut presses = 0usize;
        while !handle.is_finished() {
            tokio::task::yield_now().await;
            presses += 1;
            if presses.is_multiple_of(1000) {
                input.push(InputEvent::InterruptKey);
            }
        }
        handle.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn real_terminal_runtime_picker_refresh_login_and_turn_are_offline() {
        let auth = FakeAuth::new(vec![AccountRecord::signed_in("acct-1")]);
        auth.set_discovery("acct-1", Ok(vec!["gpt-test".to_string()]));
        let transport = TestTransport::new();
        transport.push(openai_sse("runtime reply"));
        let env = Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let root = TempDir::new().unwrap();
        let store_root = root.path().join("store");
        let work = root.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let runtime = open_runtime(
            store_root.clone(),
            "conv-terminal",
            false,
            auth.clone(),
            transport.clone(),
            env.clone(),
        );
        runtime.start_background_refresh();
        let (tx, rx) = watch::channel(false);
        auth.hold_discovery(rx);
        wait_until("startup refresh", || {
            auth.discovery_calls.load(Ordering::SeqCst) >= 1
        })
        .await;

        let config = PersistentConfig {
            init: None,
            home: Some(root.path().join("home")),
            store_root: store_root.clone(),
            directory: work,
            route: Some(PreparedRoute {
                effort: Default::default(),
                model: Arc::new(UnusedModel),
                resolver: Arc::new(InitialResolver),
                limits: mote::providers::model_sizes::UNLISTED_LIMITS,
            }),
            model_alias: None,
            observe: Arc::new(|_, _| {}),
        };
        let headless = Arc::new(
            PersistentHeadless::new(config)
                .with_provider_actions(runtime.clone() as Arc<dyn ProviderActions>),
        );
        within(headless.create("s1")).await.unwrap().unwrap();

        let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let trace = sink.trace_handle();
        let input = SharedQueueInput::new();
        let handle = tokio::spawn(run_terminal(
            headless.clone(),
            input.clone(),
            sink,
            clock,
            LoopConfig {
                width: 100,
                height: 24,
                tick_interval: Duration::from_millis(1),
            },
        ));

        push_line(&input, "/models");
        wait_until("picker prompt", || live_contains(&trace, "models>")).await;
        // Input and picker rendering stay responsive while refresh is held.
        for ch in "gpt".chars() {
            input.push(InputEvent::Char(ch));
        }
        wait_until("picker query", || live_contains(&trace, "models> gpt")).await;
        assert_eq!(
            auth.discovery_calls.load(Ordering::SeqCst),
            1,
            "picker refresh coalesced onto held startup refresh"
        );
        tx.send(true).unwrap();
        wait_until("picker rows", || {
            live_contains(&trace, "gpt-test") && live_contains(&trace, "chatgpt")
        })
        .await;
        assert_eq!(transport.captures().len(), 0, "no dispatch before submit");

        input.push(InputEvent::Enter);
        wait_until("selected and saved", || {
            any_contains(&trace, "selected and saved as default")
        })
        .await;

        push_line(&input, "hello");
        wait_until("turn dispatched", || {
            !transport.captures().is_empty() && !headless.is_busy()
        })
        .await;
        wait_until("runtime reply", || any_contains(&trace, "runtime reply")).await;
        assert_eq!(transport.captures().len(), 1);
        assert_eq!(transport.captures()[0].connection, CHATGPT);

        push_line(&input, "/login api-key");
        wait_until("login prompt", || {
            live_contains(&trace, "API key for api-key")
        })
        .await;
        for ch in "sk-integrated-secret".chars() {
            input.push(InputEvent::Char(ch));
        }
        wait_until("masked secret", || live_contains(&trace, "••••")).await;
        assert!(
            !any_contains(&trace, "sk-integrated-secret"),
            "masked secret must not appear in the trace"
        );
        input.push(InputEvent::Enter);
        wait_until("stored key", || {
            any_contains(&trace, "stored API key for api-key")
        })
        .await;

        finish(input, handle).await;
        within(headless.shutdown()).await.unwrap();
        runtime.close().await;

        // A fresh runtime reads the saved default from persistent settings.
        let restarted = open_runtime(
            store_root,
            "conv-terminal-restart",
            false,
            auth,
            transport,
            env,
        );
        assert_eq!(
            restarted.default_model().unwrap(),
            Some(ModelKey::new(
                CHATGPT,
                Some("acct-1".to_string()),
                "gpt-test"
            ))
        );
        restarted.close().await;
    }

    /// A client with nothing connected: no launch route, a signed-out store of
    /// accounts and an empty environment.
    struct Unprovided {
        root: TempDir,
        transport: Arc<TestTransport>,
        runtime: Arc<Runtime>,
        headless: Arc<PersistentHeadless>,
    }

    impl Unprovided {
        fn open(root: TempDir, transport: Arc<TestTransport>) -> Unprovided {
            let store_root = root.path().join("store");
            let work = root.path().join("work");
            std::fs::create_dir_all(&work).unwrap();
            let runtime = open_runtime(
                store_root.clone(),
                "conv-first-run",
                true,
                FakeAuth::new(Vec::new()),
                transport.clone(),
                Arc::default(),
            );
            let headless = Arc::new(
                PersistentHeadless::new(PersistentConfig {
                    init: None,
                    home: Some(root.path().join("home")),
                    store_root,
                    directory: work,
                    route: None,
                    model_alias: None,
                    observe: Arc::new(|_, _| {}),
                })
                .with_provider_actions(runtime.clone() as Arc<dyn ProviderActions>),
            );
            Unprovided {
                root,
                transport,
                runtime,
                headless,
            }
        }

        async fn close(self) -> (TempDir, Arc<TestTransport>) {
            within(self.headless.shutdown()).await.unwrap();
            self.runtime.close().await;
            (self.root, self.transport)
        }
    }

    #[tokio::test]
    async fn a_first_prompt_is_kept_while_the_user_connects_and_picks_a_model() {
        let client = Unprovided::open(TempDir::new().unwrap(), TestTransport::new());
        let (headless, transport) = (client.headless.clone(), client.transport.clone());
        transport.push(openai_sse("first answer"));
        within(headless.start()).await.unwrap().unwrap();

        let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let trace = sink.trace_handle();
        let input = SharedQueueInput::new();
        let handle = tokio::spawn(run_terminal(
            headless.clone(),
            input.clone(),
            sink,
            clock,
            LoopConfig {
                width: 100,
                height: 24,
                tick_interval: Duration::from_millis(1),
            },
        ));

        push_line(&input, "!!printf %s-%s needs none");
        // Its output is live until it has ended, and holds the next prompt back.
        wait_until("a command without a model", || {
            let trace = trace.lock().unwrap();
            let mut done = trace.iter().filter(|entry| entry.kind != WriteKind::Live);
            done.any(|entry| entry.lines.iter().any(|line| line.contains("needs-none")))
        })
        .await;
        assert!(!any_contains(&trace, "Connect a provider"));

        push_line(&input, "explain this");
        wait_until("login list", || live_contains(&trace, "Connect a provider")).await;
        assert!(any_contains(
            &trace,
            "no model is connected · your draft is kept"
        ));
        assert!(headless.session_fresh(), "nothing was saved");

        // ChatGPT is listed first, the OpenAI key second.
        input.push(InputEvent::Down);
        input.push(InputEvent::Enter);
        wait_until("key prompt", || {
            live_contains(&trace, "API key for api-key")
        })
        .await;
        for ch in "sk-first-run".chars() {
            input.push(InputEvent::Char(ch));
        }
        input.push(InputEvent::Enter);
        // A key lists no models, so the picker asks for an ID.
        wait_until("model picker", || {
            live_contains(&trace, "type the model ID after api-key:")
        })
        .await;
        for ch in "gpt-test".chars() {
            input.push(InputEvent::Char(ch));
        }
        input.push(InputEvent::Enter);
        wait_until("ready to send", || {
            any_contains(&trace, "press Enter to send")
        })
        .await;
        wait_until("kept draft", || live_contains(&trace, "explain this")).await;
        assert!(transport.captures().is_empty(), "never sent by itself");
        assert!(!any_contains(&trace, "sk-first-run"));

        input.push(InputEvent::Enter);
        wait_until("answer", || any_contains(&trace, "first answer")).await;
        wait_until("idle", || !headless.is_busy()).await;
        assert_eq!(transport.captures().len(), 1);
        assert_eq!(transport.captures()[0].connection, API_KEY);
        let session = headless.session_id().expect("a session");

        // Signing out drops the route, so the next prompt is held too.
        push_line(&input, "/logout api-key");
        wait_until("signed out", || headless.model_missing().is_some()).await;
        push_line(&input, "once more");
        wait_until("held again", || {
            live_contains(&trace, "Connect a provider")
                && any_contains(&trace, "api-key is not connected · your draft is kept")
        })
        .await;
        assert_eq!(transport.captures().len(), 1);

        finish(input, handle).await;
        drop(headless);
        let (root, transport) = client.close().await;

        // The session still opens to be read, and keeps its model.
        let client = Unprovided::open(root, transport);
        within(client.headless.resume(&session))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            client.headless.model_missing().as_deref(),
            Some("api-key is not connected")
        );
        client.close().await;
    }

    #[tokio::test]
    async fn signing_in_connects_the_default_model_and_an_id_can_be_typed() {
        let client = Unprovided::open(TempDir::new().unwrap(), TestTransport::new());
        let headless = client.headless.clone();
        client
            .runtime
            .save_default(Some(&ModelKey::new(API_KEY, None, "gpt-test")))
            .unwrap();
        within(headless.start()).await.unwrap().unwrap();

        let refused = within(headless.turn("too early".to_string()))
            .await
            .unwrap();
        assert!(
            matches!(&refused, Err(Fault::NoModel(reason)) if reason == "api-key is not connected"),
            "{refused:?}"
        );
        let retried = within(headless.retry()).await.unwrap();
        assert!(matches!(retried, Err(Fault::NoModel(_))), "{retried:?}");
        assert!(headless.session_fresh(), "nothing was saved");

        within(headless.provider_login(vec![API_KEY.to_string()]))
            .await
            .unwrap()
            .unwrap();
        let reply = within(headless.provider_secret("sk-default".to_string()))
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(&reply, ProviderActionReply::Connected { model: Some(model), .. }
                if model == "api-key:gpt-test"),
            "{reply:?}"
        );
        assert_eq!(headless.model_missing(), None);
        let database =
            rusqlite::Connection::open(client.root.path().join("store/sessions.sqlite3")).unwrap();
        let saved: i64 = database
            .query_row("SELECT count(*) FROM sessions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(saved, 0, "signing in alone saves no session");

        within(headless.provider_model(vec!["api-key:Custom-Model".to_string()]))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            headless.active_model_key(),
            Some(ModelKey::new(API_KEY, None, "Custom-Model"))
        );
        assert!(client.transport.captures().is_empty());
        drop(headless);
        client.close().await;
    }
}

fn isolated_mote_command(root: &std::path::Path) -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_mote"));
    command
        .env("XDG_CONFIG_HOME", root.join("xdg-config"))
        .env("XDG_DATA_HOME", root.join("xdg-data"))
        .env("XDG_CACHE_HOME", root.join("xdg-cache"))
        .env("HOME", root.join("home"))
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENCODE_GO_API_KEY");
    command
}

#[test]
fn cli_list_models_returns_before_creating_any_session_store() {
    let root = TempDir::new().unwrap();
    let session_store = root.path().join("session-store");
    let output = isolated_mote_command(root.path())
        .args([
            "--models",
            "--store",
            session_store.to_str().unwrap(),
            "--dir",
            root.path().to_str().unwrap(),
        ])
        .output()
        .expect("run mote --models");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("no models listed yet")
            && stdout.contains("--connection api-key --model ID")
            && stdout.contains("/models (Enter)"),
        "stdout: {stdout}"
    );
    assert!(
        !session_store.exists(),
        "--models must return before session store setup"
    );
}

#[test]
fn runtime_close_cancels_held_startup_discovery_promptly() {
    block_on(async {
        let auth = FakeAuth::new(vec![AccountRecord::signed_in("acct-1")]);
        let transport = TestTransport::new();
        let env = Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let root = TempDir::new().unwrap();
        let runtime = open_runtime(
            root.path().join("store"),
            "conv-close",
            false,
            auth.clone(),
            transport,
            env,
        );
        let (tx, rx) = watch::channel(false);
        auth.hold_discovery(rx);
        runtime.start_background_refresh();
        within(async {
            while auth.discovery_calls.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        // The held discovery future only returns when cancelled; close
        // must cancel it and finish instead of hanging on the gate.
        within(runtime.close()).await.unwrap();
        drop(tx);
    });
}
