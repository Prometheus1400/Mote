//! Production launcher construction (Phase 4E integration).
//!
//! The binary's explicit `--connection api-key|chatgpt|anthropic --model ID`
//! routes are built here from *injected* seams: transport, decoder and
//! credential construction are supplied by the caller. The production
//! caller (in `main.rs`) passes the real reqwest transport, the OpenAI
//! Responses decoder and the siwc-backed sources; tests pass fakes and
//! never touch the network, a credential store, or the environment.
//! Construction performs model discovery only on the ChatGPT route
//! (through the injected discovery seam) and never resolves a
//! credential; credentials are fetched per attempt by the client,
//! scoped to the one pinned connection/account. There is no fallback:
//! an unavailable model, account or credential is an error, never a
//! silent switch to the other connection (ADR 0067 billing rule).

use std::sync::Arc;

use mote::contracts::{CancelToken, Limits, Model, ModelResolver};
use mote::providers::auth::{
    AccountRecord, AccountSource, AccountState, ApiKeyCredentialSource, AuthFailure, ModelDiscovery,
};
use mote::providers::catalog::{API_KEY_CONNECTION_ID, CHATGPT_CONNECTION_ID, ConfiguredCatalog};
use mote::providers::shared_crate::{ANTHROPIC_PROVIDER, AnthropicGenaiModel};
use mote::providers::{
    ANTHROPIC_CONNECTION_ID, AliasResolver, ConnectionKind, CredentialSource, ProviderClient,
    ProviderDecoder, Transport,
};

/// Limits stamped on production catalog entries. The loop's budget
/// runs off the resolved model's limits, so both modes (scripted and
/// production) configure the same [`PersistentConfig`] shape with the
/// selected model's limits.
pub const PRODUCTION_LIMITS: Limits = Limits {
    window: 100_000,
    reserve: 1_000,
    framing: 100,
};

/// A built production route: the provider client as the turn model,
/// the catalog as the [`ModelResolver`] the core/Luau contract
/// resolves through (so direct requests take the same provider model),
/// and the selected alias/limits for the session configuration.
pub struct BuiltLauncher {
    /// Retained for inspection/diagnostics; routing uses the same
    /// catalog through `resolver` and the client.
    #[allow(dead_code)]
    pub catalog: Arc<ConfiguredCatalog>,
    pub model: Arc<dyn Model>,
    pub resolver: Arc<dyn ModelResolver>,
    pub alias: String,
    pub limits: Limits,
}

/// Injected client seams. Production passes the reqwest transport and
/// the OpenAI decoder; tests pass in-memory fakes.
pub struct ClientDeps {
    pub transport: Arc<dyn Transport>,
    pub decoder: Arc<dyn ProviderDecoder>,
}

fn finish(
    catalog: ConfiguredCatalog,
    credentials: Arc<dyn CredentialSource>,
    deps: ClientDeps,
) -> BuiltLauncher {
    let limits = catalog
        .default_alias()
        .and_then(|alias| catalog.entries().iter().find(|e| e.alias == alias))
        .map(|entry| entry.limits.clone())
        .unwrap_or(PRODUCTION_LIMITS);
    let alias = catalog.default_alias().unwrap_or_default().to_string();
    let catalog = Arc::new(catalog);
    let client = ProviderClient::new(
        catalog.clone() as Arc<dyn AliasResolver>,
        credentials,
        deps.transport,
        deps.decoder,
    );
    let model: Arc<dyn Model> = Arc::new(client);
    let resolver: Arc<dyn ModelResolver> = catalog.clone() as Arc<dyn ModelResolver>;
    BuiltLauncher {
        catalog,
        model,
        resolver,
        alias,
        limits,
    }
}

/// Safe user-facing rendering of an auth failure: the classified code
/// and message only — never credential material, account ids beyond
/// what the caller chose, or transport internals.
pub(crate) fn auth_message(failure: &AuthFailure) -> String {
    format!("{} ({})", failure.message, failure.code)
}

/// Build the API-key route for exactly `model_id` on the canonical
/// `api-key` connection. `key` must come from the caller, which reads
/// `OPENAI_API_KEY` only when this route was explicitly chosen; this
/// builder never reads the environment itself.
pub fn build_api_key_launcher(
    model_id: &str,
    key: String,
    deps: ClientDeps,
) -> Result<BuiltLauncher, String> {
    if key.trim().is_empty() {
        return Err("OPENAI_API_KEY is empty; export it or choose another connection".to_string());
    }
    let catalog = ConfiguredCatalog::explicit(
        API_KEY_CONNECTION_ID,
        ConnectionKind::ApiKey,
        model_id,
        PRODUCTION_LIMITS,
    )
    .map_err(|error| format!("invalid model configuration: {error:?}"))?;
    let credentials: Arc<dyn CredentialSource> = Arc::new(ApiKeyCredentialSource::explicit_key(
        API_KEY_CONNECTION_ID,
        key,
    ));
    Ok(finish(catalog, credentials, deps))
}

/// Build the Anthropic route for exactly `model_id` on the canonical
/// `anthropic` connection. `key` must come from the caller, which
/// reads `ANTHROPIC_API_KEY` only when this route was explicitly
/// chosen; this builder never reads the environment itself. The
/// catalog is built by hand (not [`ConfiguredCatalog::explicit`],
/// which stamps the OpenAI provider) so the single entry carries
/// the `anthropic` provider the genai adapter requires; alias
/// semantics match `explicit`: the model id is its own alias and
/// the default, with no fallback to any other model/connection.
/// The model is the genai-backed adapter (direct requests reach it
/// through the same injected-direct-model path as the OpenAI
/// routes: catalog alias resolution, then `Model::attempt`).
pub fn build_anthropic_launcher(
    model_id: &str,
    key: String,
    http: reqwest::Client,
) -> Result<BuiltLauncher, String> {
    if key.trim().is_empty() {
        return Err(
            "ANTHROPIC_API_KEY is empty; export it or choose another connection".to_string(),
        );
    }
    let mut catalog = ConfiguredCatalog::new();
    catalog
        .add_connection(
            ANTHROPIC_CONNECTION_ID,
            ConnectionKind::ApiKey,
            ANTHROPIC_PROVIDER,
        )
        .map_err(|error| format!("invalid model configuration: {error:?}"))?;
    catalog
        .add_model(
            ANTHROPIC_CONNECTION_ID,
            model_id.to_string(),
            model_id.to_string(),
            PRODUCTION_LIMITS,
        )
        .map_err(|error| format!("invalid model configuration: {error:?}"))?;
    catalog
        .set_default_alias(model_id)
        .map_err(|error| format!("invalid model configuration: {error:?}"))?;
    let resolved = catalog.entries()[0].clone();
    let credentials: Arc<dyn CredentialSource> = Arc::new(ApiKeyCredentialSource::explicit_key(
        ANTHROPIC_CONNECTION_ID,
        key,
    ));
    let adapter = AnthropicGenaiModel::with_http_client(resolved, credentials, http)
        .map_err(|error| format!("invalid model configuration: {error:?}"))?;
    let alias = catalog.default_alias().unwrap_or_default().to_string();
    let limits = catalog.entries()[0].limits.clone();
    let catalog = Arc::new(catalog);
    let resolver: Arc<dyn ModelResolver> = catalog.clone() as Arc<dyn ModelResolver>;
    Ok(BuiltLauncher {
        catalog,
        model: Arc::new(adapter),
        resolver,
        alias,
        limits,
    })
}

/// Choose the ChatGPT account for this run: the explicit `--account`
/// selection when given (it must be a stored, signed-in account),
/// otherwise the single signed-in account. Zero or several signed-in
/// accounts is an error — an account is never picked silently across
/// accounts, and the choice is pinned before discovery/use.
pub async fn choose_chatgpt_account(
    accounts: &dyn AccountSource,
    explicit: Option<&str>,
    cancel: CancelToken,
) -> Result<AccountRecord, String> {
    let all = accounts
        .accounts(cancel)
        .await
        .map_err(|failure| auth_message(&failure))?;
    if let Some(id) = explicit {
        return all
            .into_iter()
            .find(|record| record.account_id == id)
            .filter(|record| record.state == AccountState::SignedIn)
            .ok_or_else(|| {
                "no signed-in ChatGPT account with that id is stored; \
                 sign in with --login chatgpt or choose another account"
                    .to_string()
            });
    }
    let signed_in: Vec<AccountRecord> = all
        .into_iter()
        .filter(|record| record.state == AccountState::SignedIn)
        .collect();
    match signed_in.len() {
        1 => Ok(signed_in.into_iter().next().unwrap()),
        0 => Err("no ChatGPT account is signed in; run with --login chatgpt first".to_string()),
        _ => {
            Err("several ChatGPT accounts are signed in; select one with --account ID".to_string())
        }
    }
}

/// Build the ChatGPT route for exactly `model_id`: pin the account,
/// discover that account's models through the injected seam, require
/// the chosen model to be among them, and build the catalog from the
/// discovered ids with the chosen model as default. Credentials come
/// from the caller's factory, pinned to the chosen account — the
/// factory runs here (production: siwc-backed source; tests: fakes)
/// but no credential is fetched during construction.
pub async fn build_chatgpt_launcher(
    model_id: &str,
    account: Option<&str>,
    accounts: &dyn AccountSource,
    discovery: &dyn ModelDiscovery,
    make_credentials: impl FnOnce(String) -> Arc<dyn CredentialSource>,
    deps: ClientDeps,
    cancel: CancelToken,
) -> Result<BuiltLauncher, String> {
    let pinned = choose_chatgpt_account(accounts, account, cancel.clone()).await?;
    if !pinned.plan_use {
        return Err(
            "this ChatGPT account does not include plan use; sign in with an account \
             that includes a plan or choose another account"
                .to_string(),
        );
    }
    let discovered = discovery
        .models(&pinned.account_id, cancel)
        .await
        .map_err(|failure| auth_message(&failure))?;
    if !discovered.iter().any(|id| id == model_id) {
        return Err(format!(
            "model {model_id} is not available for this ChatGPT account"
        ));
    }
    let catalog = ConfiguredCatalog::from_discovered(
        CHATGPT_CONNECTION_ID,
        ConnectionKind::ChatGptSubscription,
        &discovered,
        PRODUCTION_LIMITS,
        Some(model_id),
    )
    .map_err(|error| format!("invalid model configuration: {error:?}"))?;
    let credentials = make_credentials(pinned.account_id.clone());
    Ok(finish(catalog, credentials, deps))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mote::contracts::{
        CancelToken as Token, DirectModel, Fault, ModelAddress, ModelError, Pending, Preview,
        Reply, Request,
    };
    use mote::providers::auth::{
        ChatGptCredentialSource, FakeAccountSource, FakeModelDiscovery, FakeTokenRefresher,
    };
    use mote::providers::openai::OpenAiDecoder;
    use mote::providers::transport::FixtureTransport;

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
        assert_eq!(launcher.limits, PRODUCTION_LIMITS);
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
        let error = build_api_key_launcher("gpt-test", "  ".to_string(), deps)
            .err()
            .unwrap();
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
        assert_eq!(launcher.limits, PRODUCTION_LIMITS);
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
        assert_eq!(entry.limits, PRODUCTION_LIMITS);
    }

    #[test]
    fn anthropic_launcher_rejects_empty_key_without_echoing() {
        let error =
            build_anthropic_launcher("claude-test", "  ".to_string(), reqwest::Client::new())
                .err()
                .unwrap();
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
        let direct = mote::runtime::InjectedDirectModel::new(
            Arc::new(NeverAttemptedModel),
            launcher.resolver.clone(),
            Arc::new(|_| {}),
        );
        let outcome = direct
            .request(
                mote::contracts::DirectRequest {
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
        let _ = Token::new();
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
        let error = build_chatgpt_launcher(
            "gpt-a",
            None,
            &*accounts,
            &discovery,
            chatgpt_factory(accounts.clone(), refresher.clone()),
            deps,
            CancelToken::new(),
        )
        .await
        .err()
        .unwrap();
        assert!(error.contains("--account"), "{error}");

        // Explicit account pins discovery to that account; an
        // unavailable model is an error, never a fallback.
        let (deps, _) = make_deps();
        let error = build_chatgpt_launcher(
            "gpt-missing",
            Some("acct-2"),
            &*accounts,
            &discovery,
            chatgpt_factory(accounts.clone(), refresher.clone()),
            deps,
            CancelToken::new(),
        )
        .await
        .err()
        .unwrap();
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
        let error = build_chatgpt_launcher(
            "gpt-a",
            Some("acct-nope"),
            &*accounts,
            &discovery,
            chatgpt_factory(accounts.clone(), refresher),
            deps,
            CancelToken::new(),
        )
        .await
        .err()
        .unwrap();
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
        let error = build_chatgpt_launcher(
            "gpt-a",
            None,
            &*accounts,
            &discovery,
            chatgpt_factory(accounts.clone(), refresher.clone()),
            deps,
            CancelToken::new(),
        )
        .await
        .err()
        .unwrap();
        assert!(error.contains("plan use"), "{error}");
        // Rejected before any discovery or credential use.
        assert_eq!(discovery.calls(), 0);
        assert_eq!(refresher.calls(), 0);
    }
}
