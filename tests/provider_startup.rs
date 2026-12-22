//! Offline provider-startup PTY probe (Phase 7E).
//!
//! The probe driver (`experiments/03-inline-terminal-rendering/provider_probe.py`)
//! launches this release test executable under a real PTY with
//! `--ignored --exact provider_startup_probe --nocapture` and an isolated probe tree
//! selected by `MOTE_PROBE_*` environment variables. This test exercises the
//! real `Runtime` (injected account/discovery/auth/transport seams), the real
//! `PersistentHeadless` VM/session stack, and the real terminal frontend.
//!
//! No production credential store, network client, environment credential, or
//! model call is reachable from these fixtures. Missing fixtures fail closed.
//! This PTY-only test is #[ignore]d; normal test runs report it as ignored and
//! only the probe driver launches it with --ignored.
//!
//! Readiness is recorded by writing the wall-clock timestamp in nanoseconds to
//! `MOTE_PROBE_READY_FILE`: after fixture ChatGPT model discovery succeeds, or
//! after local route preparation completes for the Go and scripted routes. The
//! stalled-ChatGPT fixture never writes it. It is independent of terminal
//! prompt rendering and no input is submitted.

#[path = "../src/launcher.rs"]
mod launcher;

use std::env;
use std::fs;
use std::future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use launcher::ClientDeps;
use launcher::runtime::{AnthropicHttpFactory, BrowserLogin, Runtime, RuntimeDeps};
use mote::contracts::{
    CancelToken, DirectModel, DirectRequest, Entry, Limits, Message, Model, ModelAddress,
    ModelError, ModelResolver, Pending, Preview, Reply, Request, ResultOf, Stop,
};
use mote::headless::{PersistentConfig, PersistentHeadless, ProviderActions};
use mote::providers::auth::{
    AccountRecord, AccountSignOut, AccountSource, AuthFailure, FakeAccountSource,
    FakeModelDiscovery, FakeTokenRefresher, ModelDiscovery, TokenRefresher,
};
use mote::providers::catalog::management::{CATALOG_CACHE_FILE, ModelKey, SETTINGS_FILE};
use mote::providers::catalog::{CHATGPT_CONNECTION_ID, OPENCODE_GO_CONNECTION_ID};
use mote::providers::opencode_go::SUPPORTED_MODEL_IDS;
use mote::providers::{
    DecodeSession, EncodedRequest, ProviderDecoder, ResolvedModel, SessionUpdate, Transport,
    TransportError, TransportRequest, TransportResponse,
};
use mote::terminal::{LoopConfig, run_real_with_startup_lines};
use mote::tools::ToolOptions;

const PROBE_ACCOUNT: &str = "probe-account";
const PROBE_MODEL: &str = "probe-model";
const PROBE_GO_KEY: &str = "fixture-go-key";
const PROBE_READY_ENV: &str = "MOTE_PROBE_READY_FILE";
const PROBE_ROOT_ENV: &str = "MOTE_PROBE_ROOT";
const PROBE_SCENARIO_ENV: &str = "MOTE_PROBE_SCENARIO";
const PROBE_CACHE_ENV: &str = "MOTE_PROBE_CACHE";

const SCRIPTED_LIMITS: Limits = Limits {
    window: 100_000,
    reserve: 1_000,
    framing: 100,
};

struct ReadyMarker {
    path: PathBuf,
    written: AtomicBool,
}

impl ReadyMarker {
    fn new(path: PathBuf) -> ReadyMarker {
        ReadyMarker {
            path,
            written: AtomicBool::new(false),
        }
    }

    fn mark(&self) {
        if self.written.swap(true, Ordering::SeqCst) {
            return;
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before unix epoch")
            .as_nanos();
        fs::write(&self.path, format!("{nanos}\n")).expect("write readiness timestamp marker");
    }
}

struct ProbeDiscovery {
    stalled: bool,
    ready: Arc<ReadyMarker>,
    calls: AtomicUsize,
}

impl ModelDiscovery for ProbeDiscovery {
    fn models<'a>(
        &'a self,
        account_id: &'a str,
        cancel: CancelToken,
    ) -> Pending<'a, Result<Vec<String>, AuthFailure>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.stalled {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(AuthFailure::cancelled()),
                    _ = future::pending::<()>() => unreachable!(),
                }
            }
            if account_id != PROBE_ACCOUNT {
                return Err(AuthFailure::unavailable(
                    "unknown_account",
                    "probe fixture has no such account",
                ));
            }
            self.ready.mark();
            Ok(vec![PROBE_MODEL.to_string()])
        })
    }
}

struct ProbeSignOut;

impl AccountSignOut for ProbeSignOut {
    fn sign_out<'a>(
        &'a self,
        _account_id: &'a str,
        _cancel: CancelToken,
    ) -> Pending<'a, Result<(), AuthFailure>> {
        Box::pin(async { Ok(()) })
    }
}

struct StrictTransport {
    calls: AtomicUsize,
}

impl StrictTransport {
    fn new() -> StrictTransport {
        StrictTransport {
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Transport for StrictTransport {
    fn send(
        &self,
        _req: TransportRequest,
    ) -> Pending<'_, Result<TransportResponse, TransportError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Err(TransportError::failed(
                "offline_probe_forbidden",
                "the offline startup probe forbids provider requests",
            ))
        })
    }
}

struct StrictDecoder {
    calls: AtomicUsize,
}

impl StrictDecoder {
    fn new() -> StrictDecoder {
        StrictDecoder {
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

struct StrictDecodeSession;

impl DecodeSession for StrictDecodeSession {
    fn push(&mut self, _chunk: &[u8], _emit: &dyn Fn(Preview)) -> SessionUpdate {
        SessionUpdate::Stopped(ModelError::with_code(
            Stop::Failed,
            "offline_probe_forbidden",
            "the offline startup probe forbids provider decoding",
        ))
    }
}

impl ProviderDecoder for StrictDecoder {
    fn encode(
        &self,
        _resolved: &ResolvedModel,
        _req: &Request,
    ) -> Result<EncodedRequest, ModelError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(ModelError::with_code(
            Stop::Failed,
            "offline_probe_forbidden",
            "the offline startup probe forbids provider encoding",
        ))
    }

    fn session(&self, _resolved: &ResolvedModel) -> Box<dyn DecodeSession> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::new(StrictDecodeSession)
    }
}

struct StrictBrowserLogin;

impl BrowserLogin for StrictBrowserLogin {
    fn login<'a>(
        &'a self,
        _account: Option<&'a str>,
        _cancel: CancelToken,
    ) -> Pending<'a, Result<String, AuthFailure>> {
        Box::pin(async {
            Err(AuthFailure::unavailable(
                "offline_probe_forbidden",
                "the offline startup probe forbids browser login",
            ))
        })
    }
}

fn scripted_reply(input: &[Message]) -> Reply {
    let mut last_user: Option<String> = None;
    let mut summarize = false;
    for message in input {
        match message {
            Message::Instruction(text) if text.contains("Summarize") => summarize = true,
            Message::Conversation(Entry::User(text)) => last_user = Some(text.clone()),
            _ => {}
        }
    }
    let text = if summarize {
        "(scripted) summary of the earlier conversation".to_string()
    } else {
        match last_user {
            Some(text) => format!("(scripted) {text}"),
            None => "(scripted) ready".to_string(),
        }
    };
    Reply {
        usage: None,
        metadata: None,
        text,
        calls: Vec::new(),
    }
}

struct ScriptedModel;

impl Model for ScriptedModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        _cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let reply = scripted_reply(&req.input);
        emit(Preview::Text(reply.text.clone()));
        Box::pin(async move { Ok(reply) })
    }
}

impl DirectModel for ScriptedModel {
    fn request(&self, req: DirectRequest, cancel: CancelToken) -> Pending<'_, ResultOf<Reply>> {
        let reply = scripted_reply(&req.input);
        Box::pin(async move {
            cancel.check()?;
            Ok(reply)
        })
    }
}

struct ScriptedResolver;

impl ModelResolver for ScriptedResolver {
    fn resolve(&self, alias: Option<&str>) -> ResultOf<ModelAddress> {
        Ok(ModelAddress {
            model: alias.unwrap_or("scripted").to_string(),
            connection: "offline".to_string(),
        })
    }
}

fn assert_private_fixture_root(settings_root: &Path, cache: &str) {
    assert!(
        !settings_root.join("credentials").exists(),
        "probe fixture must not contain production credentials"
    );
    let settings_path = settings_root.join(SETTINGS_FILE);
    let cache_path = settings_root.join(CATALOG_CACHE_FILE);
    if cache == "warm" {
        let settings: serde_json::Value =
            serde_json::from_slice(&fs::read(&settings_path).expect("read warm settings fixture"))
                .expect("warm settings fixture is valid JSON");
        assert!(
            settings.get("default_model").is_some_and(|v| v.is_object()),
            "warm settings fixture missing default_model"
        );
        assert!(
            settings.get("preferred").is_some_and(|v| v.is_array()),
            "warm settings fixture missing preferred"
        );
        let cached: serde_json::Value =
            serde_json::from_slice(&fs::read(&cache_path).expect("read warm cache fixture"))
                .expect("warm cache fixture is valid JSON");
        assert!(
            cached
                .get("catalogs")
                .and_then(|v| v.as_array())
                .is_some_and(|rows| !rows.is_empty()),
            "warm cache fixture missing catalogs"
        );
    } else {
        assert!(
            !settings_path.exists(),
            "empty cache fixture unexpectedly has {SETTINGS_FILE}"
        );
        assert!(
            !cache_path.exists(),
            "empty cache fixture unexpectedly has {CATALOG_CACHE_FILE}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "PTY-only: launch via experiments/03-inline-terminal-rendering/provider_probe.py"]
async fn provider_startup_probe() {
    let root =
        PathBuf::from(env::var_os(PROBE_ROOT_ENV).expect("probe fixture missing MOTE_PROBE_ROOT"));
    let scenario = env::var(PROBE_SCENARIO_ENV).expect("probe fixture missing MOTE_PROBE_SCENARIO");
    let cache = env::var(PROBE_CACHE_ENV).expect("probe fixture missing MOTE_PROBE_CACHE");
    let ready_path = PathBuf::from(
        env::var_os(PROBE_READY_ENV).expect("probe fixture missing MOTE_PROBE_READY_FILE"),
    );
    assert!(
        matches!(cache.as_str(), "empty" | "warm"),
        "unknown probe cache fixture: {cache}"
    );
    assert!(
        matches!(scenario.as_str(), "scripted" | "chatgpt" | "opencode-go"),
        "unknown probe scenario: {scenario}"
    );

    let settings_root = root.join("settings");
    let store_root = root.join("store");
    let work_dir = root.join("work");
    assert!(
        store_root.join("s1.jsonl").is_file(),
        "missing seeded session fixture"
    );
    assert!(work_dir.is_dir(), "missing probe work directory");
    assert_private_fixture_root(&settings_root, &cache);
    let ready = Arc::new(ReadyMarker::new(ready_path));
    let stalled = scenario == "chatgpt" && env::var("MOTE_PROBE_STALL").as_deref() == Ok("1");
    let is_chatgpt = scenario == "chatgpt";
    let is_go = scenario == "opencode-go";

    let accounts: Arc<dyn AccountSource> = if is_chatgpt {
        Arc::new(FakeAccountSource::new(vec![AccountRecord::signed_in(
            PROBE_ACCOUNT,
        )]))
    } else {
        Arc::new(FakeAccountSource::new(Vec::new()))
    };
    let mut probe_discovery: Option<Arc<ProbeDiscovery>> = None;
    let discovery: Arc<dyn ModelDiscovery> = if is_chatgpt {
        let discovery = Arc::new(ProbeDiscovery {
            stalled,
            ready: Arc::clone(&ready),
            calls: AtomicUsize::new(0),
        });
        probe_discovery = Some(Arc::clone(&discovery));
        discovery
    } else {
        Arc::new(FakeModelDiscovery::new())
    };
    let refresher: Arc<dyn TokenRefresher> = if is_chatgpt {
        Arc::new(FakeTokenRefresher::new().with_token(PROBE_ACCOUNT, "fixture-access-token"))
    } else {
        Arc::new(FakeTokenRefresher::new())
    };
    let env_fixture: Arc<dyn Fn(&str) -> Option<String> + Send + Sync> =
        Arc::new(move |name: &str| {
            if is_go && name == "OPENCODE_GO_API_KEY" {
                Some(PROBE_GO_KEY.to_string())
            } else {
                None
            }
        });
    let transport = Arc::new(StrictTransport::new());
    let decoder = Arc::new(StrictDecoder::new());
    let anthropic_http: AnthropicHttpFactory =
        Arc::new(|| Err("the offline startup probe forbids HTTP clients".to_string()));
    let deps = RuntimeDeps {
        accounts,
        discovery,
        sign_out: Arc::new(ProbeSignOut),
        refresher,
        env: env_fixture,
        client: ClientDeps {
            transport: Arc::clone(&transport) as Arc<dyn Transport>,
            decoder: Arc::clone(&decoder) as Arc<dyn ProviderDecoder>,
        },
        anthropic_http,
        browser: Arc::new(StrictBrowserLogin),
    };
    let conversation = Runtime::conversation_id(&work_dir, "s1");
    let runtime = Runtime::open(settings_root, store_root.clone(), conversation, false, deps)
        .expect("open offline probe runtime");
    let actions: Arc<dyn ProviderActions> = runtime.clone();

    let launch_key: Option<ModelKey> = match scenario.as_str() {
        "scripted" => None,
        "chatgpt" => Some(ModelKey::new(
            CHATGPT_CONNECTION_ID,
            Some(PROBE_ACCOUNT.to_string()),
            PROBE_MODEL,
        )),
        "opencode-go" => Some(ModelKey::new(
            OPENCODE_GO_CONNECTION_ID,
            None,
            SUPPORTED_MODEL_IDS[0],
        )),
        _ => unreachable!(),
    };
    let (model, resolver, model_alias, limits, provider_label) = match launch_key.clone() {
        Some(key) => {
            runtime.set_launch_override(true);
            let prepared = runtime
                .prepare_route(&key)
                .await
                .expect("prepare offline probe route");
            if is_go {
                ready.mark();
            }
            let label = match &key.account {
                Some(account) => format!(
                    "provider {} account {} model {}",
                    key.connection, account, key.model
                ),
                None => format!("provider {} model {}", key.connection, key.model),
            };
            (
                prepared.model,
                prepared.resolver,
                Some(key.model.clone()),
                prepared.limits,
                label,
            )
        }
        None => {
            let model: Arc<dyn Model> = Arc::new(ScriptedModel);
            let resolver: Arc<dyn ModelResolver> = Arc::new(ScriptedResolver);
            ready.mark();
            (
                model,
                resolver,
                None,
                SCRIPTED_LIMITS,
                "offline scripted model - no provider is configured; connect one with \
                 /login or /models (replies are labeled (scripted) echoes)"
                    .to_string(),
            )
        }
    };

    let mut headless = PersistentHeadless::new_with_tools(
        PersistentConfig {
            init: None,
            home: None,
            store_root,
            directory: work_dir,
            model,
            resolver,
            model_alias,
            limits,
            observe: Arc::new(|_, _| {}),
        },
        ToolOptions::default(),
    )
    .with_provider_actions(actions);
    if let Some(key) = launch_key {
        headless = headless.with_launch_model(key);
    }
    let headless = Arc::new(headless);
    runtime.start_background_refresh();

    let opened = headless.resume("s1").await;
    if let Err(fault) = opened {
        runtime.shutdown();
        headless.shutdown().await;
        runtime.close().await;
        panic!("resume probe session failed: {fault:?}");
    }

    let mut startup_lines: Vec<String> = vec![format!("mote: {provider_label}")];
    if let Some(id) = headless.session_id() {
        startup_lines.push(format!("mote: session {id}"));
    }
    let command_diagnostics = headless.command_diagnostics();
    for diagnostic in &command_diagnostics {
        startup_lines.push(format!("mote: command diagnostic: {diagnostic}"));
    }
    for diagnostic in headless.diagnostics() {
        if command_diagnostics.contains(&diagnostic.message) {
            continue;
        }
        match &diagnostic.owner {
            Some(owner) => {
                startup_lines.push(format!("mote: diagnostic: {owner}: {}", diagnostic.message))
            }
            None => startup_lines.push(format!("mote: diagnostic: {}", diagnostic.message)),
        }
    }

    let outcome =
        run_real_with_startup_lines(Arc::clone(&headless), LoopConfig::default(), startup_lines)
            .await;
    runtime.shutdown();
    headless.shutdown().await;
    runtime.close().await;

    if let Err(fault) = outcome {
        panic!("real terminal probe failed: {fault:?}");
    }
    assert_eq!(
        transport.calls(),
        0,
        "offline startup probe must not send provider requests"
    );
    assert_eq!(
        decoder.calls(),
        0,
        "offline startup probe must not encode/decode provider requests"
    );
    if let Some(discovery) = probe_discovery {
        assert!(
            discovery.calls.load(Ordering::SeqCst) > 0,
            "ChatGPT fixture discovery was never invoked"
        );
    }
    if stalled {
        assert!(
            !ready.path.exists(),
            "stalled discovery must not write the readiness marker"
        );
    } else {
        assert!(
            ready.path.is_file() && ready.written.load(Ordering::SeqCst),
            "readiness marker was not written by the probe"
        );
    }
}
