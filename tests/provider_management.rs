//! Phase 7E integration coverage for provider management wired through the
//! production runtime seam with offline injected fakes (ADR 0080).

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::stream;
use mote::contracts::{
    CancelToken, Fault, Message, Model, ModelError, Pending, Reply, Request, ResultOf, Stop,
};
use mote::headless::ProviderActions;
use mote::providers::auth::{
    AccountRecord, AccountSignOut, AccountSource, AuthFailure, ModelDiscovery, TokenRefresher,
};
use mote::providers::catalog::management::ModelKey;
use mote::providers::openai::OpenAiDecoder;
use mote::providers::opencode_go::SUPPORTED_MODEL_IDS;
use mote::providers::transport::{
    ByteStream, Transport, TransportError, TransportRequest, TransportResponse,
};
use tempfile::TempDir;
use tokio::sync::watch;

#[path = "../src/launcher.rs"]
mod launcher;
use launcher::runtime::{BrowserLogin, Runtime, RuntimeDeps};

const CHATGPT: &str = "chatgpt";
const API_KEY: &str = "api-key";

fn within<F: std::future::Future>(
    future: F,
) -> impl std::future::Future<Output = Result<F::Output, ()>> {
    async move {
        tokio::time::timeout(Duration::from_secs(15), future)
            .await
            .map_err(|_| ())
    }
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
        Box::pin(async move {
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
    sessions: &std::path::Path,
    conversation: &str,
    headless: bool,
    auth: Arc<FakeAuth>,
    transport: Arc<TestTransport>,
    env: Arc<Mutex<HashMap<String, String>>>,
) -> Arc<Runtime> {
    Runtime::open(
        store,
        sessions.to_path_buf(),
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
            anthropic_http: Arc::new(|| Err("offline test".to_string())),
            browser: auth,
        },
    )
    .unwrap()
}

fn request(model: &str, connection: &str) -> Arc<Request> {
    Arc::new(Request {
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

#[test]
fn explicit_refresh_sees_changed_upstream_and_coalesces_concurrent_refresh() {
    block_on(async {
        let auth = FakeAuth::new(vec![AccountRecord::signed_in("acct-1")]);
        let transport = TestTransport::new();
        transport.push(openai_sse("validated"));
        let env = Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let root = TempDir::new().unwrap();
        let store = root.path().join("store");
        let sessions = root.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let runtime = Runtime::open(
            store,
            sessions.clone(),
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
                anthropic_http: Arc::new(|| Err("offline test".to_string())),
                browser: auth.clone(),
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
        let sessions = root.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let runtime = Runtime::open(
            store.clone(),
            sessions,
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
                anthropic_http: Arc::new(|| Err("offline test".to_string())),
                browser: auth.clone(),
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
        let sections = root.path().join("sessions");
        std::fs::create_dir_all(&sections).unwrap();
        let runtime = Runtime::open(
            root.path().join("store"),
            sections,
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
                anthropic_http: Arc::new(|| Err("offline test".to_string())),
                browser: auth.clone(),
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
fn bare_logout_shows_usage_without_mutating_credentials() {
    block_on(async {
        let auth = FakeAuth::new(vec![
            AccountRecord::signed_in("acct-1"),
            AccountRecord::signed_in("acct-2"),
        ]);
        let transport = TestTransport::new();
        let env = Arc::new(Mutex::new(HashMap::new()));
        let root = TempDir::new().unwrap();
        let sessions = root.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let runtime = open_runtime(
            root.path().join("store"),
            &sessions,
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
        let sessions = root.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let runtime = open_runtime(
            root.path().join("store"),
            &sessions,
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
fn launch_key_precedence_covers_two_providers_and_logged_out_resume_fails_closed() {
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
        let sessions = root.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let make = || {
            open_runtime(
                store.clone(),
                &sessions,
                "conv-launch-key",
                true,
                auth.clone(),
                transport.clone(),
                env.clone(),
            )
        };
        let go_default = ModelKey::new("opencode-go", None, SUPPORTED_MODEL_IDS[0]);
        let api_session = ModelKey::new(API_KEY, None, "gpt-session");
        let explicit = ModelKey::new(CHATGPT, Some("acct-1".to_string()), "gpt-test");

        let runtime = make();
        runtime.login(vec!["api-key".to_string()]).await.unwrap();
        runtime.submit_secret("sk-key".to_string()).await.unwrap();
        runtime.save_default(Some(&go_default)).unwrap();
        runtime.persist_session_choice("s1", &api_session).unwrap();
        runtime
            .persist_session_choice("s-logged-out", &explicit)
            .unwrap();

        assert_eq!(
            runtime.launch_key(None, None).unwrap(),
            Some(go_default.clone())
        );
        assert_eq!(
            runtime.launch_key(None, Some("s1")).unwrap(),
            Some(api_session.clone())
        );
        assert_eq!(
            runtime
                .launch_key(Some(explicit.clone()), Some("s1"))
                .unwrap(),
            Some(explicit.clone())
        );
        let failure = runtime
            .logout(vec!["chatgpt".to_string(), "acct-1".to_string()])
            .await
            .unwrap();
        assert!(failure.contains("acct-1"));
        runtime.close().await;

        let restarted = make();
        assert_eq!(restarted.launch_key(None, None).unwrap(), Some(go_default));
        assert_eq!(
            restarted.launch_key(None, Some("s1")).unwrap(),
            Some(api_session)
        );
        assert_eq!(
            restarted.launch_key(None, Some("s-logged-out")).unwrap(),
            Some(explicit.clone()),
            "a resumed preference is not replaced by the saved default"
        );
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
        let sessions = root.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let runtime = Runtime::open(
            root.path().join("store"),
            sessions,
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
                anthropic_http: Arc::new(|| Err("offline test".to_string())),
                browser: auth.clone(),
            },
        )
        .unwrap();

        runtime.login(vec!["api-key".to_string()]).await.unwrap();
        runtime.submit_secret("sk-key".to_string()).await.unwrap();
        let api = ModelKey::new(API_KEY, None, "gpt-local");
        runtime.save_default(Some(&api)).unwrap();
        let entries = runtime.list_models(false).await.unwrap();
        assert!(entries.iter().any(|entry| entry.key == api));

        for model in SUPPORTED_MODEL_IDS {
            assert!(
                !entries
                    .iter()
                    .any(|entry| entry.key.connection == "opencode-go"
                        && entry.key.model == *model)
            );
        }
        runtime
            .login(vec!["opencode-go".to_string()])
            .await
            .unwrap();
        runtime.submit_secret("go-key".to_string()).await.unwrap();
        let entries = runtime.list_models(false).await.unwrap();
        for model in SUPPORTED_MODEL_IDS {
            assert!(entries.iter().any(|entry| {
                entry.key.connection == "opencode-go" && entry.key.model == *model
            }));
        }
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
        let sessions = root.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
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
            Runtime::open(
                store.clone(),
                sessions.clone(),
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
                    anthropic_http: Arc::new(|| Err("offline test".to_string())),
                    browser: auth.clone(),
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
        let key = ModelKey::new("opencode-go", None, SUPPORTED_MODEL_IDS[0]);
        let route = runtime.prepare_route(&key).await.unwrap();
        transport.push(go_sse("hello"));
        let reply = attempt_ok(&route.model, SUPPORTED_MODEL_IDS[0], "opencode-go")
            .await
            .unwrap();
        assert_eq!(reply.text, "hello");
        let first_header = transport.header("x-opencode-session").unwrap();
        assert_eq!(first_header, conversation_a);
        let first = transport.captures().remove(0);
        assert!(first.route.contains("chat/completions"), "{}", first.route);
        let body = String::from_utf8_lossy(&first.body);
        assert!(body.contains(SUPPORTED_MODEL_IDS[0]), "{body}");
        runtime.close().await;

        let restarted = make(conversation_a.clone());
        let route = restarted.prepare_route(&key).await.unwrap();
        transport.push(go_sse("again"));
        attempt_ok(&route.model, SUPPORTED_MODEL_IDS[0], "opencode-go")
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
        attempt_ok(&route.model, SUPPORTED_MODEL_IDS[0], "opencode-go")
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
        let sessions = root.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let runtime = Runtime::open(
            root.path().join("store"),
            sessions,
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
                anthropic_http: Arc::new(|| Err("offline test".to_string())),
                browser: auth.clone(),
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

#[test]
fn resumed_session_choice_precedes_saved_default_and_explicit_launch_overrides_both() {
    block_on(async {
        let auth = FakeAuth::new(Vec::new());
        let transport = TestTransport::new();
        let env = Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let root = TempDir::new().unwrap();
        let store = root.path().join("store");
        let sessions = root.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let make = || {
            Runtime::open(
                store.clone(),
                sessions.clone(),
                "conv-precedence".to_string(),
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
                    anthropic_http: Arc::new(|| Err("offline test".to_string())),
                    browser: auth.clone(),
                },
            )
            .unwrap()
        };
        let saved_default = ModelKey::new(API_KEY, None, "gpt-default");
        let resumed_choice = ModelKey::new(API_KEY, None, "gpt-session");
        let runtime = make();
        runtime.login(vec!["api-key".to_string()]).await.unwrap();
        runtime.submit_secret("sk-key".to_string()).await.unwrap();
        runtime.save_default(Some(&saved_default)).unwrap();
        runtime
            .persist_session_choice("s1", &resumed_choice)
            .unwrap();
        runtime.close().await;

        let restarted = make();
        assert_eq!(
            restarted.default_model().unwrap(),
            Some(saved_default.clone())
        );
        assert_eq!(
            restarted.session_model("s1").unwrap(),
            Some(resumed_choice.clone()),
            "resumed session preference beats saved default"
        );
        assert_eq!(restarted.session_model("other").unwrap(), None);
        restarted.set_launch_override(true);
        assert_eq!(
            restarted.session_model("s1").unwrap(),
            None,
            "explicit launch route suppresses resumed session preference"
        );
        assert_eq!(
            restarted.default_model().unwrap(),
            Some(saved_default.clone()),
            "launch override never rewrites the saved default"
        );
        restarted.close().await;

        let reopened = make();
        assert_eq!(reopened.default_model().unwrap(), Some(saved_default));
        assert_eq!(reopened.session_model("s1").unwrap(), Some(resumed_choice));
        reopened.close().await;
    });
}

#[test]
fn interactive_missing_key_returns_typed_recoverable_stub_route() {
    block_on(async {
        let auth = FakeAuth::new(Vec::new());
        let transport = TestTransport::new();
        let env = Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let root = TempDir::new().unwrap();
        let sessions = root.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let runtime = Runtime::open(
            root.path().join("store"),
            sessions,
            "conv-stub".to_string(),
            false,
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
                anthropic_http: Arc::new(|| Err("offline test".to_string())),
                browser: auth.clone(),
            },
        )
        .unwrap();
        let route = runtime
            .prepare_route(&ModelKey::new(API_KEY, None, "gpt-test"))
            .await
            .unwrap();
        let error = attempt_ok(&route.model, "gpt-test", API_KEY)
            .await
            .unwrap_err();
        assert_eq!(error.stop, Stop::AuthDenied, "{error:?}");
        assert_eq!(error.code.as_deref(), Some("credential_unavailable"));
        assert!(
            error
                .message
                .as_deref()
                .is_some_and(|message| message.contains("/login or /models")),
            "{error:?}"
        );
        assert!(transport.captures().is_empty());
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
            if presses % 1000 == 0 {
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
        let sessions = root.path().join("sessions");
        let work = root.path().join("work");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        let runtime = open_runtime(
            store_root.clone(),
            &sessions,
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
            model: Arc::new(UnusedModel),
            resolver: Arc::new(InitialResolver),
            model_alias: None,
            limits: launcher::PRODUCTION_LIMITS,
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
            &sessions,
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
fn cli_list_models_test_is_isolated_from_hostile_ambient_xdg_dirs() {
    let root = TempDir::new().unwrap();
    let hostile = root.path().join("hostile");
    let config = hostile.join("config");
    let cache = hostile.join("cache");
    let data = hostile.join("data");
    let home = hostile.join("home");
    for dir in [&config, &cache, &data, &home] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let settings = config.join("mote/settings.json");
    let models_cache = cache.join("mote/models-cache.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::create_dir_all(models_cache.parent().unwrap()).unwrap();
    let settings_sentinel = b"{not json config sentinel";
    let cache_sentinel = b"{not json cache sentinel";
    let data_sentinel = b"hostile data sentinel";
    std::fs::write(&settings, settings_sentinel).unwrap();
    std::fs::write(&models_cache, cache_sentinel).unwrap();
    let data_marker = data.join("sentinel");
    std::fs::write(&data_marker, data_sentinel).unwrap();

    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "cli_list_models_returns_before_creating_any_session_store",
            "--test-threads=1",
            "--nocapture",
        ])
        .env_clear()
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &config)
        .env("XDG_DATA_HOME", &data)
        .env("XDG_CACHE_HOME", &cache);
    for key in ["PATH", "TMPDIR"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    let output = command.output().expect("run isolated CLI test");
    assert!(
        output.status.success(),
        "child test failed under hostile ambient XDG dirs:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read(&settings).unwrap(),
        settings_sentinel,
        "hostile ambient config sentinel changed"
    );
    assert_eq!(
        std::fs::read(&models_cache).unwrap(),
        cache_sentinel,
        "hostile ambient cache sentinel changed"
    );
    assert_eq!(
        std::fs::read(&data_marker).unwrap(),
        data_sentinel,
        "hostile ambient data sentinel changed"
    );
    assert!(
        !data.join("mote").exists(),
        "hostile ambient data root must not be used"
    );
    assert!(
        !home.join(".config").exists()
            && !home.join(".cache").exists()
            && !home.join(".local").exists(),
        "hostile ambient HOME must not be used"
    );
}

#[test]
fn runtime_close_cancels_held_startup_discovery_promptly() {
    block_on(async {
        let auth = FakeAuth::new(vec![AccountRecord::signed_in("acct-1")]);
        let transport = TestTransport::new();
        let env = Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let root = TempDir::new().unwrap();
        let sessions = root.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let runtime = open_runtime(
            root.path().join("store"),
            &sessions,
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
