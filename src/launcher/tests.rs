//! Launcher tests. Only the `mote` binary includes this file: two
//! integration tests include `launcher.rs` by path, and tests kept inside
//! it would run again in each of them.

use std::sync::Arc;

use mote::contracts::{
    CancelToken, DirectModel, Fault, Model, ModelAddress, ModelError, Pending, Preview, Reply,
    Request,
};
use mote::providers::auth::{
    AccountRecord, AccountSource, AccountState, AuthFailure, ChatGptCredentialSource,
    FakeAccountSource, FakeModelDiscovery, FakeTokenRefresher, ModelDiscovery,
};
use mote::providers::catalog::{API_KEY_CONNECTION_ID, CHATGPT_CONNECTION_ID};
use mote::providers::endpoints::Endpoints;
use mote::providers::model_sizes::UNLISTED_LIMITS;
use mote::providers::openai::OpenAiDecoder;
use mote::providers::shared_crate::ANTHROPIC_PROVIDER;
use mote::providers::transport::FixtureTransport;
use mote::providers::{ANTHROPIC_CONNECTION_ID, ConnectionKind, CredentialSource};
use tokio::sync::watch;

use super::launcher::*;

fn make_deps() -> (ClientDeps, Arc<FixtureTransport>) {
    let transport = Arc::new(FixtureTransport::new());
    (
        ClientDeps {
            transport: transport.clone(),
            decoder: Arc::new(OpenAiDecoder::new()),
        },
        transport,
    )
}

fn chatgpt_factory(
    accounts: Arc<dyn AccountSource>,
    refresher: Arc<FakeTokenRefresher>,
) -> impl FnOnce(String) -> Arc<dyn CredentialSource> {
    move |account_id| {
        let source = ChatGptCredentialSource::new(CHATGPT_CONNECTION_ID, accounts, refresher)
            .with_account(account_id);
        Arc::new(source) as Arc<dyn CredentialSource>
    }
}

#[test]
fn api_key_launcher_resolves_explicit_model_on_api_key_connection() {
    let (deps, transport) = make_deps();
    let launcher =
        build_api_key_launcher("gpt-test", "test-key-not-real".to_string(), deps).unwrap();
    assert_eq!(launcher.alias, "gpt-test");
    assert_eq!(launcher.limits, UNLISTED_LIMITS);
    assert_eq!(
        launcher.resolver.resolve(None).unwrap(),
        ModelAddress {
            model: "gpt-test".to_string(),
            connection: API_KEY_CONNECTION_ID.to_string(),
        }
    );
    // Construction sent nothing and fetched no credential.
    assert!(transport.seen().is_empty());
    transport.check().unwrap();
}

#[test]
fn api_key_launcher_rejects_empty_key_without_echoing() {
    let (deps, _) = make_deps();
    let error = format!(
        "{:#}",
        build_api_key_launcher("gpt-test", "  ".to_string(), deps)
            .err()
            .unwrap()
    );
    assert!(error.contains("OPENAI_API_KEY is empty"), "{error}");
}

fn make_anthropic_launcher() -> BuiltLauncher {
    build_anthropic_launcher(
        "claude-test",
        "test-key-not-real".to_string(),
        reqwest::Client::new(),
    )
    .unwrap()
}

#[test]
fn anthropic_launcher_resolves_explicit_model_on_anthropic_connection() {
    let launcher = make_anthropic_launcher();
    assert_eq!(launcher.alias, "claude-test");
    assert_eq!(launcher.limits, UNLISTED_LIMITS);
    let address = ModelAddress {
        model: "claude-test".to_string(),
        connection: ANTHROPIC_CONNECTION_ID.to_string(),
    };
    assert_eq!(launcher.resolver.resolve(None).unwrap(), address);
    assert_eq!(
        launcher.resolver.resolve(Some("claude-test")).unwrap(),
        address
    );
    // Exact alias resolution: no substitution, no fallback.
    assert!(launcher.resolver.resolve(Some("gpt-other")).is_err());
    assert!(launcher.resolver.resolve(Some("default")).is_ok());
    let entry = &launcher.catalog.entries()[0];
    assert_eq!(entry.provider, ANTHROPIC_PROVIDER);
    assert_eq!(entry.kind, ConnectionKind::ApiKey);
    assert_eq!(entry.connection_id, ANTHROPIC_CONNECTION_ID);
    assert_eq!(entry.limits, UNLISTED_LIMITS);
}

#[test]
fn anthropic_launcher_rejects_empty_key_without_echoing() {
    let error = format!(
        "{:#}",
        build_anthropic_launcher("claude-test", "  ".to_string(), reqwest::Client::new())
            .err()
            .unwrap()
    );
    assert!(error.contains("ANTHROPIC_API_KEY is empty"), "{error}");
}

#[tokio::test]
async fn anthropic_direct_model_rejects_unknown_alias_and_cancellation() {
    let launcher = make_anthropic_launcher();
    // The production direct path shape (injected direct model
    // over a Model + the launcher's catalog resolver, as
    // headless builds it), but over a strict scripted model
    // that panics if attempted: unknown aliases fail at
    // resolution and cancelled calls fail before resolution,
    // so neither a model attempt nor any send can happen.
    struct NeverAttemptedModel;
    impl Model for NeverAttemptedModel {
        fn attempt(
            &self,
            _req: Arc<Request>,
            _cancel: CancelToken,
            _emit: Arc<dyn Fn(Preview) + Send + Sync>,
        ) -> Pending<'_, Result<Reply, ModelError>> {
            panic!("strict scripted model must not be attempted")
        }
    }
    let direct = mote::extensions::runtime::InjectedDirectModel::new(
        Arc::new(NeverAttemptedModel),
        launcher.resolver.clone(),
        Arc::new(|_| {}),
    );
    let outcome = direct
        .request(
            mote::contracts::DirectRequest {
                web_search: false,
                effort: None,
                model: Some("bogus".to_string()),
                input: vec![],
                tools: vec![],
            },
            CancelToken::new(),
        )
        .await;
    assert!(outcome.is_err());
    let cancelled = CancelToken::new();
    cancelled.cancel();
    let outcome = direct
        .request(
            mote::contracts::DirectRequest {
                web_search: false,
                effort: None,
                model: None,
                input: vec![],
                tools: vec![],
            },
            cancelled,
        )
        .await;
    assert!(matches!(outcome, Err(Fault::Cancelled)));
}

#[tokio::test]
async fn chatgpt_launcher_discovers_pins_account_and_defaults_to_chosen_model() {
    let (deps, transport) = make_deps();
    let accounts: Arc<dyn AccountSource> =
        Arc::new(FakeAccountSource::new(vec![AccountRecord::signed_in(
            "acct-1",
        )]));
    let discovery = FakeModelDiscovery::new()
        .with_models("acct-1", vec!["gpt-a".to_string(), "gpt-b".to_string()]);
    let refresher = Arc::new(FakeTokenRefresher::new());
    let launcher = build_chatgpt_launcher(
        "gpt-b",
        None,
        &*accounts,
        &discovery,
        chatgpt_factory(accounts.clone(), refresher.clone()),
        deps,
        &Endpoints::default(),
        CancelToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(launcher.alias, "gpt-b");
    assert_eq!(launcher.catalog.entries().len(), 2);
    assert_eq!(
        launcher.resolver.resolve(None).unwrap(),
        ModelAddress {
            model: "gpt-b".to_string(),
            connection: CHATGPT_CONNECTION_ID.to_string(),
        }
    );
    // Discovery ran for the pinned account; no credential was
    // fetched and nothing was sent during construction.
    assert_eq!(discovery.calls(), 1);
    assert_eq!(refresher.calls(), 0);
    assert!(transport.seen().is_empty());
    transport.check().unwrap();
}

#[tokio::test]
async fn chatgpt_launcher_requires_available_model_and_unambiguous_account() {
    let (deps, _) = make_deps();
    let accounts: Arc<dyn AccountSource> = Arc::new(FakeAccountSource::new(vec![
        AccountRecord::signed_in("acct-1"),
        AccountRecord::signed_in("acct-2"),
    ]));
    let refresher = Arc::new(FakeTokenRefresher::new());
    let discovery = FakeModelDiscovery::new()
        .with_models("acct-1", vec!["gpt-a".to_string()])
        .with_models("acct-2", vec!["gpt-a".to_string()]);
    // Several signed-in accounts, none chosen: no silent pick.
    let error = format!(
        "{:#}",
        build_chatgpt_launcher(
            "gpt-a",
            None,
            &*accounts,
            &discovery,
            chatgpt_factory(accounts.clone(), refresher.clone()),
            deps,
            &Endpoints::default(),
            CancelToken::new(),
        )
        .await
        .err()
        .unwrap()
    );
    assert!(error.contains("--account"), "{error}");

    // Explicit account pins discovery to that account; an
    // unavailable model is an error, never a fallback.
    let (deps, _) = make_deps();
    let error = format!(
        "{:#}",
        build_chatgpt_launcher(
            "gpt-missing",
            Some("acct-2"),
            &*accounts,
            &discovery,
            chatgpt_factory(accounts.clone(), refresher.clone()),
            deps,
            &Endpoints::default(),
            CancelToken::new(),
        )
        .await
        .err()
        .unwrap()
    );
    assert!(error.contains("not available"), "{error}");
    assert_eq!(refresher.calls(), 0);
}

#[tokio::test]
async fn chatgpt_launcher_rejects_unknown_explicit_account() {
    let (deps, _) = make_deps();
    let accounts: Arc<dyn AccountSource> =
        Arc::new(FakeAccountSource::new(vec![AccountRecord::signed_in(
            "acct-1",
        )]));
    let refresher = Arc::new(FakeTokenRefresher::new());
    let discovery = FakeModelDiscovery::new();
    let error = format!(
        "{:#}",
        build_chatgpt_launcher(
            "gpt-a",
            Some("acct-nope"),
            &*accounts,
            &discovery,
            chatgpt_factory(accounts.clone(), refresher),
            deps,
            &Endpoints::default(),
            CancelToken::new(),
        )
        .await
        .err()
        .unwrap()
    );
    assert!(error.contains("no signed-in ChatGPT account"), "{error}");
    assert!(!error.contains("acct-1"), "{error}");
}

#[tokio::test]
async fn chatgpt_launcher_rejects_account_without_plan_use_before_discovery() {
    let (deps, _) = make_deps();
    let accounts: Arc<dyn AccountSource> =
        Arc::new(FakeAccountSource::new(vec![AccountRecord::new(
            "acct-1",
            AccountState::SignedIn,
            false,
        )]));
    let refresher = Arc::new(FakeTokenRefresher::new());
    let discovery = FakeModelDiscovery::new().with_models("acct-1", vec!["gpt-a".to_string()]);
    let error = format!(
        "{:#}",
        build_chatgpt_launcher(
            "gpt-a",
            None,
            &*accounts,
            &discovery,
            chatgpt_factory(accounts.clone(), refresher.clone()),
            deps,
            &Endpoints::default(),
            CancelToken::new(),
        )
        .await
        .err()
        .unwrap()
    );
    assert!(error.contains("plan use"), "{error}");
    // Rejected before any discovery or credential use.
    assert_eq!(discovery.calls(), 0);
    assert_eq!(refresher.calls(), 0);
}

struct HeldDiscovery {
    models: Vec<String>,
    started: watch::Sender<bool>,
    release: tokio::sync::Notify,
    calls: std::sync::atomic::AtomicUsize,
}

impl HeldDiscovery {
    fn new(models: &[&str]) -> Arc<HeldDiscovery> {
        let (started, _) = watch::channel(false);
        Arc::new(HeldDiscovery {
            models: models.iter().map(|id| id.to_string()).collect(),
            started,
            release: tokio::sync::Notify::new(),
            calls: std::sync::atomic::AtomicUsize::new(0),
        })
    }
}

impl ModelDiscovery for HeldDiscovery {
    fn models<'a>(
        &'a self,
        _account_id: &'a str,
        _cancel: CancelToken,
    ) -> Pending<'a, Result<Vec<String>, AuthFailure>> {
        Box::pin(async move {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.started.send_replace(true);
            self.release.notified().await;
            Ok(self.models.clone())
        })
    }
}

#[tokio::test]
async fn pending_resolver_starts_local_then_delegates_second_discovered_alias() {
    use std::time::Duration;

    let (deps, transport) = make_deps();
    let accounts: Arc<dyn AccountSource> =
        Arc::new(FakeAccountSource::new(vec![AccountRecord::signed_in(
            "acct-1",
        )]));
    let discovery = HeldDiscovery::new(&["gpt-a", "gpt-b"]);
    let refresher = Arc::new(FakeTokenRefresher::new().with_token("acct-1", "token"));
    let BackgroundLauncher { route, task } = build_pending_chatgpt_launcher(
        "gpt-a",
        Some("acct-1"),
        accounts.clone(),
        discovery.clone(),
        chatgpt_factory(accounts.clone(), refresher.clone()),
        deps,
        Arc::default(),
    )
    .unwrap();

    assert_eq!(route.alias, "gpt-a");
    assert_eq!(route.limits, UNLISTED_LIMITS);
    assert_eq!(
        route.resolver.resolve(None).unwrap(),
        ModelAddress {
            model: "gpt-a".to_string(),
            connection: CHATGPT_CONNECTION_ID.to_string(),
        }
    );
    // Local route knows only the exact selected model while held.
    assert!(route.resolver.resolve(Some("gpt-b")).is_err());
    assert!(transport.seen().is_empty());

    tokio::time::timeout(Duration::from_secs(10), async {
        while !*discovery.started.borrow() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("discovery started");
    assert_eq!(discovery.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(route.resolver.resolve(Some("gpt-b")).is_err());
    discovery.release.notify_one();

    // Same account's second discovered model is usable after
    // validation, while the chosen model stays the default.
    tokio::time::timeout(Duration::from_secs(10), async {
        while route.resolver.resolve(Some("gpt-b")).is_err() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("discovered aliases become visible after readiness");
    assert_eq!(
        route.resolver.resolve(Some("gpt-b")).unwrap(),
        ModelAddress {
            model: "gpt-b".to_string(),
            connection: CHATGPT_CONNECTION_ID.to_string(),
        }
    );
    assert_eq!(
        route.resolver.resolve(None).unwrap(),
        ModelAddress {
            model: "gpt-a".to_string(),
            connection: CHATGPT_CONNECTION_ID.to_string(),
        }
    );
    assert!(route.resolver.resolve(Some("not-discovered")).is_err());
    assert_eq!(discovery.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(refresher.calls(), 0);
    assert!(transport.seen().is_empty());
    task.shutdown().await;
}
