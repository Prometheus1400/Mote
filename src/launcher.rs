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

use anyhow::Context as _;
use std::sync::Arc;
use std::time::Instant;

use tracing::Instrument;
use tracing::field::Empty;

use mote::contracts::{
    CancelToken, Limits, Model, ModelAddress, ModelError, ModelResolver, Pending, Preview, Reply,
    Request, ResultOf, Stop,
};
#[cfg(test)]
use mote::providers::auth::ApiKeyCredentialSource;
use mote::providers::auth::{
    AccountRecord, AccountSource, AccountState, AuthFailure, ModelDiscovery,
};
use mote::providers::catalog::{
    API_KEY_CONNECTION_ID, CHATGPT_CONNECTION_ID, ConfiguredCatalog, OPENAI_PROVIDER,
};
use mote::providers::endpoints::Endpoints;
use mote::providers::model_sizes::UNLISTED_LIMITS;
use mote::providers::opencode_go::{
    CONNECTION_ID as OPENCODE_GO_CONNECTION_ID, PROVIDER as OPENCODE_GO_PROVIDER,
};
use mote::providers::shared_crate::ANTHROPIC_PROVIDER;
#[cfg(test)]
use mote::providers::shared_crate::AnthropicGenaiModel;
use mote::providers::{
    ANTHROPIC_CONNECTION_ID, AliasResolver, ConnectionKind, CredentialSource, ProviderClient,
    ProviderDecoder, Transport,
};
use tokio::sync::watch;

#[path = "launcher/runtime.rs"]
pub mod runtime;

/// A built production route: the provider client as the turn model,
/// the catalog as the [`ModelResolver`] the core/Lua contract
/// resolves through (so direct requests take the same provider model),
/// and the selected alias/limits for the session configuration.
pub struct BuiltLauncher {
    /// Retained for inspection/diagnostics; routing uses the same
    /// catalog through `resolver` and the client.
    #[cfg_attr(not(test), expect(dead_code, reason = "only tests read it"))]
    pub catalog: Arc<ConfiguredCatalog>,
    pub model: Arc<dyn Model>,
    pub resolver: Arc<dyn ModelResolver>,
    #[cfg_attr(not(test), expect(dead_code, reason = "only tests read it"))]
    pub alias: String,
    pub limits: Limits,
}

/// Injected client seams. Production passes the reqwest transport and
/// the OpenAI decoder; tests pass in-memory fakes.
pub struct ClientDeps {
    pub transport: Arc<dyn Transport>,
    pub decoder: Arc<dyn ProviderDecoder>,
}

/// Metadata-only route lifecycle trace used by the launcher and runtime
/// guards. It carries route identity, outcome category and elapsed time;
/// never credentials, endpoints, prompts, replies or error messages.
pub(super) struct RouteTrace {
    pub(super) span: tracing::Span,
    started: Instant,
    kind: &'static str,
    provider: String,
    connection: String,
    model: String,
    outcome: &'static str,
    category: &'static str,
    stop: &'static str,
    http_status: Option<u16>,
}

impl RouteTrace {
    pub(super) fn begin(
        kind: &'static str,
        provider: &str,
        connection: &str,
        model: &str,
    ) -> RouteTrace {
        let span = tracing::debug_span!(
            target: "mote::launcher",
            "route",
            kind = kind,
            provider = %provider,
            connection = %connection,
            model = %model,
            outcome = Empty,
            category = Empty,
            stop = Empty,
            http_status = Empty,
            elapsed_ms = Empty
        );
        RouteTrace {
            span,
            started: Instant::now(),
            kind,
            provider: provider.to_string(),
            connection: connection.to_string(),
            model: model.to_string(),
            outcome: "incomplete",
            category: "",
            stop: "",
            http_status: None,
        }
    }

    pub(super) fn succeed(&mut self) {
        self.outcome = "ok";
        self.category = "";
        self.stop = "";
        self.http_status = None;
    }

    pub(super) fn fail(&mut self, error: &ModelError) {
        self.outcome = if error.is_cancelled() {
            "cancelled"
        } else {
            "error"
        };
        self.category = "model";
        self.stop = error.stop.category();
        self.http_status = error.http_status;
    }

    pub(super) fn fail_fault(&mut self, fault: &mote::contracts::Fault) {
        self.outcome = if matches!(fault, mote::contracts::Fault::Cancelled) {
            "cancelled"
        } else {
            "error"
        };
        self.category = fault.category();
        match fault {
            mote::contracts::Fault::Model(error) => {
                self.stop = error.stop.category();
                self.http_status = error.http_status;
            }
            _ => {
                self.stop = "";
                self.http_status = None;
            }
        }
    }
}

impl Drop for RouteTrace {
    fn drop(&mut self) {
        let elapsed_ms = self.started.elapsed().as_millis() as u64;
        self.span.record("outcome", self.outcome);
        self.span.record("category", self.category);
        self.span.record("stop", self.stop);
        self.span.record("http_status", self.http_status);
        self.span.record("elapsed_ms", elapsed_ms);
        tracing::event!(
            name: "route.finished",
            target: "mote::launcher",
            parent: &self.span,
            tracing::Level::DEBUG,
            kind = self.kind,
            provider = %self.provider,
            connection = %self.connection,
            model = %self.model,
            outcome = self.outcome,
            category = self.category,
            stop = self.stop,
            http_status = self.http_status,
            elapsed_ms = elapsed_ms
        );
    }
}

fn provider_for_connection(connection: &str) -> &str {
    match connection {
        CHATGPT_CONNECTION_ID | API_KEY_CONNECTION_ID => OPENAI_PROVIDER,
        ANTHROPIC_CONNECTION_ID => ANTHROPIC_PROVIDER,
        OPENCODE_GO_CONNECTION_ID => OPENCODE_GO_PROVIDER,
        other => other,
    }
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
        .unwrap_or(UNLISTED_LIMITS);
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

/// Build the API-key route for exactly `model_id` on the canonical
/// `api-key` connection. `key` must come from the caller, which reads
/// `OPENAI_API_KEY` only when this route was explicitly chosen; this
/// builder never reads the environment itself.
#[cfg(test)]
pub fn build_api_key_launcher(
    model_id: &str,
    key: String,
    deps: ClientDeps,
) -> anyhow::Result<BuiltLauncher> {
    if key.trim().is_empty() {
        anyhow::bail!("OPENAI_API_KEY is empty; export it or choose another connection");
    }
    let catalog = ConfiguredCatalog::explicit(
        API_KEY_CONNECTION_ID,
        ConnectionKind::ApiKey,
        model_id,
        Endpoints::default()
            .budget(API_KEY_CONNECTION_ID, model_id)
            .0,
    )
    .context("invalid model configuration")?;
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
#[cfg(test)]
pub fn build_anthropic_launcher(
    model_id: &str,
    key: String,
    http: reqwest::Client,
) -> anyhow::Result<BuiltLauncher> {
    if key.trim().is_empty() {
        anyhow::bail!("ANTHROPIC_API_KEY is empty; export it or choose another connection");
    }
    let mut catalog = ConfiguredCatalog::new();
    catalog
        .add_connection(
            ANTHROPIC_CONNECTION_ID,
            ConnectionKind::ApiKey,
            ANTHROPIC_PROVIDER,
        )
        .context("invalid model configuration")?;
    catalog
        .add_model(
            ANTHROPIC_CONNECTION_ID,
            model_id.to_string(),
            model_id.to_string(),
            Endpoints::default()
                .budget(ANTHROPIC_CONNECTION_ID, model_id)
                .0,
        )
        .context("invalid model configuration")?;
    catalog
        .set_default_alias(model_id)
        .context("invalid model configuration")?;
    let resolved = catalog.entries()[0].clone();
    let credentials: Arc<dyn CredentialSource> = Arc::new(ApiKeyCredentialSource::explicit_key(
        ANTHROPIC_CONNECTION_ID,
        key,
    ));
    let adapter = AnthropicGenaiModel::with_http_client(resolved, credentials, http)
        .context("invalid model configuration")?;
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

fn chatgpt_error(stop: Stop, code: &str, message: impl Into<String>) -> ModelError {
    ModelError::with_code(stop, code, message)
        .with_provider(OPENAI_PROVIDER)
        .with_connection(CHATGPT_CONNECTION_ID)
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "The launcher uses this directly in map_err to translate an owned account failure to a model error"
)]
fn auth_failure_error(failure: AuthFailure) -> ModelError {
    let stop = match failure.class {
        mote::providers::auth::FailureClass::Denied
        | mote::providers::auth::FailureClass::Unavailable => Stop::AuthDenied,
        mote::providers::auth::FailureClass::Transient => Stop::Transient,
        mote::providers::auth::FailureClass::Cancelled => Stop::Cancelled,
    };
    let message = failure.to_string();
    chatgpt_error(stop, &failure.code, message)
}

fn cancelled_launch() -> ModelError {
    chatgpt_error(
        Stop::Cancelled,
        "cancelled",
        "provider readiness was cancelled",
    )
}

async fn choose_chatgpt_account_typed(
    accounts: &dyn AccountSource,
    explicit: Option<&str>,
    cancel: CancelToken,
) -> Result<AccountRecord, ModelError> {
    let all = accounts
        .accounts(cancel)
        .await
        .map_err(auth_failure_error)?;
    if let Some(id) = explicit {
        return all
            .into_iter()
            .find(|record| record.account_id == id)
            .filter(|record| record.state == AccountState::SignedIn)
            .ok_or_else(|| {
                chatgpt_error(
                    Stop::AuthDenied,
                    "account_unavailable",
                    "no signed-in ChatGPT account with that id is stored; \
                     sign in with --login chatgpt or choose another account",
                )
            });
    }
    let signed_in: Vec<AccountRecord> = all
        .into_iter()
        .filter(|record| record.state == AccountState::SignedIn)
        .collect();
    match signed_in.len() {
        1 => Ok(signed_in.into_iter().next().unwrap()),
        0 => Err(chatgpt_error(
            Stop::AuthDenied,
            "no_signed_in_account",
            "no ChatGPT account is signed in; run with --login chatgpt first",
        )),
        _ => Err(chatgpt_error(
            Stop::AuthDenied,
            "account_selection_required",
            "several ChatGPT accounts are signed in; select one with --account ID",
        )),
    }
}

/// Build the ChatGPT route for exactly `model_id`: pin the account,
/// discover that account's models through the injected seam, require
/// the chosen model to be among them, and build the catalog from the
/// discovered ids with the chosen model as default. Credentials come
/// from the caller's factory, pinned to the chosen account — the
/// factory runs here (production: siwc-backed source; tests: fakes)
/// but no credential is fetched during construction.
#[expect(
    clippy::too_many_arguments,
    reason = "account lookup, discovery, credential creation, client, endpoints and cancellation are independent seams"
)]
async fn prepare_chatgpt_launcher(
    model_id: &str,
    account: Option<&str>,
    accounts: &dyn AccountSource,
    discovery: &dyn ModelDiscovery,
    make_credentials: impl FnOnce(String) -> Arc<dyn CredentialSource>,
    deps: ClientDeps,
    endpoints: &Endpoints,
    cancel: CancelToken,
) -> Result<BuiltLauncher, ModelError> {
    let pinned = choose_chatgpt_account_typed(accounts, account, cancel.clone()).await?;
    if !pinned.plan_use {
        return Err(chatgpt_error(
            Stop::AuthDenied,
            "plan_use_not_granted",
            "this ChatGPT account does not include plan use; sign in with an account \
             that includes a plan or choose another account",
        ));
    }
    let discovered = discovery
        .models(&pinned.account_id, cancel)
        .await
        .map_err(auth_failure_error)?;
    if !discovered.iter().any(|id| id == model_id) {
        return Err(chatgpt_error(
            Stop::Failed,
            "model_not_available",
            format!("model {model_id} is not available for this ChatGPT account"),
        ));
    }
    let catalog = ConfiguredCatalog::from_discovered(
        CHATGPT_CONNECTION_ID,
        ConnectionKind::ChatGptSubscription,
        &discovered,
        |model| endpoints.budget(CHATGPT_CONNECTION_ID, model).0,
        Some(model_id),
    )
    .map_err(|error| {
        chatgpt_error(
            Stop::Failed,
            "invalid_configuration",
            format!("invalid model configuration: {error:?}"),
        )
    })?;
    let credentials = make_credentials(pinned.account_id.clone());
    Ok(finish(catalog, credentials, deps))
}

#[cfg(test)]
#[expect(
    clippy::too_many_arguments,
    reason = "the fixture uses the same independent seams as the real launcher"
)]
pub async fn build_chatgpt_launcher(
    model_id: &str,
    account: Option<&str>,
    accounts: &dyn AccountSource,
    discovery: &dyn ModelDiscovery,
    make_credentials: impl FnOnce(String) -> Arc<dyn CredentialSource>,
    deps: ClientDeps,
    endpoints: &Endpoints,
    cancel: CancelToken,
) -> anyhow::Result<BuiltLauncher> {
    let launcher = prepare_chatgpt_launcher(
        model_id,
        account,
        accounts,
        discovery,
        make_credentials,
        deps,
        endpoints,
        cancel,
    )
    .await?;
    Ok(launcher)
}

#[derive(Clone)]
enum ReadinessState {
    Pending,
    Ready {
        model: Arc<dyn Model>,
        resolver: Arc<dyn ModelResolver>,
    },
    Failed(ModelError),
}

struct ReadinessModel {
    state: watch::Receiver<ReadinessState>,
}

impl Model for ReadinessModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let mut state = self.state.clone();
        let mut trace = RouteTrace::begin(
            "wait",
            provider_for_connection(&req.connection),
            &req.connection,
            &req.model,
        );
        Box::pin(async move {
            let span = trace.span.clone();
            let result = async {
                if cancel.is_cancelled() {
                    return Err(cancelled_launch());
                }
                let ready = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(cancelled_launch()),
                    state = wait_until_ready(&mut state) => state,
                };
                match ready {
                    ReadinessState::Ready { model, .. } => model.attempt(req, cancel, emit).await,
                    ReadinessState::Failed(error) => Err(error),
                    ReadinessState::Pending => Err(chatgpt_error(
                        Stop::Failed,
                        "launcher_task_ended",
                        "provider readiness ended before becoming ready",
                    )),
                }
            }
            .instrument(span)
            .await;
            match &result {
                Ok(_) => trace.succeed(),
                Err(error) => trace.fail(error),
            }
            result
        })
    }
}

async fn wait_until_ready(state: &mut watch::Receiver<ReadinessState>) -> ReadinessState {
    loop {
        let resolved = {
            let current = state.borrow_and_update();
            match &*current {
                ReadinessState::Pending => None,
                other => Some(other.clone()),
            }
        };
        if let Some(resolved) = resolved {
            return resolved;
        }
        if state.changed().await.is_err() {
            return ReadinessState::Failed(chatgpt_error(
                Stop::Failed,
                "launcher_task_ended",
                "provider readiness ended before becoming ready",
            ));
        }
    }
}

/// Resolver for the local exact route. Before readiness it only knows
/// the selected model on the ChatGPT connection; once validation and
/// discovery succeed, explicit aliases resolve through the discovered
/// catalog so direct requests can use the account's other models too.
/// The selected model remains the default alias throughout.
struct ReadinessResolver {
    state: watch::Receiver<ReadinessState>,
    local: Arc<ConfiguredCatalog>,
}

impl ModelResolver for ReadinessResolver {
    fn resolve(&self, alias: Option<&str>) -> ResultOf<ModelAddress> {
        if alias.is_none() {
            return ModelResolver::resolve(&*self.local, None);
        }
        let ready_resolver = match &*self.state.borrow() {
            ReadinessState::Ready { resolver, .. } => Some(Arc::clone(resolver)),
            ReadinessState::Pending | ReadinessState::Failed(_) => None,
        };
        match ready_resolver {
            Some(resolver) => resolver.resolve(alias),
            None => ModelResolver::resolve(&*self.local, alias),
        }
    }
}

/// Owns the one background validation/discovery task for an interactive
/// ChatGPT route. `shutdown` cancels the task and awaits its exit; dropping
/// the handle also cancels and aborts it, so no task outlives the route.
pub struct LauncherTask {
    cancel: CancelToken,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl LauncherTask {
    pub fn is_finished(&self) -> bool {
        self.handle
            .as_ref()
            .is_none_or(|handle| handle.is_finished())
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    pub async fn shutdown(mut self) {
        self.cancel.cancel();
        if let Some(handle) = self.handle.take() {
            let _ = handle.await;
        }
    }
}

impl Drop for LauncherTask {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

/// An immediately usable local ChatGPT route plus the handle to its
/// single background validation/discovery task. The local catalog
/// resolves only the selected exact `(chatgpt, model)` address (and the
/// selected alias) with that model's own limits; every `Model::attempt`
/// waits on the shared readiness before delegating to the built client.
pub struct BackgroundLauncher {
    pub route: BuiltLauncher,
    pub task: LauncherTask,
}

/// Build the local exact-model ChatGPT route now and start account
/// selection/validation plus model discovery once in a cancellable
/// background task. Construction sends nothing and fetches no credential;
/// the caller retains [`BackgroundLauncher::task`] until exit.
pub fn build_pending_chatgpt_launcher<F>(
    model_id: &str,
    account: Option<&str>,
    accounts: Arc<dyn AccountSource>,
    discovery: Arc<dyn ModelDiscovery>,
    make_credentials: F,
    deps: ClientDeps,
    endpoints: Arc<Endpoints>,
) -> anyhow::Result<BackgroundLauncher>
where
    F: FnOnce(String) -> Arc<dyn CredentialSource> + Send + 'static,
{
    let local_catalog = ConfiguredCatalog::explicit(
        CHATGPT_CONNECTION_ID,
        ConnectionKind::ChatGptSubscription,
        model_id,
        endpoints.budget(CHATGPT_CONNECTION_ID, model_id).0,
    )
    .context("invalid model configuration")?;
    let alias = local_catalog
        .default_alias()
        .unwrap_or_default()
        .to_string();
    let limits = local_catalog.entries()[0].limits.clone();
    let (tx, rx) = watch::channel(ReadinessState::Pending);
    let local_model: Arc<dyn Model> = Arc::new(ReadinessModel { state: rx.clone() });
    let local_catalog = Arc::new(local_catalog);
    let resolver: Arc<dyn ModelResolver> = Arc::new(ReadinessResolver {
        state: rx,
        local: local_catalog.clone(),
    });
    let route = BuiltLauncher {
        catalog: local_catalog,
        model: local_model,
        resolver,
        alias,
        limits,
    };

    let model_id = model_id.to_string();
    let account = account.map(str::to_string);
    let cancel = CancelToken::new();
    let task_cancel = cancel.clone();
    let mut trace = RouteTrace::begin(
        "background",
        provider_for_connection(CHATGPT_CONNECTION_ID),
        CHATGPT_CONNECTION_ID,
        &model_id,
    );
    let trace_span = trace.span.clone();
    let handle = tokio::spawn(
        async move {
            let work_cancel = task_cancel.clone();
            let ready = tokio::select! {
                biased;
                _ = task_cancel.cancelled() => Err(cancelled_launch()),
                result = prepare_chatgpt_launcher(
                    &model_id,
                    account.as_deref(),
                    &*accounts,
                    &*discovery,
                    make_credentials,
                    deps,
                    &endpoints,
                    work_cancel,
                ) => result,
            };
            let state = match ready {
                Ok(built) => {
                    trace.succeed();
                    ReadinessState::Ready {
                        model: built.model,
                        resolver: built.resolver,
                    }
                }
                Err(error) => {
                    trace.fail(&error);
                    ReadinessState::Failed(error)
                }
            };
            tx.send_replace(state);
            drop(trace);
        }
        .instrument(trace_span),
    );
    Ok(BackgroundLauncher {
        route,
        task: LauncherTask {
            cancel,
            handle: Some(handle),
        },
    })
}
