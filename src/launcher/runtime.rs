//! Runtime provider-management wiring for Phase 7E.
//!
//! Owns the per-user `ProviderSettings`, federates account/discovery
//! work through one cancellable single-flight coordinator, builds
//! guarded routes (no fallback), and implements the frontend's
//! `ProviderActions` seam. All network/credential seams are injected;
//! tests construct this runtime with ADR 0080 fakes.

use anyhow::Context as _;
use futures_util::StreamExt as _;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::sync::watch;
use tracing::Instrument;

use mote::context_usage::WindowSource;
use mote::contracts::{
    CancelToken, ConnectionHttp, ConnectionHttpError, ConnectionHttpRequest,
    ConnectionHttpResponse, Fault, Model, ModelAddress, ModelError, ModelResolver, Pending, Reply,
    Request, ResultOf, Stop,
};
use mote::effort::EffortChoice;
use mote::headless::{PreparedRoute, ProviderActions};
use mote::providers::auth::{
    AccountRecord, AccountSignOut, AccountSource, AccountState, AuthFailure, ModelDiscovery,
    TokenRefresher,
};
use mote::providers::catalog::management::{ModelEntry, ModelKey, ProviderSettings, SettingsError};
use mote::providers::catalog::{
    API_KEY_CONNECTION_ID, CHATGPT_CONNECTION_ID, CatalogError, ConfiguredCatalog, OPENAI_PROVIDER,
};
use mote::providers::endpoints::{Endpoint, EndpointApi, EndpointDecoder, Endpoints};
use mote::providers::key_command::KeyCommands;
use mote::providers::opencode_go::{
    CONNECTION_ID as OPENCODE_GO_CONNECTION_ID, GoCatalog, GoModelDiscovery, GoModelSpec,
    OpenCodeGoDecoder, PROVIDER as OPENCODE_GO_PROVIDER,
};
use mote::providers::shared_crate::{ANTHROPIC_PROVIDER, AnthropicGenaiModel};
use mote::providers::transport::{ENDPOINT_READ_TIMEOUT, PROVIDER_READ_TIMEOUT};
use mote::providers::{
    ANTHROPIC_CONNECTION_ID, AuthError, ConnectionKind, Credential, CredentialSource,
    DecodeSession, EncodedRequest, ProviderDecoder, ResolvedModel, Transport,
};
use mote::terminal::frontend::picker::{LoginChoice, ProviderActionReply};

use super::{ClientDeps, RouteTrace, finish};

/// Browser sign-in seam. Production adapts the siwc flow; tests inject
/// an offline fake. Returns the local account id, never a token.
pub trait BrowserLogin: Send + Sync {
    fn login<'a>(
        &'a self,
        account: Option<&'a str>,
        cancel: CancelToken,
    ) -> Pending<'a, Result<String, AuthFailure>>;
}

/// Production-seam factory for the Anthropic adapter HTTP client, given
/// the longest silence to accept.
pub type AnthropicHttpFactory =
    Arc<dyn Fn(Duration) -> anyhow::Result<reqwest::Client> + Send + Sync>;

/// Everything injected into a runtime instance.
pub struct RuntimeDeps {
    pub accounts: Arc<dyn AccountSource>,
    pub discovery: Arc<dyn ModelDiscovery>,
    pub sign_out: Arc<dyn AccountSignOut>,
    pub refresher: Arc<dyn TokenRefresher>,
    pub env: Arc<dyn Fn(&str) -> Option<String> + Send + Sync>,
    pub client: ClientDeps,
    /// Endpoints from the user's `connections.json`.
    pub endpoints: Arc<Endpoints>,
    pub anthropic_http: AnthropicHttpFactory,
    pub browser: Arc<dyn BrowserLogin>,
    /// Source of OpenCode Go's model list (HTTP in production, stub in tests).
    pub go_discovery: Arc<dyn GoModelDiscovery>,
}

type SharedResult<T> = Result<T, AuthFailure>;

#[derive(Clone)]
struct Flight<T> {
    id: u64,
    result: watch::Receiver<Option<SharedResult<T>>>,
}

/// In-flight coalescing only: concurrent callers share one operation,
/// and a fresh call after completion starts a new operation (so an
/// explicit refresh can observe changed upstream state).
struct SingleFlight<T> {
    next_id: AtomicU64,
    active: Mutex<HashMap<String, Flight<T>>>,
}

impl<T> SingleFlight<T> {
    fn new() -> Self {
        SingleFlight {
            next_id: AtomicU64::new(0),
            active: Mutex::new(HashMap::new()),
        }
    }
}

struct AuthCoordinator {
    epoch: Arc<AtomicU64>,
    epoch_cancel: Mutex<CancelToken>,
    shutdown: CancelToken,
    accounts_gate: SingleFlight<Vec<AccountRecord>>,
    discovery_gate: SingleFlight<Vec<String>>,
    inner_accounts: Arc<dyn AccountSource>,
    inner_discovery: Arc<dyn ModelDiscovery>,
}

impl AuthCoordinator {
    fn new(accounts: Arc<dyn AccountSource>, discovery: Arc<dyn ModelDiscovery>) -> Arc<Self> {
        Arc::new(AuthCoordinator {
            epoch: Arc::new(AtomicU64::new(0)),
            epoch_cancel: Mutex::new(CancelToken::new()),
            shutdown: CancelToken::new(),
            accounts_gate: SingleFlight::new(),
            discovery_gate: SingleFlight::new(),
            inner_accounts: accounts,
            inner_discovery: discovery,
        })
    }

    fn invalidate(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        let mut token = self.epoch_cancel.lock().unwrap();
        token.cancel();
        *token = CancelToken::new();
    }

    fn shutdown(&self) {
        self.shutdown.cancel();
        let mut token = self.epoch_cancel.lock().unwrap();
        token.cancel();
        *token = CancelToken::new();
    }

    async fn single<T, F, Fut>(
        gate_store: &SingleFlight<T>,
        key: &str,
        cancel: CancelToken,
        shutdown: CancelToken,
        epoch_token: CancelToken,
        op: F,
    ) -> SharedResult<T>
    where
        T: Clone + Send + 'static,
        F: FnOnce(CancelToken) -> Fut,
        Fut: std::future::Future<Output = SharedResult<T>>,
    {
        loop {
            if cancel.is_cancelled() || shutdown.is_cancelled() || epoch_token.is_cancelled() {
                return Err(AuthFailure::cancelled());
            }
            let (existing, own) = {
                let mut gate = gate_store.active.lock().unwrap();
                match gate.entry(key.to_string()) {
                    std::collections::hash_map::Entry::Occupied(entry) => {
                        (Some(entry.get().clone()), None)
                    }
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let id = gate_store.next_id.fetch_add(1, Ordering::SeqCst) + 1;
                        let (sender, receiver) = watch::channel(None);
                        entry.insert(Flight {
                            id,
                            result: receiver.clone(),
                        });
                        (None, Some((id, sender)))
                    }
                }
            };
            if let Some(flight) = existing {
                let mut receiver = flight.result.clone();
                let outcome = loop {
                    if let Some(result) = receiver.borrow_and_update().clone() {
                        break Some(result);
                    }
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err(AuthFailure::cancelled()),
                        _ = shutdown.cancelled() => return Err(AuthFailure::cancelled()),
                        _ = epoch_token.cancelled() => return Err(AuthFailure::cancelled()),
                        changed = receiver.changed() => {
                            if changed.is_err() {
                                break None;
                            }
                        }
                    }
                };
                match outcome {
                    Some(Err(failure))
                        if failure.class == mote::providers::auth::FailureClass::Cancelled
                            && !cancel.is_cancelled()
                            && !shutdown.is_cancelled()
                            && !epoch_token.is_cancelled() =>
                    {
                        // The waiter that drove the operation was
                        // cancelled; retry for still-live callers.
                        let mut map = gate_store.active.lock().unwrap();
                        if map.get(key).is_some_and(|entry| entry.id == flight.id) {
                            map.remove(key);
                        }
                        continue;
                    }
                    Some(result) => return result,
                    None => {
                        let mut map = gate_store.active.lock().unwrap();
                        if map.get(key).is_some_and(|entry| entry.id == flight.id) {
                            map.remove(key);
                        }
                        continue;
                    }
                }
            }
            let (id, sender) = own.expect("flight registration is atomic");
            let op_cancel = CancelToken::linked([shutdown.clone(), epoch_token.clone()]);
            let result = {
                let operation = op(op_cancel);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err(AuthFailure::cancelled()),
                    _ = shutdown.cancelled() => Err(AuthFailure::cancelled()),
                    _ = epoch_token.cancelled() => Err(AuthFailure::cancelled()),
                    result = operation => result,
                }
            };
            {
                let mut map = gate_store.active.lock().unwrap();
                if map.get(key).is_some_and(|entry| entry.id == id) {
                    map.remove(key);
                }
            }
            // Waiters already hold receivers and still observe this.
            let _ = sender.send(Some(result.clone()));
            return result;
        }
    }

    async fn accounts(&self, cancel: CancelToken) -> Result<Vec<AccountRecord>, AuthFailure> {
        let epoch_token = self.epoch_cancel.lock().unwrap().clone();
        let inner = self.inner_accounts.clone();
        Self::single(
            &self.accounts_gate,
            "accounts",
            cancel,
            self.shutdown.clone(),
            epoch_token,
            move |token| async move { inner.accounts(token).await },
        )
        .await
    }

    async fn discovery(
        &self,
        account_id: String,
        cancel: CancelToken,
    ) -> Result<Vec<String>, AuthFailure> {
        let epoch_token = self.epoch_cancel.lock().unwrap().clone();
        let inner = self.inner_discovery.clone();
        let key = account_id.clone();
        Self::single(
            &self.discovery_gate,
            &key,
            cancel,
            self.shutdown.clone(),
            epoch_token,
            move |token| async move { inner.models(&account_id, token).await },
        )
        .await
    }
}

struct CoordinatedAccounts {
    inner: Arc<dyn AccountSource>,
    coordinator: Arc<AuthCoordinator>,
}

impl AccountSource for CoordinatedAccounts {
    fn accounts<'a>(
        &'a self,
        cancel: CancelToken,
    ) -> Pending<'a, Result<Vec<AccountRecord>, AuthFailure>> {
        let inner = self.inner.clone();
        let coordinator = self.coordinator.clone();
        Box::pin(async move {
            let _ = inner;
            coordinator.accounts(cancel).await
        })
    }
}

struct CoordinatedDiscovery {
    coordinator: Arc<AuthCoordinator>,
}

impl ModelDiscovery for CoordinatedDiscovery {
    fn models<'a>(
        &'a self,
        account_id: &'a str,
        cancel: CancelToken,
    ) -> Pending<'a, Result<Vec<String>, AuthFailure>> {
        let coordinator = self.coordinator.clone();
        let account = account_id.to_string();
        Box::pin(async move { coordinator.discovery(account, cancel).await })
    }
}

struct CancellableGoDiscovery {
    inner: Arc<dyn GoModelDiscovery>,
    shutdown: CancelToken,
}

impl GoModelDiscovery for CancellableGoDiscovery {
    fn fetch<'a>(
        &'a self,
        key: Option<String>,
        cancel: CancelToken,
    ) -> Pending<'a, anyhow::Result<Vec<GoModelSpec>>> {
        Box::pin(async move {
            let linked = CancelToken::linked([cancel.clone(), self.shutdown.clone()]);
            tokio::select! {
                biased;
                _ = linked.cancelled() => Err(anyhow::anyhow!("Go discovery cancelled")),
                result = self.inner.fetch(key, linked.clone()) => result,
            }
        })
    }
}

#[derive(Clone, Debug)]
struct LogoutMark {
    connection: String,
    account: Option<String>,
    sequence: u64,
}

struct RuntimeState {
    settings: Arc<ProviderSettings>,
    endpoints: Arc<Endpoints>,
    key_commands: KeyCommands,
    headless: bool,
    coordinator: Arc<AuthCoordinator>,
    accounts: Arc<dyn AccountSource>,
    refresher: Arc<dyn TokenRefresher>,
    transport: Arc<dyn Transport>,
    openai_decoder: Arc<dyn ProviderDecoder>,
    conversation: Arc<RwLock<String>>,
    anthropic_http: AnthropicHttpFactory,
    browser: Arc<dyn BrowserLogin>,
    http_client: reqwest::Client,
    logout_seq: AtomicU64,
    logout_marks: Mutex<Vec<LogoutMark>>,
    remembered: Mutex<Vec<ModelKey>>,
    pending_secret: Mutex<Option<String>>,
    login_inflight: AtomicBool,
    shutdown: CancelToken,
}

impl RuntimeState {
    /// Provider tag of a connection. A configured endpoint is its own
    /// provider, so its replies are never mistaken for the real service's.
    fn provider_for(connection: &str) -> &str {
        match connection {
            CHATGPT_CONNECTION_ID | API_KEY_CONNECTION_ID => OPENAI_PROVIDER,
            ANTHROPIC_CONNECTION_ID => ANTHROPIC_PROVIDER,
            OPENCODE_GO_CONNECTION_ID => OPENCODE_GO_PROVIDER,
            endpoint => endpoint,
        }
    }

    fn key_error(
        &self,
        key: &ModelKey,
        stop: Stop,
        code: &str,
        message: impl Into<String>,
    ) -> ModelError {
        ModelError::with_code(stop, code, message)
            .with_provider(Self::provider_for(&key.connection))
            .with_connection(key.connection.clone())
    }

    fn revoked_since(&self, key: &ModelKey, snapshot: u64) -> bool {
        let marks = self.logout_marks.lock().unwrap();
        marks.iter().any(|mark| {
            mark.sequence > snapshot
                && mark.connection == key.connection
                && match &mark.account {
                    Some(account) => match &key.account {
                        Some(key_account) => key_account == account,
                        None => true,
                    },
                    None => true,
                }
        })
    }

    fn revocation_error(&self, key: &ModelKey, snapshot: u64) -> Option<ModelError> {
        if self.revoked_since(key, snapshot) {
            return Some(self.key_error(
                key,
                Stop::AuthDenied,
                "route_revoked",
                format!(
                    "{} access was logged out; use /login or /models",
                    key.connection
                ),
            ));
        }
        None
    }

    fn revocation_auth_error(&self, key: &ModelKey, snapshot: u64) -> Option<AuthError> {
        if self.revoked_since(key, snapshot) {
            return Some(AuthError::Denied {
                connection_id: key.connection.clone(),
                code: "route_revoked".to_string(),
                message: format!(
                    "{} access was logged out; use /login or /models",
                    key.connection
                ),
            });
        }
        None
    }

    fn remember(&self, key: &ModelKey) {
        let mut remembered = self.remembered.lock().unwrap();
        if !remembered.contains(key) {
            remembered.push(key.clone());
        }
    }

    fn apply_recovery_hint(&self, connection: &str, error: ModelError) -> ModelError {
        let message = error.message.clone().unwrap_or_default();
        let needs_login = error.stop == Stop::AuthDenied
            || matches!(
                error.code.as_deref(),
                Some(
                    "model_not_available"
                        | "unsupported_model"
                        | "invalid_configuration"
                        | "account_unavailable"
                        | "no_signed_in_account"
                        | "account_selection_required"
                )
            );
        if !needs_login || message.contains("/login") {
            return error;
        }
        // `/login` cannot help a connection whose key comes from a command.
        let from_command = self
            .endpoints
            .get(connection)
            .is_some_and(|endpoint| endpoint.key_command().is_some());
        let hint = match from_command {
            false => "use /login or /models",
            // The message already says what to do.
            true if error.code.as_deref() == Some(KEY_COMMAND_FAILED) => return error,
            true if error.stop == Stop::AuthDenied => {
                "check key_command in connections.json, or use /models"
            }
            true => "use /models",
        };
        ModelError {
            message: Some(format!("{message}; {hint}")),
            ..error
        }
    }

    fn setting_fault(error: SettingsError) -> Fault {
        match error {
            SettingsError::Auth(failure) => {
                let stop = auth_failure_stop(&failure);
                Fault::Model(ModelError::with_code(
                    stop,
                    &failure.code,
                    failure.to_string(),
                ))
            }
            error => Fault::Model(ModelError::with_code(
                Stop::Failed,
                "settings_error",
                error.to_string(),
            )),
        }
    }

    fn model_fault(error: ModelError) -> Fault {
        Fault::Model(error)
    }

    fn composite_deps(&self, go: Option<GoModelSpec>) -> ClientDeps {
        ClientDeps {
            transport: self.transport.clone(),
            decoder: Arc::new(CompositeDecoder {
                openai: self.openai_decoder.clone(),
                endpoints: self.endpoints.clone(),
                conversation: self.conversation.clone(),
                go,
            }),
        }
    }

    fn local_entry(&self, key: ModelKey) -> ModelEntry {
        ModelEntry {
            provider: Self::provider_for(&key.connection).to_string(),
            key,
            account_label: None,
            available: true,
        }
    }

    fn merged_models(&self) -> Result<Vec<ModelEntry>, SettingsError> {
        let mut entries: Vec<_> = self
            .settings
            .models()
            .into_iter()
            .filter(|entry| entry.key.connection != OPENCODE_GO_CONNECTION_ID)
            .collect();
        let remembered = self.remembered.lock().unwrap().clone();
        let preferred = self.settings.preferred();
        let default = self.settings.default_model();
        let mut candidates: Vec<ModelKey> = Vec::new();
        if let Some(key) = default {
            candidates.push(key);
        }
        for key in preferred.into_iter().chain(remembered.iter().cloned()) {
            if !candidates.contains(&key) {
                candidates.push(key);
            }
        }
        for connection in [
            API_KEY_CONNECTION_ID,
            ANTHROPIC_CONNECTION_ID,
            OPENCODE_GO_CONNECTION_ID,
        ] {
            let present = self
                .settings
                .key(connection)?
                .is_some_and(|key| !key.trim().is_empty());
            if !present {
                continue;
            }
            if connection == OPENCODE_GO_CONNECTION_ID {
                for spec in self.endpoints.go().specs() {
                    let key = ModelKey::new(connection, None, spec.id);
                    if !entries.iter().any(|entry| entry.key == key) {
                        entries.push(self.local_entry(key));
                    }
                }
            }
            for key in &candidates {
                if key.connection == connection && !entries.iter().any(|entry| entry.key == *key) {
                    entries.push(self.local_entry(key.clone()));
                }
            }
        }
        for endpoint in self.endpoints.iter() {
            if !self.has_access(endpoint)? {
                continue;
            }
            let listed = endpoint
                .models()
                .iter()
                .map(|model| ModelKey::new(endpoint.name(), None, model.id.as_str()));
            let chosen = candidates
                .iter()
                .filter(|key| key.connection == endpoint.name())
                .cloned();
            for key in listed.chain(chosen) {
                if !entries.iter().any(|entry| entry.key == key) {
                    entries.push(self.local_entry(key));
                }
            }
        }
        Ok(entries)
    }

    /// Whether a configured endpoint can be used now: it needs no key, or
    /// it has one.
    fn has_access(&self, endpoint: &Endpoint) -> Result<bool, SettingsError> {
        // A command is run for a request, never to see whether there is a key.
        if !endpoint.takes_stored_key() {
            return Ok(true);
        }
        Ok(self
            .settings
            .key(endpoint.name())?
            .is_some_and(|key| !key.trim().is_empty()))
    }

    /// The key `key_env` or `/login` gave this connection.
    fn stored_key(&self, connection: &str) -> Result<String, AuthError> {
        let stored = self
            .settings
            .key(connection)
            .map_err(|error| AuthError::Denied {
                connection_id: connection.to_string(),
                code: "settings_error".to_string(),
                message: error.to_string(),
            })?;
        match stored {
            Some(secret) if !secret.trim().is_empty() => Ok(secret),
            _ => Err(AuthError::Denied {
                connection_id: connection.to_string(),
                code: "credential_unavailable".to_string(),
                message: "no credential is stored for this connection; use /login or /models"
                    .to_string(),
            }),
        }
    }

    /// Connection names `/login` and `/logout` accept, for usage lines.
    fn sign_in_names(&self) -> String {
        let mut names = vec!["chatgpt", "api-key", "anthropic", "opencode-go"];
        names.extend(
            self.endpoints
                .iter()
                .filter(|endpoint| endpoint.takes_stored_key())
                .map(|endpoint| endpoint.name()),
        );
        names.join("|")
    }

    /// The connection a `/login` or `/logout` argument names.
    fn sign_in_connection(&self, value: &str) -> anyhow::Result<String> {
        match self.endpoints.get(value) {
            Some(endpoint) if endpoint.takes_stored_key() => Ok(value.to_string()),
            Some(endpoint) if endpoint.key_command().is_some() => Err(anyhow::anyhow!(
                "{value} gets its key from its key_command in connections.json"
            )),
            Some(_) => Err(anyhow::anyhow!(
                "{value} does not use a key; choose its model in /models"
            )),
            None => normalize_provider(value).with_context(|| {
                format!("unknown provider {value}; choose {}", self.sign_in_names())
            }),
        }
    }
}

/// Per-attempt model guard: rejects revoked routes before and after
/// the inner attempt, and appends the recovery hint to auth failures.
struct GuardedModel {
    inner: Arc<dyn Model>,
    state: Arc<RuntimeState>,
    key: ModelKey,
    snapshot: u64,
}

impl Model for GuardedModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        cancel: CancelToken,
        emit: Arc<dyn Fn(mote::contracts::Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let state = self.state.clone();
        let key = self.key.clone();
        let snapshot = self.snapshot;
        let inner = self.inner.clone();
        let mut trace = RouteTrace::begin(
            "guard",
            RuntimeState::provider_for(&key.connection),
            &key.connection,
            &key.model,
        );
        Box::pin(async move {
            let span = trace.span.clone();
            let result = async {
                if let Some(error) = state.revocation_error(&key, snapshot) {
                    return Err(error);
                }
                if key.connection == OPENCODE_GO_CONNECTION_ID && req.web_search {
                    return Err(ModelError::with_code(
                        Stop::Failed,
                        "web_search_unsupported",
                        "this connection cannot search the web",
                    ));
                }
                let result = inner.attempt(req, cancel, emit).await;
                if let Some(error) = state.revocation_error(&key, snapshot) {
                    return Err(error);
                }
                result.map_err(|error| state.apply_recovery_hint(&key.connection, error))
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

/// Guarded alias resolver. Revoked routes fail closed for every alias.
struct GuardedResolver {
    inner: Arc<dyn ModelResolver>,
    state: Arc<RuntimeState>,
    key: ModelKey,
    snapshot: u64,
}

impl ModelResolver for GuardedResolver {
    fn resolve(&self, alias: Option<&str>) -> ResultOf<ModelAddress> {
        if let Some(error) = self.state.revocation_error(&self.key, self.snapshot) {
            tracing::debug!(
                name: "route.rejected",
                target: "mote::launcher",
                kind = "resolver",
                provider = RuntimeState::provider_for(&self.key.connection),
                connection = %self.key.connection,
                model = %self.key.model,
                stop = error.stop.category()
            );
            return Err(Fault::Model(error));
        }
        self.inner.resolve(alias)
    }
}

struct GuardedCredentials {
    inner: Arc<dyn CredentialSource>,
    state: Arc<RuntimeState>,
    key: ModelKey,
    snapshot: u64,
}

impl CredentialSource for GuardedCredentials {
    fn credential<'a>(
        &'a self,
        connection_id: &'a str,
        cancel: CancelToken,
    ) -> Pending<'a, Result<Credential, AuthError>> {
        let state = self.state.clone();
        let key = self.key.clone();
        let snapshot = self.snapshot;
        let inner = self.inner.clone();
        Box::pin(async move {
            if let Some(error) = state.revocation_auth_error(&key, snapshot) {
                return Err(error);
            }
            let result = inner.credential(connection_id, cancel).await;
            if let Some(error) = state.revocation_auth_error(&key, snapshot) {
                return Err(error);
            }
            result
        })
    }
}

/// Error code of a `key_command` that gave no key.
const KEY_COMMAND_FAILED: &str = "key_command_failed";

/// Key source that reads the live provider setting, or runs the
/// connection's `key_command`, on every attempt, so a cleared or
/// replaced key is never served stale.
struct DynamicKeySource {
    connection: String,
    state: Arc<RuntimeState>,
    key: ModelKey,
    snapshot: u64,
}

impl CredentialSource for DynamicKeySource {
    fn credential<'a>(
        &'a self,
        connection_id: &'a str,
        _cancel: CancelToken,
    ) -> Pending<'a, Result<Credential, AuthError>> {
        let _ = connection_id;
        let state = self.state.clone();
        let key = self.key.clone();
        let snapshot = self.snapshot;
        let connection = self.connection.clone();
        Box::pin(async move {
            if let Some(error) = state.revocation_auth_error(&key, snapshot) {
                return Err(error);
            }
            let endpoint = state.endpoints.get(&connection);
            if endpoint.is_some_and(|endpoint| !endpoint.needs_key()) {
                // The endpoint's auth setting keeps this out of the request.
                return Ok(Credential::api_key(&connection, ""));
            }
            let secret = match endpoint.and_then(|endpoint| endpoint.key_command()) {
                Some(command) => {
                    state
                        .key_commands
                        .key(&connection, command)
                        .await
                        .map_err(|error| AuthError::Denied {
                            connection_id: connection.clone(),
                            code: KEY_COMMAND_FAILED.to_string(),
                            // The program only: an argument may be private.
                            message: format!(
                                "key_command `{}` {error}; run it in a terminal to see why",
                                command[0]
                            ),
                        })?
                }
                None => state.stored_key(&connection)?,
            };
            if let Some(error) = state.revocation_auth_error(&key, snapshot) {
                return Err(error);
            }
            Ok(Credential::api_key(&connection, secret))
        })
    }
}

struct CompositeDecoder {
    openai: Arc<dyn ProviderDecoder>,
    endpoints: Arc<Endpoints>,
    conversation: Arc<RwLock<String>>,
    go: Option<GoModelSpec>,
}

impl CompositeDecoder {
    fn endpoint(&self, resolved: &ResolvedModel) -> Option<EndpointDecoder> {
        self.endpoints
            .get(&resolved.connection_id)
            .map(|endpoint| EndpointDecoder::new(endpoint.clone()))
    }

    fn conversation_id(&self) -> String {
        self.conversation.read().unwrap().clone()
    }
}

impl ProviderDecoder for CompositeDecoder {
    fn encode(
        &self,
        resolved: &ResolvedModel,
        req: &Request,
    ) -> Result<EncodedRequest, ModelError> {
        if let Some(endpoint) = self.endpoint(resolved) {
            endpoint.encode(resolved, req)
        } else if let Some(spec) = &self.go {
            OpenCodeGoDecoder::new(spec.clone(), self.conversation_id()).encode(resolved, req)
        } else {
            self.openai.encode(resolved, req)
        }
    }

    fn session(&self, resolved: &ResolvedModel) -> Box<dyn DecodeSession> {
        if let Some(endpoint) = self.endpoint(resolved) {
            endpoint.session(resolved)
        } else if let Some(spec) = &self.go {
            OpenCodeGoDecoder::new(spec.clone(), self.conversation_id()).session(resolved)
        } else {
            self.openai.session(resolved)
        }
    }
}

pub struct Runtime {
    state: Arc<RuntimeState>,
    settings: Arc<ProviderSettings>,
    tasks: Mutex<Vec<(ModelKey, super::LauncherTask)>>,
    refresh_task: Mutex<Option<tokio::task::JoinHandle<Result<(), SettingsError>>>>,
    background_started: AtomicBool,
}

impl Runtime {
    /// Open a single explicit fixture root for settings, credentials,
    /// accounts and cache. Production uses [`Runtime::open_paths`].
    #[allow(dead_code)]
    pub fn open(
        settings_root: PathBuf,
        conversation: String,
        headless: bool,
        deps: RuntimeDeps,
    ) -> Result<Arc<Runtime>, SettingsError> {
        Self::open_roots(
            settings_root.clone(),
            settings_root.clone(),
            settings_root,
            conversation,
            headless,
            deps,
        )
    }

    /// Open production XDG roots: settings under config, credentials and
    /// accounts under data, catalog cache under cache.
    #[allow(dead_code)]
    pub fn open_paths(
        config_root: PathBuf,
        data_root: PathBuf,
        cache_root: PathBuf,
        conversation: String,
        headless: bool,
        deps: RuntimeDeps,
    ) -> Result<Arc<Runtime>, SettingsError> {
        Self::open_roots(
            config_root,
            data_root,
            cache_root,
            conversation,
            headless,
            deps,
        )
    }

    fn open_roots(
        config_root: PathBuf,
        data_root: PathBuf,
        cache_root: PathBuf,
        conversation: String,
        headless: bool,
        deps: RuntimeDeps,
    ) -> Result<Arc<Runtime>, SettingsError> {
        let coordinator = AuthCoordinator::new(
            Arc::new(RawAccounts(deps.accounts.clone())),
            Arc::new(RawDiscovery(deps.discovery.clone())),
        );
        let accounts: Arc<dyn AccountSource> = Arc::new(CoordinatedAccounts {
            inner: deps.accounts,
            coordinator: coordinator.clone(),
        });
        let discovery: Arc<dyn ModelDiscovery> = Arc::new(CoordinatedDiscovery {
            coordinator: coordinator.clone(),
        });
        let key_commands = KeyCommands::new(config_root.clone());
        let settings = Arc::new(ProviderSettings::open_with_roots(
            config_root,
            data_root,
            cache_root,
            accounts.clone(),
            discovery,
            deps.sign_out,
            deps.endpoints.clone(),
            deps.env,
            Arc::new(CancellableGoDiscovery {
                inner: deps.go_discovery,
                shutdown: coordinator.shutdown.clone(),
            }),
        )?);
        let http_client = mote::providers::transport::http_client(Duration::from_secs(60))
            .map_err(|_| SettingsError::Io("could not build the HTTP client".to_string()))?;
        let state = Arc::new(RuntimeState {
            settings: settings.clone(),
            endpoints: deps.endpoints,
            key_commands,
            headless,
            coordinator,
            accounts,
            refresher: deps.refresher,
            transport: deps.client.transport,
            openai_decoder: deps.client.decoder,
            conversation: Arc::new(RwLock::new(conversation)),
            anthropic_http: deps.anthropic_http,
            browser: deps.browser,
            http_client,
            logout_seq: AtomicU64::new(0),
            logout_marks: Mutex::new(Vec::new()),
            remembered: Mutex::new(Vec::new()),
            pending_secret: Mutex::new(None),
            login_inflight: AtomicBool::new(false),
            shutdown: CancelToken::new(),
        });
        Ok(Arc::new(Runtime {
            state,
            settings,
            tasks: Mutex::new(Vec::new()),
            refresh_task: Mutex::new(None),
            background_started: AtomicBool::new(false),
        }))
    }

    /// Kick off the shared account validation + discovery refresh in
    /// the background (interactive startup). Safe to call repeatedly.
    /// Resolve an explicit CLI route or the saved global default.
    #[allow(dead_code)]
    pub fn launch_key(&self, explicit: Option<ModelKey>) -> ResultOf<Option<ModelKey>> {
        match explicit {
            Some(key) => Ok(Some(key)),
            None => self.default_model(),
        }
    }

    /// Stable conversation header for OpenCode Go: same project and
    /// session yield the same visible-ASCII token across restarts;
    /// different projects (or sessions) get different tokens.
    pub fn conversation_id(directory: &std::path::Path, session_id: &str) -> String {
        fn fnv(bytes: &[u8]) -> u64 {
            let mut hash = 0xcbf29ce484222325u64;
            for byte in bytes {
                hash ^= *byte as u64;
                hash = hash.wrapping_mul(0x100000001b3);
            }
            hash
        }
        let dir = directory.to_string_lossy();
        format!(
            "ses_{:016x}-{:016x}",
            fnv(dir.as_bytes()),
            fnv(session_id.as_bytes())
        )
    }

    pub fn start_background_refresh(&self) {
        if self.state.headless || self.background_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let handle = self.settings.refresh_in_background();
        *self.refresh_task.lock().unwrap() = Some(handle);
    }

    pub fn shutdown(&self) {
        self.state.shutdown.cancel();
        self.state.coordinator.shutdown();
        *self.state.pending_secret.lock().unwrap() = None;
        let guard = self.tasks.lock().unwrap();
        for (_, task) in guard.iter() {
            task.cancel();
        }
    }

    /// Cancel and await all background launcher tasks. Call after
    /// headless shutdown so no task outlives the process wiring.
    pub async fn close(&self) {
        self.shutdown();
        let tasks: Vec<_> = {
            let mut guard = self.tasks.lock().unwrap();
            guard.drain(..).map(|(_, task)| task).collect()
        };
        for task in tasks {
            task.shutdown().await;
        }
        let refresh = self.refresh_task.lock().unwrap().take();
        if let Some(handle) = refresh {
            let _ = handle.await;
        }
    }

    async fn prepare_key_route(
        &self,
        key: &ModelKey,
        snapshot: u64,
    ) -> Result<PreparedRoute, ModelError> {
        if let Some(error) = self.state.revocation_error(key, snapshot) {
            return Err(error);
        }
        let endpoint = self.state.endpoints.get(&key.connection).cloned();
        if endpoint.is_none() && !is_builtin(&key.connection) {
            return Err(self.state.key_error(
                key,
                Stop::Failed,
                "unknown_connection",
                format!(
                    "connection {} is not configured; add it to connections.json or choose \
                     another model in /models",
                    key.connection
                ),
            ));
        }
        let present = match &endpoint {
            Some(endpoint) => self.state.has_access(endpoint),
            None => self
                .settings
                .key(&key.connection)
                .map(|value| value.is_some_and(|value| !value.trim().is_empty())),
        };
        let present = present.map_err(|error| {
            self.state
                .key_error(key, Stop::Failed, "settings_error", error.to_string())
        })?;
        if !present {
            return Err(self.state.key_error(
                key,
                Stop::AuthDenied,
                "credential_unavailable",
                format!(
                    "no credential is stored for {}; use /login or /models",
                    key.connection
                ),
            ));
        }
        let credentials: Arc<dyn CredentialSource> = Arc::new(DynamicKeySource {
            connection: key.connection.clone(),
            state: self.state.clone(),
            key: key.clone(),
            snapshot,
        });
        let go_spec = if key.connection == OPENCODE_GO_CONNECTION_ID {
            Some(self.state.endpoints.go().spec_or_unlisted(&key.model))
        } else {
            None
        };
        let deps = self.state.composite_deps(go_spec.clone());
        let effort = match &go_spec {
            Some(spec) => {
                mote::providers::EffortRoute::opencode_go(GoCatalog::from_specs(vec![spec.clone()]))
            }
            None => self.state.endpoints.effort_route(&key.connection),
        };
        let go_endpoint = match &go_spec {
            Some(spec) => {
                let session_id = self.state.conversation.read().unwrap().clone();
                Some(Endpoint::for_go(spec, &session_id).map_err(|error| {
                    self.state.key_error(
                        key,
                        Stop::Failed,
                        "invalid_configuration",
                        format!("{error:#}"),
                    )
                })?)
            }
            None => None,
        };
        let speaks_anthropic = match (&endpoint, &go_endpoint) {
            (_, Some(go_endpoint)) => go_endpoint.api() == EndpointApi::AnthropicMessages,
            (Some(endpoint), None) => endpoint.api() == EndpointApi::AnthropicMessages,
            (None, None) => key.connection == ANTHROPIC_CONNECTION_ID,
        };
        let catalog = self
            .single_model_catalog(key, go_spec.as_ref())
            .map_err(|error| self.catalog_error(key, error))?;
        let (inner_model, inner_resolver, limits) = if speaks_anthropic {
            let resolved = catalog.entries()[0].clone();
            let read_timeout = match (&endpoint, &go_endpoint) {
                (None, None) => PROVIDER_READ_TIMEOUT,
                _ => ENDPOINT_READ_TIMEOUT,
            };
            let http = (self.state.anthropic_http)(read_timeout).map_err(|error| {
                self.state.key_error(
                    key,
                    Stop::Failed,
                    "http_client_failed",
                    format!("{error:#}"),
                )
            })?;
            let adapter = if let Some(go_endpoint) = go_endpoint {
                let conversation = self.state.conversation.clone();
                AnthropicGenaiModel::for_endpoint(resolved, credentials, http, go_endpoint).map(
                    |adapter| {
                        adapter.with_header_source(Arc::new(move || {
                            vec![(
                                mote::providers::opencode_go::SESSION_HEADER.to_string(),
                                conversation.read().unwrap().clone(),
                            )]
                        }))
                    },
                )
            } else {
                match endpoint {
                    Some(endpoint) => {
                        AnthropicGenaiModel::for_endpoint(resolved, credentials, http, endpoint)
                    }
                    None => AnthropicGenaiModel::with_http_client(resolved, credentials, http),
                }
            }
            .map_err(|error| self.catalog_error(key, error))?;
            let limits = catalog.entries()[0].limits.clone();
            let catalog = Arc::new(catalog);
            let resolver: Arc<dyn ModelResolver> = catalog as Arc<dyn ModelResolver>;
            (Arc::new(adapter) as Arc<dyn Model>, resolver, limits)
        } else {
            let built = finish(catalog, credentials, deps);
            (built.model, built.resolver, built.limits)
        };
        let model: Arc<dyn Model> = Arc::new(GuardedModel {
            inner: inner_model,
            state: self.state.clone(),
            key: key.clone(),
            snapshot,
        });
        let resolver: Arc<dyn ModelResolver> = Arc::new(GuardedResolver {
            inner: inner_resolver,
            state: self.state.clone(),
            key: key.clone(),
            snapshot,
        });
        self.state.remember(key);
        Ok(PreparedRoute {
            model,
            resolver,
            limits,
            effort,
        })
    }

    /// Whether `--connection NAME` can work: a built-in connection, or one
    /// from `connections.json`.
    #[allow(dead_code)]
    pub fn knows_connection(&self, connection: &str) -> bool {
        is_builtin(connection) || self.state.endpoints.get(connection).is_some()
    }

    /// Catalog holding exactly the chosen model, as its own default.
    fn single_model_catalog(
        &self,
        key: &ModelKey,
        go_spec: Option<&GoModelSpec>,
    ) -> Result<ConfiguredCatalog, CatalogError> {
        let (limits, _) = match go_spec {
            Some(spec) => self.state.endpoints.go_budget(spec),
            None => self.state.endpoints.budget(&key.connection, &key.model),
        };
        let mut catalog = ConfiguredCatalog::new();
        catalog.add_connection(
            &key.connection,
            ConnectionKind::ApiKey,
            RuntimeState::provider_for(&key.connection),
        )?;
        catalog.add_model(&key.connection, &key.model, &key.model, limits)?;
        catalog.set_default_alias(&key.model)?;
        Ok(catalog)
    }

    fn catalog_error(&self, key: &ModelKey, error: impl std::fmt::Debug) -> ModelError {
        self.state.key_error(
            key,
            Stop::Failed,
            "invalid_configuration",
            format!("invalid model configuration: {error:?}"),
        )
    }

    async fn prepare_chatgpt_route(
        &self,
        key: &ModelKey,
        snapshot: u64,
    ) -> Result<PreparedRoute, Fault> {
        if let Some(error) = self.state.revocation_error(key, snapshot) {
            return Err(RuntimeState::model_fault(error));
        }
        let state = self.state.clone();
        let key_for_factory = key.clone();
        let accounts = self.state.accounts.clone();
        let discovery: Arc<dyn ModelDiscovery> = Arc::new(CoordinatedDiscovery {
            coordinator: self.state.coordinator.clone(),
        });
        let deps = self.state.composite_deps(None);
        if self.state.headless {
            let result = super::prepare_chatgpt_launcher(
                &key.model,
                key.account.as_deref(),
                &*accounts,
                &*discovery,
                move |account_id| {
                    guarded_chatgpt_source(&state, &key_for_factory, snapshot, account_id)
                },
                deps,
                &self.state.endpoints,
                CancelToken::new(),
            )
            .await
            .map_err(RuntimeState::model_fault)?;
            let model: Arc<dyn Model> = Arc::new(GuardedModel {
                inner: result.model,
                state: self.state.clone(),
                key: key.clone(),
                snapshot,
            });
            let resolver: Arc<dyn ModelResolver> = Arc::new(GuardedResolver {
                inner: result.resolver,
                state: self.state.clone(),
                key: key.clone(),
                snapshot,
            });
            self.state.remember(key);
            return Ok(PreparedRoute {
                model,
                resolver,
                limits: result.limits,
                effort: self.state.endpoints.effort_route(&key.connection),
            });
        }
        let state_for_factory = self.state.clone();
        let key_for_factory = key.clone();
        let result = super::build_pending_chatgpt_launcher(
            &key.model,
            key.account.as_deref(),
            accounts,
            discovery,
            move |account_id| {
                guarded_chatgpt_source(&state_for_factory, &key_for_factory, snapshot, account_id)
            },
            deps,
            self.state.endpoints.clone(),
        )
        .map_err(|error| {
            RuntimeState::model_fault(self.state.key_error(
                key,
                Stop::Failed,
                "model_not_available",
                format!("{error:#}"),
            ))
        })?;
        let super::BackgroundLauncher { route, task } = result;
        let model: Arc<dyn Model> = Arc::new(GuardedModel {
            inner: route.model,
            state: self.state.clone(),
            key: key.clone(),
            snapshot,
        });
        let resolver: Arc<dyn ModelResolver> = Arc::new(GuardedResolver {
            inner: route.resolver,
            state: self.state.clone(),
            key: key.clone(),
            snapshot,
        });
        let mut tasks = self.tasks.lock().unwrap();
        // A direct request prepares a route each time, so drop what has ended.
        tasks.retain(|(_, task)| !task.is_finished());
        tasks.push((key.clone(), task));
        drop(tasks);
        self.state.remember(key);
        Ok(PreparedRoute {
            model,
            resolver,
            limits: route.limits,
            effort: self.state.endpoints.effort_route(&key.connection),
        })
    }

    fn logout_usage(&self) -> String {
        format!("usage: /logout {} [account]", self.state.sign_in_names())
    }

    async fn logout_inner(&self, arguments: Vec<String>) -> Result<String, Fault> {
        let Some(provider_arg) = arguments.first() else {
            return Ok(self.logout_usage());
        };
        if arguments.len() > 2 {
            return Err(Fault::Invalid(self.logout_usage()));
        }
        let provider = self
            .state
            .sign_in_connection(provider_arg)
            .map_err(|error| Fault::Invalid(format!("{error:#}")))?;
        let account = arguments.get(1).cloned();
        if let Some(account) = account.as_deref()
            && account.trim().is_empty()
        {
            return Err(Fault::Invalid("account id must not be empty".to_string()));
        }
        if account.is_some() && provider != CHATGPT_CONNECTION_ID {
            return Err(Fault::Invalid(
                "an account argument is only valid for chatgpt".to_string(),
            ));
        }
        *self.state.pending_secret.lock().unwrap() = None;

        let logout_account: Option<&str> = if provider == CHATGPT_CONNECTION_ID {
            account.as_deref()
        } else {
            None
        };
        let outcome = self
            .settings
            .logout(&provider, logout_account)
            .await
            .map_err(RuntimeState::setting_fault)?;
        let sequence = self.state.logout_seq.fetch_add(1, Ordering::SeqCst) + 1;
        self.state.logout_marks.lock().unwrap().push(LogoutMark {
            connection: outcome.connection.clone(),
            account: outcome.account.clone(),
            sequence,
        });
        let cancelled: Vec<_> = {
            let mut guard = self.tasks.lock().unwrap();
            let mut keep = Vec::new();
            let mut cancelled = Vec::new();
            for (key, task) in guard.drain(..) {
                let matches = key.connection == outcome.connection
                    && match &outcome.account {
                        Some(account) => match &key.account {
                            Some(key_account) => key_account == account,
                            None => true,
                        },
                        None => true,
                    };
                if matches {
                    cancelled.push(task);
                } else {
                    keep.push((key, task));
                }
            }
            *guard = keep;
            cancelled
        };
        for task in cancelled {
            task.shutdown().await;
        }
        self.state.coordinator.invalidate();
        let message = match &outcome.account {
            Some(account) => format!("signed out {} account {}", outcome.connection, account),
            None => format!("signed out {}", outcome.connection),
        };
        if outcome.environment_key_present {
            let env = self
                .settings
                .key_env_var(&outcome.connection)
                .unwrap_or("the provider environment variable");
            Ok(format!(
                "{message}; {env} is still set in the environment and will continue to supply credentials"
            ))
        } else {
            Ok(message)
        }
    }

    fn has_key(&self, connection: &str) -> ResultOf<bool> {
        self.settings
            .key(connection)
            .map(|key| key.is_some_and(|key| !key.trim().is_empty()))
            .map_err(RuntimeState::setting_fault)
    }

    /// Whether this ChatGPT account, or any, is signed in. When the accounts
    /// cannot be read, the request is left to say why.
    async fn signed_in(&self, account: Option<&str>) -> bool {
        match self
            .state
            .accounts
            .accounts(self.state.shutdown.clone())
            .await
        {
            Ok(records) => records.iter().any(|record| {
                record.state == AccountState::SignedIn
                    && account.is_none_or(|account| record.account_id == account)
            }),
            Err(_) => true,
        }
    }

    /// Everything `/login` can connect, and what is connected already.
    async fn login_choices(&self) -> Result<Vec<LoginChoice>, Fault> {
        let choice = |connection: &str, title: &str, detail: &str, connected| LoginChoice {
            connection: connection.to_string(),
            title: title.to_string(),
            detail: detail.to_string(),
            connected,
        };
        // How a key connection is connected: the variable's name, never its value.
        let keyed = |connection: &str| -> ResultOf<Option<String>> {
            Ok(match self.settings.key_env_var(connection) {
                Some(name) if self.settings.has_env_key(connection) => Some(format!("{name} set")),
                _ => self.has_key(connection)?.then(|| "connected".to_string()),
            })
        };
        let chatgpt = self.signed_in(None).await.then(|| "signed in".to_string());
        let mut choices = vec![
            choice(
                CHATGPT_CONNECTION_ID,
                "ChatGPT",
                "browser sign-in, uses your plan",
                chatgpt,
            ),
            choice(
                API_KEY_CONNECTION_ID,
                "OpenAI API key",
                "billed per use",
                keyed(API_KEY_CONNECTION_ID)?,
            ),
            choice(
                ANTHROPIC_CONNECTION_ID,
                "Anthropic API key",
                "billed per use",
                keyed(ANTHROPIC_CONNECTION_ID)?,
            ),
            choice(
                OPENCODE_GO_CONNECTION_ID,
                "OpenCode Go",
                "API key",
                keyed(OPENCODE_GO_CONNECTION_ID)?,
            ),
        ];
        for endpoint in self.state.endpoints.iter() {
            let connected = if endpoint.key_command().is_some() {
                Some("key_command".to_string())
            } else if endpoint.needs_key() {
                keyed(endpoint.name())?
            } else {
                Some("no key needed".to_string())
            };
            choices.push(choice(
                endpoint.name(),
                endpoint.name(),
                &format!("your endpoint, {}", endpoint.api().name()),
                connected,
            ));
        }
        Ok(choices)
    }

    async fn login_inner(&self, arguments: Vec<String>) -> Result<ProviderActionReply, Fault> {
        let Some(provider_arg) = arguments.first() else {
            return Ok(ProviderActionReply::Choose(self.login_choices().await?));
        };
        let provider = self
            .state
            .sign_in_connection(provider_arg)
            .map_err(|error| Fault::Invalid(format!("{error:#}")))?;
        if provider != CHATGPT_CONNECTION_ID && arguments.len() > 1 {
            return Err(Fault::Invalid(format!(
                "/login {provider_arg} does not take extra arguments"
            )));
        }
        if provider == CHATGPT_CONNECTION_ID {
            let account = arguments.get(1).map(String::as_str);
            if self.state.pending_secret.lock().unwrap().is_some() {
                return Err(Fault::Model(ModelError::with_code(
                    Stop::Failed,
                    "login_in_progress",
                    "finish or cancel the current login secret first",
                )));
            }
            if self.state.login_inflight.swap(true, Ordering::SeqCst) {
                return Err(Fault::Model(ModelError::with_code(
                    Stop::Failed,
                    "login_in_progress",
                    "a ChatGPT login is already in progress",
                )));
            }
            struct Reset(Arc<RuntimeState>);
            impl Drop for Reset {
                fn drop(&mut self) {
                    self.0.login_inflight.store(false, Ordering::SeqCst);
                }
            }
            let _reset = Reset(self.state.clone());
            let cancel = CancelToken::linked([
                self.state.shutdown.clone(),
                self.state.coordinator.epoch_cancel.lock().unwrap().clone(),
            ]);
            let account_id = self
                .state
                .browser
                .login(account, cancel.clone())
                .await
                .map_err(|failure| {
                    let stop = auth_failure_stop(&failure);
                    RuntimeState::model_fault(
                        ModelError::with_code(stop, &failure.code, failure.to_string())
                            .with_provider(OPENAI_PROVIDER)
                            .with_connection(CHATGPT_CONNECTION_ID),
                    )
                })?;
            self.state.coordinator.invalidate();
            let _ = self.settings.invalidate();
            match self.settings.refresh_in_background().await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => return Err(RuntimeState::setting_fault(error)),
                Err(_) => {
                    return Err(Fault::Model(ModelError::with_code(
                        Stop::Failed,
                        "refresh_task_failed",
                        "provider refresh task did not complete",
                    )));
                }
            }
            return Ok(ProviderActionReply::Connected {
                connection: CHATGPT_CONNECTION_ID.to_string(),
                message: format!("signed in to ChatGPT account {account_id}"),
                model: None,
            });
        }
        if self.state.login_inflight.load(Ordering::SeqCst) {
            return Err(Fault::Model(ModelError::with_code(
                Stop::Failed,
                "login_in_progress",
                "finish or cancel the current ChatGPT login first",
            )));
        }
        let mut pending = self.state.pending_secret.lock().unwrap();
        if pending.is_some() {
            return Err(Fault::Model(ModelError::with_code(
                Stop::Failed,
                "login_in_progress",
                "finish or cancel the current login secret first",
            )));
        }
        *pending = Some(provider.clone());
        Ok(ProviderActionReply::Secret {
            prompt: format!("Enter API key for {provider}"),
        })
    }
}

fn auth_failure_stop(failure: &AuthFailure) -> Stop {
    match failure.class {
        mote::providers::auth::FailureClass::Denied
        | mote::providers::auth::FailureClass::Unavailable => Stop::AuthDenied,
        mote::providers::auth::FailureClass::Transient => Stop::Transient,
        mote::providers::auth::FailureClass::Cancelled => Stop::Cancelled,
    }
}

fn guarded_chatgpt_source(
    state: &Arc<RuntimeState>,
    key: &ModelKey,
    snapshot: u64,
    account_id: String,
) -> Arc<dyn CredentialSource> {
    let source = Arc::new(
        mote::providers::auth::ChatGptCredentialSource::new(
            CHATGPT_CONNECTION_ID,
            state.accounts.clone(),
            state.refresher.clone(),
        )
        .with_account(account_id),
    );
    Arc::new(GuardedCredentials {
        inner: source,
        state: state.clone(),
        key: key.clone(),
        snapshot,
    })
}

const CONNECTION_HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECTION_HTTP_MAX_BYTES: usize = 512_000;
const CONNECTION_HTTP_MAX_URL_BYTES: usize = 8192;

fn connection_http_url(raw: &str, origins: &[String]) -> Result<reqwest::Url, ConnectionHttpError> {
    if raw.len() > CONNECTION_HTTP_MAX_URL_BYTES {
        return Err(ConnectionHttpError::Invalid(
            "the request URL is too long".to_string(),
        ));
    }
    // A root-relative path (`/api/v1/key`) resolves on the connection's
    // origin, so callers never have to repeat a configured base URL.
    let resolved = if raw.starts_with('/') && !raw.starts_with("//") {
        let origin = origins.first().ok_or_else(|| {
            ConnectionHttpError::Unavailable("the connection has no provider origin".to_string())
        })?;
        format!("{origin}{raw}")
    } else {
        raw.to_string()
    };
    let url = reqwest::Url::parse(&resolved)
        .map_err(|_| ConnectionHttpError::Invalid("the request URL is not valid".to_string()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ConnectionHttpError::Invalid(
            "the request URL must use http or https".to_string(),
        ));
    }
    if url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(ConnectionHttpError::Invalid(
            "the request URL must name a host without credentials or a fragment".to_string(),
        ));
    }
    Ok(url)
}

fn connection_http_origin(url: &reqwest::Url) -> String {
    url.origin().ascii_serialization()
}

/// The ChatGPT account ID lives in the OAuth access token, never in the
/// local siwc account record. Only the token's own claim says which account
/// the provider should bill.
fn chatgpt_account_id(token: &str) -> Option<String> {
    use base64::Engine as _;
    let mut parts = token.split('.');
    let _header = parts.next()?;
    let payload = parts.next()?;
    let signature = parts.next()?;
    if signature.is_empty() || parts.next().is_some() {
        return None;
    }
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(payload))
        .ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    let id = claims
        .get("https://api.openai.com/auth")?
        .get("chatgpt_account_id")?
        .as_str()?
        .trim();
    (!id.is_empty()).then(|| id.to_string())
}

fn connection_http_auth(error: AuthError) -> ConnectionHttpError {
    match error {
        AuthError::Cancelled => ConnectionHttpError::Cancelled,
        AuthError::Unavailable { connection_id } => ConnectionHttpError::Unavailable(format!(
            "no credential is stored for {connection_id}; use /login or /models"
        )),
        AuthError::Denied { message, .. } => ConnectionHttpError::Denied(message),
        AuthError::Transient { message, .. } => ConnectionHttpError::Transport(message),
    }
}

fn connection_http_transport(error: reqwest::Error) -> ConnectionHttpError {
    let message = if error.is_timeout() {
        "the request timed out"
    } else if error.is_connect() {
        "could not reach the provider"
    } else if error.is_redirect() {
        "the provider tried to redirect the request; redirects are refused"
    } else {
        "the request failed"
    };
    ConnectionHttpError::Transport(message.to_string())
}

struct ConnectionHttpTarget {
    headers: Vec<(String, String)>,
    auth: Vec<(String, String)>,
}

/// Origins a connection's credential may be sent to. Checked before any
/// secret is read or `key_command` is run.
fn connection_http_origins(
    state: &Arc<RuntimeState>,
    connection: &str,
) -> Result<Vec<String>, ConnectionHttpError> {
    match connection {
        CHATGPT_CONNECTION_ID => Ok(vec!["https://chatgpt.com".to_string()]),
        ANTHROPIC_CONNECTION_ID => Ok(vec!["https://api.anthropic.com".to_string()]),
        API_KEY_CONNECTION_ID | OPENCODE_GO_CONNECTION_ID => Err(ConnectionHttpError::Unavailable(
            format!("connection `{connection}` has no read-only usage endpoint"),
        )),
        _ => {
            let endpoint = state.endpoints.get(connection).ok_or_else(|| {
                ConnectionHttpError::Unavailable(format!("no connection named `{connection}`"))
            })?;
            let endpoint_url = connection_http_url(endpoint.url(), &[])?;
            Ok(vec![connection_http_origin(&endpoint_url)])
        }
    }
}

/// Built-in connections may only reach their documented usage endpoint.
fn connection_http_builtin_path(connection: &str) -> Option<&'static str> {
    match connection {
        CHATGPT_CONNECTION_ID => Some("/backend-api/wham/usage"),
        ANTHROPIC_CONNECTION_ID => Some("/api/oauth/usage"),
        _ => None,
    }
}

async fn connection_http_target(
    state: &Arc<RuntimeState>,
    connection: &str,
    account: Option<String>,
    cancel: &CancelToken,
) -> Result<ConnectionHttpTarget, ConnectionHttpError> {
    match connection {
        CHATGPT_CONNECTION_ID => {
            let mut source = mote::providers::auth::ChatGptCredentialSource::new(
                CHATGPT_CONNECTION_ID,
                state.accounts.clone(),
                state.refresher.clone(),
            );
            if let Some(account_id) = account {
                source = source.with_account(account_id);
            }
            let credential = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ConnectionHttpError::Cancelled),
                result = source.credential(connection, cancel.clone()) => result,
            }
            .map_err(connection_http_auth)?;
            let token = credential.secret();
            let account_id = chatgpt_account_id(token).ok_or_else(|| {
                ConnectionHttpError::Unavailable(
                    "the ChatGPT sign-in has no account ID; sign in again with /login".to_string(),
                )
            })?;
            Ok(ConnectionHttpTarget {
                headers: Vec::new(),
                auth: vec![
                    ("authorization".to_string(), format!("Bearer {token}")),
                    ("chatgpt-account-id".to_string(), account_id),
                ],
            })
        }
        ANTHROPIC_CONNECTION_ID => {
            let secret = state.stored_key(connection).map_err(connection_http_auth)?;
            if !secret.trim_start().starts_with("sk-ant-oat") {
                return Err(ConnectionHttpError::Unavailable(
                    "Claude usage limits need an OAuth subscription token (`sk-ant-oat…`)"
                        .to_string(),
                ));
            }
            Ok(ConnectionHttpTarget {
                headers: vec![
                    ("anthropic-version".to_string(), "2023-06-01".to_string()),
                    (
                        "anthropic-beta".to_string(),
                        "claude-code-20250219,oauth-2025-04-20".to_string(),
                    ),
                ],
                auth: vec![("authorization".to_string(), format!("Bearer {secret}"))],
            })
        }
        _ => {
            let endpoint = state.endpoints.get(connection).ok_or_else(|| {
                ConnectionHttpError::Unavailable(format!("no connection named `{connection}`"))
            })?;
            let mut auth = Vec::new();
            if endpoint.needs_key() {
                let secret = match endpoint.key_command() {
                    Some(command) => tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err(ConnectionHttpError::Cancelled),
                        result = state.key_commands.key(connection, command) => result,
                    }
                    .map_err(|error| {
                        ConnectionHttpError::Denied(format!(
                            "key_command `{}` {error}; run it in a terminal to see why",
                            command.first().map(String::as_str).unwrap_or("key_command")
                        ))
                    })?,
                    None => state.stored_key(connection).map_err(connection_http_auth)?,
                };
                if let Some(header) = endpoint.auth().header(&secret) {
                    auth.push(header);
                }
            }
            Ok(ConnectionHttpTarget {
                headers: endpoint.headers().to_vec(),
                auth,
            })
        }
    }
}

fn connection_http_insert_header(
    headers: &mut reqwest::header::HeaderMap,
    name: &str,
    value: &str,
) -> Result<(), ConnectionHttpError> {
    let name = reqwest::header::HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
        ConnectionHttpError::Invalid("a connection header name is not valid".to_string())
    })?;
    let value = reqwest::header::HeaderValue::from_str(value).map_err(|_| {
        ConnectionHttpError::Invalid("a connection header value is not valid".to_string())
    })?;
    headers.insert(name, value);
    Ok(())
}

async fn connection_http_request(
    state: &Arc<RuntimeState>,
    req: ConnectionHttpRequest,
    cancel: CancelToken,
) -> Result<ConnectionHttpResponse, ConnectionHttpError> {
    let ConnectionHttpRequest {
        connection,
        url: raw_url,
        account,
    } = req;
    let origins = connection_http_origins(state, &connection)?;
    let url = connection_http_url(&raw_url, &origins)?;
    let origin = connection_http_origin(&url);
    if !origins.iter().any(|allowed| allowed == &origin) {
        return Err(ConnectionHttpError::Invalid(format!(
            "connection `{connection}` cannot send a request to that address"
        )));
    }
    if let Some(path) = connection_http_builtin_path(&connection)
        && url.path() != path
    {
        return Err(ConnectionHttpError::Invalid(format!(
            "connection `{connection}` only allows GET {path}"
        )));
    }
    let linked = CancelToken::linked([cancel, state.shutdown.clone()]);
    if linked.is_cancelled() {
        return Err(ConnectionHttpError::Cancelled);
    }
    let client = state.http_client.clone();
    let inner_cancel = linked.clone();
    let work = async move {
        let target = connection_http_target(state, &connection, account, &inner_cancel).await?;
        let mut request_headers = reqwest::header::HeaderMap::new();
        for (name, value) in &target.headers {
            connection_http_insert_header(&mut request_headers, name, value)?;
        }
        for (name, value) in &target.auth {
            connection_http_insert_header(&mut request_headers, name, value)?;
        }
        let response = client
            .get(url)
            .headers(request_headers)
            .send()
            .await
            .map_err(connection_http_transport)?;
        if response.status().is_redirection() {
            return Err(ConnectionHttpError::Transport(
                "the provider tried to redirect the request; redirects are refused".to_string(),
            ));
        }
        let status = response.status().as_u16();
        let mut collected = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(connection_http_transport)?;
            if collected.len().saturating_add(chunk.len()) > CONNECTION_HTTP_MAX_BYTES {
                return Err(ConnectionHttpError::Transport(
                    "the response was larger than the allowed limit".to_string(),
                ));
            }
            collected.extend_from_slice(&chunk);
        }
        Ok(ConnectionHttpResponse {
            status,
            body: collected,
        })
    };
    tokio::select! {
        biased;
        _ = linked.cancelled() => Err(ConnectionHttpError::Cancelled),
        result = tokio::time::timeout(CONNECTION_HTTP_TIMEOUT, work) => match result {
            Err(_) => Err(ConnectionHttpError::Transport("the request timed out".to_string())),
            Ok(outcome) => outcome,
        },
    }
}

impl ConnectionHttp for Runtime {
    fn request(
        &self,
        req: ConnectionHttpRequest,
        cancel: CancelToken,
    ) -> Pending<'_, Result<ConnectionHttpResponse, ConnectionHttpError>> {
        let state = self.state.clone();
        Box::pin(async move { connection_http_request(&state, req, cancel).await })
    }
}

struct RawAccounts(Arc<dyn AccountSource>);
impl AccountSource for RawAccounts {
    fn accounts<'a>(
        &'a self,
        cancel: CancelToken,
    ) -> Pending<'a, Result<Vec<AccountRecord>, AuthFailure>> {
        self.0.accounts(cancel)
    }
}

struct RawDiscovery(Arc<dyn ModelDiscovery>);
impl ModelDiscovery for RawDiscovery {
    fn models<'a>(
        &'a self,
        account_id: &'a str,
        cancel: CancelToken,
    ) -> Pending<'a, Result<Vec<String>, AuthFailure>> {
        self.0.models(account_id, cancel)
    }
}

/// The built-in connection an accepted spelling names.
fn normalize_provider(value: &str) -> Option<String> {
    let connection = match value.to_ascii_lowercase().as_str() {
        "chatgpt" | "openai-chatgpt" => CHATGPT_CONNECTION_ID,
        "api-key" | "api_key" | "openai" | "openai-api-key" => API_KEY_CONNECTION_ID,
        "anthropic" | "claude" => ANTHROPIC_CONNECTION_ID,
        "opencode-go" | "opencode_go" | "opencode" | "go" => OPENCODE_GO_CONNECTION_ID,
        _ => return None,
    };
    Some(connection.to_string())
}

fn is_builtin(connection: &str) -> bool {
    [
        CHATGPT_CONNECTION_ID,
        API_KEY_CONNECTION_ID,
        ANTHROPIC_CONNECTION_ID,
        OPENCODE_GO_CONNECTION_ID,
    ]
    .contains(&connection)
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl ProviderActions for Runtime {
    fn session_opened(&self, directory: &std::path::Path, session_id: &str) {
        *self.state.conversation.write().unwrap() = Runtime::conversation_id(directory, session_id);
    }

    fn list_models(&self, refresh: bool) -> Pending<'_, ResultOf<Vec<ModelEntry>>> {
        let settings = self.settings.clone();
        let state = self.state.clone();
        Box::pin(async move {
            if refresh && !state.shutdown.is_cancelled() {
                let handle = settings.refresh_in_background();
                let join = tokio::select! {
                    biased;
                    _ = state.shutdown.cancelled() => {
                        return state.merged_models().map_err(RuntimeState::setting_fault);
                    }
                    join = handle => join,
                };
                match join {
                    Ok(Ok(())) => {}
                    Ok(Err(SettingsError::Auth(failure))) if failure.code == "cancelled" => {}
                    Ok(Err(error)) => return Err(RuntimeState::setting_fault(error)),
                    Err(_) => {}
                }
            }
            state.merged_models().map_err(RuntimeState::setting_fault)
        })
    }

    fn default_model(&self) -> ResultOf<Option<ModelKey>> {
        Ok(self.settings.default_model())
    }

    fn preferred(&self) -> ResultOf<Vec<ModelKey>> {
        let entries = self
            .state
            .merged_models()
            .map_err(RuntimeState::setting_fault)?;
        let available: Vec<ModelKey> = entries.into_iter().map(|entry| entry.key).collect();
        let models = self.settings.models();
        let cache_fallback: Vec<ModelKey> = {
            let mut list = Vec::new();
            if let Some(default) = self.settings.default_model() {
                list.push(default);
            }
            for entry in &models {
                if entry.available && !list.contains(&entry.key) {
                    list.push(entry.key.clone());
                }
            }
            list
        };
        let stored = self.settings.preferred();
        if stored == cache_fallback {
            let mut out = Vec::new();
            if let Some(default) = self.settings.default_model()
                && available.contains(&default)
            {
                out.push(default);
            }
            for key in available {
                if !out.contains(&key) {
                    out.push(key);
                }
            }
            Ok(out)
        } else {
            Ok(stored
                .into_iter()
                .filter(|key| available.contains(key))
                .collect())
        }
    }

    fn save_default(&self, key: Option<&ModelKey>) -> ResultOf<()> {
        if let Some(key) = key {
            self.state.remember(key);
        }
        self.settings
            .save_default(key)
            .map_err(RuntimeState::setting_fault)
    }

    fn prepare_route(&self, key: &ModelKey) -> Pending<'_, ResultOf<PreparedRoute>> {
        let key = key.clone();
        Box::pin(async move {
            let mut trace = RouteTrace::begin(
                "prepare",
                RuntimeState::provider_for(&key.connection),
                &key.connection,
                &key.model,
            );
            let span = trace.span.clone();
            let result = async {
                let snapshot = self.state.logout_seq.load(Ordering::SeqCst);
                if key.connection == CHATGPT_CONNECTION_ID {
                    self.prepare_chatgpt_route(&key, snapshot).await
                } else {
                    self.prepare_key_route(&key, snapshot)
                        .await
                        .map_err(|error| {
                            RuntimeState::model_fault(
                                self.state.apply_recovery_hint(&key.connection, error),
                            )
                        })
                }
            }
            .instrument(span)
            .await;
            match &result {
                Ok(_) => trace.succeed(),
                Err(fault) => trace.fail_fault(fault),
            }
            result
        })
    }

    fn connected<'a>(&'a self, key: &'a ModelKey) -> Pending<'a, ResultOf<bool>> {
        Box::pin(async move {
            if key.connection == CHATGPT_CONNECTION_ID {
                return Ok(self.signed_in(key.account.as_deref()).await);
            }
            if let Some(endpoint) = self.state.endpoints.get(&key.connection) {
                return self
                    .state
                    .has_access(endpoint)
                    .map_err(RuntimeState::setting_fault);
            }
            if !is_builtin(&key.connection) {
                // Preparing the route says that it is not configured.
                return Ok(true);
            }
            self.has_key(&key.connection)
        })
    }

    fn typed_model_connections(&self) -> ResultOf<Vec<String>> {
        let mut typed = Vec::new();
        for connection in [
            API_KEY_CONNECTION_ID,
            ANTHROPIC_CONNECTION_ID,
            OPENCODE_GO_CONNECTION_ID,
        ] {
            if self.has_key(connection)? {
                typed.push(connection.to_string());
            }
        }
        for endpoint in self.state.endpoints.iter() {
            if self
                .state
                .has_access(endpoint)
                .map_err(RuntimeState::setting_fault)?
            {
                typed.push(endpoint.name().to_string());
            }
        }
        Ok(typed)
    }

    fn selection_committed(&self, _session_id: &str, key: &ModelKey) {
        self.state.remember(key);
    }

    fn accepts_images(&self, connection: &str, model: &str) -> bool {
        self.state.endpoints.accepts_images(connection, model)
    }

    fn window_source(&self, key: &ModelKey) -> WindowSource {
        self.state.endpoints.budget(&key.connection, &key.model).1
    }

    fn effort_default(&self) -> ResultOf<Option<EffortChoice>> {
        Ok(self.settings.effort_default())
    }

    fn model_effort(&self, key: &ModelKey) -> ResultOf<Option<EffortChoice>> {
        Ok(self.settings.model_effort(key))
    }

    fn save_effort_default(&self, choice: Option<EffortChoice>) -> ResultOf<()> {
        self.settings
            .save_effort_default(choice)
            .map_err(RuntimeState::setting_fault)
    }

    fn save_model_effort(&self, key: &ModelKey, choice: Option<EffortChoice>) -> ResultOf<()> {
        self.state.remember(key);
        self.settings
            .save_model_effort(key, choice)
            .map_err(RuntimeState::setting_fault)
    }

    fn login(&self, arguments: Vec<String>) -> Pending<'_, ResultOf<ProviderActionReply>> {
        Box::pin(async move { self.login_inner(arguments).await })
    }

    fn submit_secret(&self, secret: String) -> Pending<'_, ResultOf<ProviderActionReply>> {
        Box::pin(async move {
            let connection = self
                .state
                .pending_secret
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| Fault::Invalid("no login is waiting for a secret".to_string()))?;
            if secret.trim().is_empty() {
                return Err(Fault::Invalid("API key must not be empty".to_string()));
            }
            self.settings
                .save_key(&connection, &secret)
                .map_err(RuntimeState::setting_fault)?;
            *self.state.pending_secret.lock().unwrap() = None;
            if connection == OPENCODE_GO_CONNECTION_ID {
                let _ = self.settings.refresh().await;
            }
            Ok(ProviderActionReply::Connected {
                message: format!("stored API key for {connection}"),
                connection,
                model: None,
            })
        })
    }

    fn cancel_secret(&self) -> Pending<'_, ResultOf<()>> {
        Box::pin(async move {
            *self.state.pending_secret.lock().unwrap() = None;
            Ok(())
        })
    }

    fn logout(&self, arguments: Vec<String>) -> Pending<'_, ResultOf<String>> {
        Box::pin(async move { self.logout_inner(arguments).await })
    }
}

#[cfg(test)]
mod connection_http_target_tests {
    use super::*;
    use base64::Engine as _;
    use mote::providers::auth::{
        AccountRecord, AccountSignOut, AuthFailure, FakeAccountSource, FakeTokenRefresher,
        ModelDiscovery,
    };
    use mote::providers::openai::OpenAiDecoder;
    use mote::providers::opencode_go::NoopGoDiscovery;
    use mote::providers::transport::ReqwestTransport;

    struct OfflineAuth;

    impl AccountSource for OfflineAuth {
        fn accounts<'a>(
            &'a self,
            _cancel: CancelToken,
        ) -> Pending<'a, Result<Vec<AccountRecord>, AuthFailure>> {
            Box::pin(std::future::ready(Ok(Vec::new())))
        }
    }
    impl TokenRefresher for OfflineAuth {
        fn access_token<'a>(
            &'a self,
            _id: &'a str,
            _cancel: CancelToken,
        ) -> Pending<'a, Result<String, AuthFailure>> {
            Box::pin(std::future::ready(Err(AuthFailure::unavailable(
                "offline", "offline",
            ))))
        }
    }
    impl ModelDiscovery for OfflineAuth {
        fn models<'a>(
            &'a self,
            _id: &'a str,
            _cancel: CancelToken,
        ) -> Pending<'a, Result<Vec<String>, AuthFailure>> {
            Box::pin(std::future::ready(Ok(Vec::new())))
        }
    }
    impl AccountSignOut for OfflineAuth {
        fn sign_out<'a>(
            &'a self,
            _id: &'a str,
            _cancel: CancelToken,
        ) -> Pending<'a, Result<(), AuthFailure>> {
            Box::pin(std::future::ready(Ok(())))
        }
    }
    impl BrowserLogin for OfflineAuth {
        fn login<'a>(
            &'a self,
            _id: Option<&'a str>,
            _cancel: CancelToken,
        ) -> Pending<'a, Result<String, AuthFailure>> {
            Box::pin(std::future::ready(Err(AuthFailure::unavailable(
                "offline", "offline",
            ))))
        }
    }

    fn jwt(chatgpt_account_id: &str) -> String {
        let payload = serde_json::json!({
            "https://api.openai.com/auth": { "chatgpt_account_id": chatgpt_account_id }
        });
        format!(
            "e30.{}.sig",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload.to_string())
        )
    }

    #[tokio::test]
    async fn chatgpt_target_uses_selected_local_account_and_anthropic_needs_oauth() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config");
        std::fs::create_dir_all(&config).unwrap();
        let endpoints = Arc::new(Endpoints::load(&config).unwrap());
        let accounts = Arc::new(FakeAccountSource::new(vec![
            AccountRecord::signed_in("local-a"),
            AccountRecord::signed_in("local-b"),
        ]));
        let refresher = Arc::new(
            FakeTokenRefresher::new()
                .with_token("local-a", jwt("chatgpt-org-a"))
                .with_token("local-b", jwt("chatgpt-org-b")),
        );
        let offline = Arc::new(OfflineAuth);
        let runtime = Runtime::open_paths(
            config,
            temp.path().join("data"),
            temp.path().join("cache"),
            "s1".to_string(),
            true,
            RuntimeDeps {
                accounts,
                discovery: offline.clone(),
                sign_out: offline.clone(),
                refresher,
                env: Arc::new(|name| {
                    (name == "ANTHROPIC_API_KEY").then(|| "sk-ant-api03-not-oauth".to_string())
                }),
                client: super::ClientDeps {
                    transport: Arc::new(ReqwestTransport::new(endpoints.clone()).unwrap()),
                    decoder: Arc::new(OpenAiDecoder::new()),
                },
                endpoints,
                anthropic_http: Arc::new(|_| Err(anyhow::anyhow!("offline test"))),
                browser: offline,
                go_discovery: Arc::new(NoopGoDiscovery),
            },
        )
        .unwrap();
        let state = &runtime.state;
        let cancel = CancelToken::new();

        let target = connection_http_target(
            state,
            CHATGPT_CONNECTION_ID,
            Some("local-b".to_string()),
            &cancel,
        )
        .await
        .unwrap();
        let token = target
            .auth
            .iter()
            .find(|(name, _)| name == "authorization")
            .map(|(_, value)| value.trim_start_matches("Bearer ").to_string())
            .unwrap();
        assert_eq!(chatgpt_account_id(&token).as_deref(), Some("chatgpt-org-b"));

        match connection_http_target(state, ANTHROPIC_CONNECTION_ID, None, &cancel).await {
            Ok(_) => panic!("non-OAuth Anthropic key must be unavailable"),
            Err(err) => assert!(matches!(err, ConnectionHttpError::Unavailable(_)), "{err}"),
        }
    }
}
