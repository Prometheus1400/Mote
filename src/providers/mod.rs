//! Shared provider client (Phase 4A): alias resolution, credential
//! application, byte-stream transport, and framed decoding behind the
//! core [`Model`] / [`DirectModel`] contracts.
//!
//! The client is the one place where a step's immutable address is
//! honoured: a turn step resolves its connection once at preparation
//! time (the alias registry behind [`AliasResolver::by_address`]),
//! and every attempt of that step, the loop's retries included,
//! reuses the same model + connection. Credentials
//! are fetched for that connection only; failure never falls back to
//! another connection. Direct requests resolve their alias once inside
//! the client and bypass turn history, tools dispatch and completion
//! checks (only the caller's instructed input is sent).
//!
//! Provider-specific wire formats are intentionally absent here. Phase
//! 4B supplies an OpenAI [`ProviderDecoder`] (one adapter serving both
//! the API-key and ChatGPT-subscription connections); Phase 4C supplies
//! the production [`CredentialSource`] (siwc-based device/browser auth:
//! registration, refresh, PKCE, private-file storage); Phase 4E supplies
//! the production reqwest/rustls [`Transport`]. Everything in this
//! module is offline-testable against [`transport::FixtureTransport`].

pub mod auth;
pub mod catalog;
pub mod chat_completions;
pub mod effort;
pub mod endpoints;
pub mod key_command;
pub mod model_sizes;
pub mod openai;
pub mod opencode_go;
pub mod shared_crate;
pub mod transport;

pub use transport::{
    ByteStream, ExpectedRequest, FixtureResponse, FixtureTransport, SeenRequest, Transport,
    TransportError, TransportRequest, TransportResponse,
};

use std::sync::{Arc, Mutex};
use std::time::Instant;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tracing::Instrument;
use tracing::field::Empty;

use crate::providers::effort::{EffortChoice, EffortResolveError, EffortSupport, ResolvedEffort};

use crate::contracts::{
    CancelToken, DirectModel, DirectRequest, Fault, Limits, Model, ModelError, Pending, Preview,
    ProviderMetadata, Reply, Request, ResultOf, Stop,
};

// ---------------------------------------------------------------------------
// Alias resolution.
// ---------------------------------------------------------------------------

/// Canonical connection id for the explicit Anthropic route
/// (`--connection anthropic`); mirrors the catalog constants for
/// the OpenAI routes in [`catalog`].
pub const ANTHROPIC_CONNECTION_ID: &str = "anthropic";

/// How a connection authenticates. The OpenAI adapter serves both kinds;
/// the kind changes credential handling, never request framing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionKind {
    ApiKey,
    ChatGptSubscription,
}

/// Which effort levels a connection's models take, and how one is sent: a
/// built-in provider and protocol, or a configured endpoint. An unknown route
/// keeps provider defaults.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum EffortRoute {
    #[default]
    Unknown,
    OpenAiApiKey,
    OpenAiChatGpt,
    Anthropic,
    /// A configured endpoint, whose entry says what its models take.
    Configured(Arc<endpoints::Endpoint>),
    /// OpenCode Go's per-model catalog (protocols and effort lists differ by model).
    OpenCodeGo(opencode_go::GoCatalog),
}

impl EffortRoute {
    /// Route identity for a configured connection of the given provider and kind.
    pub fn new(provider: &str, kind: &ConnectionKind) -> EffortRoute {
        match (provider, kind) {
            ("openai", ConnectionKind::ChatGptSubscription) => EffortRoute::OpenAiChatGpt,
            ("openai", ConnectionKind::ApiKey) => EffortRoute::OpenAiApiKey,
            ("opencode-go", _) => EffortRoute::OpenCodeGo(opencode_go::GoCatalog::bundled()),
            ("anthropic", _) => EffortRoute::Anthropic,
            _ => EffortRoute::Unknown,
        }
    }

    /// The provider and protocol Mote's own capability table knows this route
    /// by. Other routes bring their own catalog, if any.
    fn built_in(&self) -> Option<(&'static str, &'static str)> {
        match self {
            EffortRoute::OpenAiApiKey => Some(("openai", effort::OPENAI_RESPONSES_API_KEY)),
            EffortRoute::OpenAiChatGpt => Some(("openai", effort::OPENAI_RESPONSES_CHATGPT)),
            EffortRoute::Anthropic => Some(("anthropic", effort::ANTHROPIC_GENAI_MESSAGES)),
            EffortRoute::Unknown | EffortRoute::Configured(_) | EffortRoute::OpenCodeGo(_) => None,
        }
    }

    /// What Mote's own table says `model` takes on this route.
    pub(crate) fn built_in_support(&self, model: &str) -> EffortSupport {
        self.built_in()
            .map_or(EffortSupport::Unknown, |(provider, protocol)| {
                effort::capability(provider, protocol, model)
            })
    }

    /// The effort levels `model` has on this route.
    pub fn support(&self, model: &str) -> EffortSupport {
        match self {
            EffortRoute::OpenCodeGo(go) => go
                .lookup(model)
                .map_or(EffortSupport::Unknown, |spec| spec.effort.support),
            EffortRoute::Configured(endpoint) => endpoint.effort_support(model),
            _ => self.built_in_support(model),
        }
    }

    /// A choice being made now, in the route's own terms.
    pub fn resolve_explicit(
        &self,
        model: &str,
        choice: EffortChoice,
    ) -> Result<ResolvedEffort, EffortResolveError> {
        effort::resolve_explicit(choice, &self.support(model))
            .map(|resolved| self.on_wire(model, resolved))
    }

    /// A choice made earlier, adjusted to what `model` has here.
    pub fn resolve_restored(&self, model: &str, choice: EffortChoice) -> ResolvedEffort {
        self.on_wire(
            model,
            effort::resolve_restored(choice, &self.support(model)),
        )
    }

    fn on_wire(&self, model: &str, resolved: ResolvedEffort) -> ResolvedEffort {
        match self.built_in() {
            Some((_, protocol)) => effort::on_protocol(protocol, model, resolved),
            // A catalog's adapter sends the level itself.
            None => resolved,
        }
    }

    /// Route identity for a built-in connection id (`chatgpt`, `api-key`,
    /// `opencode-go`, `anthropic`); other ids are unknown.
    pub fn for_connection(connection_id: &str) -> EffortRoute {
        match connection_id {
            catalog::CHATGPT_CONNECTION_ID => EffortRoute::new(
                catalog::OPENAI_PROVIDER,
                &ConnectionKind::ChatGptSubscription,
            ),
            catalog::API_KEY_CONNECTION_ID => {
                EffortRoute::new(catalog::OPENAI_PROVIDER, &ConnectionKind::ApiKey)
            }
            catalog::OPENCODE_GO_CONNECTION_ID => {
                EffortRoute::new(catalog::OPENCODE_GO_PROVIDER, &ConnectionKind::ApiKey)
            }
            ANTHROPIC_CONNECTION_ID => EffortRoute::new("anthropic", &ConnectionKind::ApiKey),
            _ => EffortRoute::Unknown,
        }
    }
}

/// One alias resolved to everything an attempt needs. `limits` come from
/// the selected model/connection and drive Rust-side budgeting (the
/// provider limit is never trusted to fit the step; ADR 0078).
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedModel {
    pub alias: String,
    pub effort_support: crate::providers::effort::EffortSupport,
    pub model_id: String,
    pub connection_id: String,
    pub kind: ConnectionKind,
    pub provider: String,
    pub limits: Limits,
}

/// Strict alias registry behind the shared client.
///
/// Resolution is exact: an unknown alias or connection is an error
/// carrying a stable raw code, never a silent substitution. Turn steps
/// address the registry by address ([`AliasResolver::by_address`]:
/// connection *and* model, since one account may serve several models)
/// so retries cannot re-resolve to a different model; direct requests
/// address it by alias ([`AliasResolver::resolve`]) exactly once.
pub trait AliasResolver: Send + Sync {
    fn resolve(&self, alias: &str) -> Result<ResolvedModel, ModelError>;
    fn by_address(&self, connection_id: &str, model_id: &str) -> Result<ResolvedModel, ModelError>;
}

/// In-memory catalog for embedded hosts and tests. Counts resolutions so
/// tests can prove a step resolves once and never per attempt.
pub struct StaticCatalog {
    models: Vec<ResolvedModel>,
    alias_resolves: Mutex<usize>,
    address_lookups: Mutex<usize>,
}

impl StaticCatalog {
    pub fn new(models: Vec<ResolvedModel>) -> StaticCatalog {
        StaticCatalog {
            models,
            alias_resolves: Mutex::new(0),
            address_lookups: Mutex::new(0),
        }
    }

    pub fn alias_resolves(&self) -> usize {
        *self.alias_resolves.lock().unwrap()
    }

    pub fn address_lookups(&self) -> usize {
        *self.address_lookups.lock().unwrap()
    }
}

impl AliasResolver for StaticCatalog {
    fn resolve(&self, alias: &str) -> Result<ResolvedModel, ModelError> {
        *self.alias_resolves.lock().unwrap() += 1;
        self.models
            .iter()
            .find(|m| m.alias == alias)
            .cloned()
            .ok_or_else(|| {
                ModelError::with_code(
                    Stop::Failed,
                    "unknown_alias",
                    format!("no model alias `{alias}` in the catalog"),
                )
            })
    }

    fn by_address(&self, connection_id: &str, model_id: &str) -> Result<ResolvedModel, ModelError> {
        *self.address_lookups.lock().unwrap() += 1;
        self.models
            .iter()
            .find(|m| m.connection_id == connection_id && m.model_id == model_id)
            .cloned()
            .ok_or_else(|| {
                ModelError::with_code(
                    Stop::Failed,
                    "unknown_address",
                    format!("no model `{model_id}` on connection `{connection_id}` in the catalog"),
                )
            })
    }
}

// ---------------------------------------------------------------------------
// Credentials.
// ---------------------------------------------------------------------------

/// A connection credential. The secret is held only in memory: it is
/// never serialized, never derived into a DTO, and redacted in `Debug`.
/// Phase 4C constructs these from siwc tokens (API key or a refreshed
/// ChatGPT subscription token + account id); nothing here reads ambient
/// environment credentials.
#[derive(Clone)]
pub struct Credential {
    connection_id: String,
    secret: String,
    account_id: Option<String>,
    kind: ConnectionKind,
}

impl Credential {
    pub fn api_key(connection_id: &str, secret: impl Into<String>) -> Credential {
        Credential {
            connection_id: connection_id.to_string(),
            secret: secret.into(),
            account_id: None,
            kind: ConnectionKind::ApiKey,
        }
    }

    pub fn subscription(
        connection_id: &str,
        token: impl Into<String>,
        account_id: impl Into<String>,
    ) -> Credential {
        Credential {
            connection_id: connection_id.to_string(),
            secret: token.into(),
            account_id: Some(account_id.into()),
            kind: ConnectionKind::ChatGptSubscription,
        }
    }

    pub(crate) fn secret(&self) -> &str {
        &self.secret
    }

    pub(crate) fn account_id(&self) -> Option<&str> {
        self.account_id.as_deref()
    }

    pub(crate) fn connection_id(&self) -> &str {
        &self.connection_id
    }

    pub(crate) fn kind(&self) -> &ConnectionKind {
        &self.kind
    }
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credential")
            .field("connection_id", &self.connection_id)
            .field("kind", &self.kind)
            .field("secret", &"<redacted>")
            .field("account_id", &self.account_id)
            .finish()
    }
}

impl PartialEq for Credential {
    fn eq(&self, other: &Credential) -> bool {
        self.connection_id == other.connection_id
            && self.secret == other.secret
            && self.account_id == other.account_id
            && self.kind == other.kind
    }
}

/// Credential acquisition failure, classified for [`ModelError`]. Codes
/// are the provider/registry raw codes (sanitized when mapped).
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum AuthError {
    /// No credential stored for this connection.
    #[error("no credential is stored for {connection_id}")]
    Unavailable { connection_id: String },
    /// The stored credential was rejected or cannot be refreshed.
    #[error("{message}")]
    Denied {
        connection_id: String,
        code: String,
        message: String,
    },
    /// Transient registry/network failure while refreshing.
    #[error("{message}")]
    Transient {
        connection_id: String,
        code: String,
        message: String,
    },
    #[error("cancelled")]
    Cancelled,
}

impl AuthError {
    pub fn into_model_error(self, resolved: &ResolvedModel) -> ModelError {
        let base = match self {
            AuthError::Unavailable { .. } => ModelError::with_code(
                Stop::AuthDenied,
                "credential_unavailable",
                "no credential is stored for this connection",
            ),
            AuthError::Denied { code, message, .. } => {
                ModelError::with_code(Stop::AuthDenied, code, message)
            }
            AuthError::Transient { code, message, .. } => {
                ModelError::with_code(Stop::Transient, code, message)
            }
            AuthError::Cancelled => ModelError::new(Stop::Cancelled),
        };
        base.with_provider(resolved.provider.clone())
            .with_connection(resolved.connection_id.clone())
    }
}

/// Fetches (and, in production, refreshes) the credential for exactly
/// one connection. Async because refresh and storage touch disk/network
/// (Phase 4C). Implementations must honour `cancel` promptly and must
/// never substitute a credential from another connection.
pub trait CredentialSource: Send + Sync {
    fn credential<'a>(
        &'a self,
        connection_id: &'a str,
        cancel: CancelToken,
    ) -> Pending<'a, Result<Credential, AuthError>>;
}

/// Fixed credentials for embedded hosts and tests: one credential per
/// connection id, no lookup elsewhere, no ambient fallback.
pub struct StaticCredentialSource {
    entries: Vec<(String, Credential)>,
    denied: Vec<(String, AuthError)>,
}

impl StaticCredentialSource {
    pub fn new() -> StaticCredentialSource {
        StaticCredentialSource {
            entries: Vec::new(),
            denied: Vec::new(),
        }
    }

    pub fn with_credential(
        mut self,
        connection_id: impl Into<String>,
        credential: Credential,
    ) -> StaticCredentialSource {
        self.entries.push((connection_id.into(), credential));
        self
    }

    pub fn with_denial(
        mut self,
        connection_id: impl Into<String>,
        error: AuthError,
    ) -> StaticCredentialSource {
        self.denied.push((connection_id.into(), error));
        self
    }
}

impl Default for StaticCredentialSource {
    fn default() -> StaticCredentialSource {
        StaticCredentialSource::new()
    }
}

impl CredentialSource for StaticCredentialSource {
    fn credential<'a>(
        &'a self,
        connection_id: &'a str,
        cancel: CancelToken,
    ) -> Pending<'a, Result<Credential, AuthError>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(AuthError::Cancelled);
            }
            if let Some((_, error)) = self.denied.iter().find(|(id, _)| id == connection_id) {
                return Err(error.clone());
            }
            self.entries
                .iter()
                .find(|(id, _)| id == connection_id)
                .map(|(_, credential)| credential.clone())
                .ok_or_else(|| AuthError::Unavailable {
                    connection_id: connection_id.to_string(),
                })
        })
    }
}

// ---------------------------------------------------------------------------
// Framed decoding (implemented per provider in Phase 4B).
// ---------------------------------------------------------------------------

/// How a request carries its credential.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestAuth {
    /// `authorization: Bearer KEY`
    Bearer,
    /// The bare key in the named header.
    Header(String),
    /// No credential, for a server that needs none.
    None,
}

impl RequestAuth {
    /// The header that carries `secret`, if any.
    pub(crate) fn header(&self, secret: &str) -> Option<(String, String)> {
        match self {
            RequestAuth::Bearer => Some(("authorization".to_string(), format!("Bearer {secret}"))),
            RequestAuth::Header(name) => Some((name.clone(), secret.to_string())),
            RequestAuth::None => None,
        }
    }
}

/// Serialize a finished request body.
pub(crate) fn encode_json(
    body: serde_json::Map<String, serde_json::Value>,
) -> Result<Vec<u8>, ModelError> {
    serde_json::to_vec(&serde_json::Value::Object(body)).map_err(|_| {
        ModelError::with_code(
            Stop::Failed,
            "encode_failed",
            "request could not be encoded as JSON",
        )
    })
}

/// An encoded provider request: the route to post to, extra headers
/// (never including the credential: the client adds it as `auth` says),
/// and the exact body bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct EncodedRequest {
    pub route: String,
    pub headers: Vec<(String, String)>,
    pub auth: RequestAuth,
    pub body: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SessionUpdate {
    /// Frame incomplete; more bytes are needed.
    Pending,
    Completed(Reply),
    Stopped(ModelError),
}

impl From<Result<Reply, ModelError>> for SessionUpdate {
    fn from(end: Result<Reply, ModelError>) -> SessionUpdate {
        match end {
            Ok(reply) => SessionUpdate::Completed(reply),
            Err(error) => SessionUpdate::Stopped(error),
        }
    }
}

/// The provider closed the stream before completing the reply: transient, so
/// retryable against the same address.
pub(crate) fn early_eof() -> ModelError {
    ModelError::with_code(
        Stop::Transient,
        "early_eof",
        "provider stream ended before a complete response",
    )
}

/// Incremental decoder for one attempt. Bytes arrive in arbitrary chunk
/// splits; the session buffers partial frames itself and emits
/// [`Preview`]s as text/tool fragments become whole.
pub trait DecodeSession: Send {
    fn push(&mut self, chunk: &[u8], emit: &dyn Fn(Preview)) -> SessionUpdate;

    /// The transport ended: flush what is buffered and decide how the
    /// attempt went. By default nothing more can complete it, so it is a
    /// transient `early_eof` failure.
    fn finish(&mut self) -> Result<Reply, ModelError> {
        Err(early_eof())
    }

    /// A non-2xx HTTP response: map status + bounded body to a typed
    /// error. The default mapping preserves limit codes (so plan limits
    /// classify as [`Stop::Limit`] and are never retried or rerouted)
    /// and keeps the raw provider code whenever it is in the known
    /// safe set. The raw body text itself is never exposed.
    fn http_error(&mut self, status: u16, body: &[u8]) -> ModelError {
        default_http_error(status, body)
    }
}

/// Per-provider codec: encodes a core [`Request`] for one resolved
/// model and opens a fresh [`DecodeSession`] per attempt. Encoding is
/// fallible: a schema or input the provider cannot represent must fail
/// the attempt *before* anything is sent — silently dropping or
/// rewriting tool definitions would change what the model sees.
pub trait ProviderDecoder: Send + Sync {
    fn encode(&self, resolved: &ResolvedModel, req: &Request)
    -> Result<EncodedRequest, ModelError>;
    fn session(&self, resolved: &ResolvedModel) -> Box<dyn DecodeSession>;
}

/// Default HTTP-status mapping shared by decoders that do not parse a
/// provider error body (Phase 4B's OpenAI decoder refines the code from
/// the structured payload and delegates the classification here).
pub fn default_http_error(status: u16, body: &[u8]) -> ModelError {
    let text = String::from_utf8_lossy(body);
    let limit_codes = [
        "insufficient_quota",
        "usage_limit",
        "plan_limit",
        "limit_reached",
        "credit_balance_exhausted",
    ];
    let limit_code = limit_codes.iter().find(|code| text.contains(**code));
    let stop = if status == 401 || status == 403 {
        Stop::AuthDenied
    } else if status == 429 {
        if limit_code.is_some() {
            Stop::Limit
        } else {
            Stop::Transient
        }
    } else if status == 408 || status == 425 || (500..600).contains(&status) {
        Stop::Transient
    } else {
        Stop::Failed
    };
    let code = limit_code
        .map(|code| code.to_string())
        .unwrap_or_else(|| format!("http_{status}"));
    // The body is inspected only to classify known limit codes. Its raw
    // text is never copied into the error: a provider error body can
    // echo request data, and diagnostics must not leak it (or anything
    // resembling a credential) into faults, DTOs or logs.
    ModelError::with_code(
        stop,
        code,
        format!("provider request failed with HTTP {status}"),
    )
    .with_http_status(status)
}

// ---------------------------------------------------------------------------
// The shared client.
// ---------------------------------------------------------------------------

/// Bounds the non-2xx body prefix retained for error mapping: provider
/// error bodies are small, and a hostile/looping stream must not grow
/// memory without limit.
const MAX_ERROR_BODY: usize = 64 * 1024;

/// The delay a failed response asked for. Read here, after the decoder has
/// classified the body, so it covers every API the client speaks.
fn requested_delay(headers: &[(String, String)]) -> Option<std::time::Duration> {
    let header = |wanted: &str| {
        headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(wanted))
            .map(|(_, value)| value.as_str())
    };
    crate::agent::model_retry::server_delay(
        header("retry-after-ms"),
        header("retry-after"),
        std::time::SystemTime::now(),
    )
}

fn stamp(mut error: ModelError, resolved: &ResolvedModel) -> ModelError {
    if error.provider.is_none() {
        error.provider = Some(resolved.provider.as_str().into());
    }
    if error.connection.is_none() {
        error.connection = Some(resolved.connection_id.as_str().into());
    }
    error
}

/// Metadata-only trace of one provider request attempt. Owns a span that
/// becomes the parent of all work inside the attempt; on drop it records the
/// outcome/usage and emits `provider.request.finished`. It carries route and
/// typed outcome metadata only: never request content, messages, bodies,
/// credentials, endpoints or raw errors.
pub(super) struct RequestTrace {
    pub(super) span: tracing::Span,
    started: Instant,
    provider: String,
    connection: String,
    model: String,
    mode: &'static str,
    outcome: &'static str,
    stop: &'static str,
    http_status: Option<u16>,
    calls: Option<usize>,
    usage: Option<crate::contracts::Usage>,
}

impl RequestTrace {
    pub(super) fn begin(
        provider: &str,
        connection: &str,
        model: &str,
        mode: &'static str,
    ) -> RequestTrace {
        let span = tracing::debug_span!(
            target: "mote::providers",
            "provider.request",
            provider = %provider,
            connection = %connection,
            model = %model,
            mode = mode,
            outcome = Empty,
            stop = Empty,
            http_status = Empty,
            calls = Empty,
            input_tokens = Empty,
            output_tokens = Empty,
            cached_tokens = Empty,
            reasoning_tokens = Empty,
            elapsed_ms = Empty
        );
        RequestTrace {
            span,
            started: Instant::now(),
            provider: provider.to_string(),
            connection: connection.to_string(),
            model: model.to_string(),
            mode,
            outcome: "incomplete",
            stop: "",
            http_status: None,
            calls: None,
            usage: None,
        }
    }

    pub(super) fn succeed(&mut self, reply: &crate::contracts::Reply) {
        self.outcome = "ok";
        self.stop = "";
        self.calls = Some(reply.calls.len());
        self.usage = reply.usage.clone();
    }

    pub(super) fn fail(&mut self, error: &ModelError) {
        self.outcome = if error.is_cancelled() {
            "cancelled"
        } else {
            "error"
        };
        self.stop = error.stop.category();
        self.http_status = error.http_status;
    }
}

impl Drop for RequestTrace {
    fn drop(&mut self) {
        let elapsed_ms = self.started.elapsed().as_millis() as u64;
        self.span.record("outcome", self.outcome);
        self.span.record("stop", self.stop);
        self.span.record("http_status", self.http_status);
        self.span.record("calls", self.calls);
        self.span.record("elapsed_ms", elapsed_ms);
        if let Some(usage) = &self.usage {
            self.span.record("input_tokens", usage.input_tokens);
            self.span.record("output_tokens", usage.output_tokens);
            self.span.record("cached_tokens", usage.cached_tokens);
            self.span.record("reasoning_tokens", usage.reasoning_tokens);
        }
        if self.mode == "direct" && self.outcome == "error" {
            tracing::warn!(
                name: "provider.request.finished",
                target: "mote::providers",
                parent: &self.span,
                provider = %self.provider,
                connection = %self.connection,
                model = %self.model,
                mode = self.mode,
                outcome = self.outcome,
                stop = self.stop,
                http_status = self.http_status,
                calls = self.calls,
                elapsed_ms = elapsed_ms
            );
        } else {
            tracing::debug!(
                name: "provider.request.finished",
                target: "mote::providers",
                parent: &self.span,
                provider = %self.provider,
                connection = %self.connection,
                model = %self.model,
                mode = self.mode,
                outcome = self.outcome,
                stop = self.stop,
                http_status = self.http_status,
                calls = self.calls,
                elapsed_ms = elapsed_ms
            );
        }
    }
}

/// Shared injected provider client: one implementation behind both core
/// traits, parameterized by alias catalog, credential source, transport
/// and provider decoder. Fully offline-testable; production wiring is
/// assembled in Phase 4E (reqwest transport) and 4C (siwc credentials).
pub struct ProviderClient {
    catalog: Arc<dyn AliasResolver>,
    credentials: Arc<dyn CredentialSource>,
    transport: Arc<dyn Transport>,
    decoder: Arc<dyn ProviderDecoder>,
    preview: Arc<dyn Fn(Preview) + Send + Sync>,
}

impl ProviderClient {
    pub fn new(
        catalog: Arc<dyn AliasResolver>,
        credentials: Arc<dyn CredentialSource>,
        transport: Arc<dyn Transport>,
        decoder: Arc<dyn ProviderDecoder>,
    ) -> ProviderClient {
        ProviderClient {
            catalog,
            credentials,
            transport,
            decoder,
            preview: Arc::new(|_| {}),
        }
    }

    /// Preview sink for direct requests (turn steps receive previews
    /// through [`Model::attempt`]). Builder-style; call before sharing.
    pub fn with_preview_sink(
        mut self,
        preview: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> ProviderClient {
        self.preview = preview;
        self
    }

    /// Resolve a turn step's immutable address: the exact
    /// (connection, model) pair in the catalog. One account may serve
    /// several models, so the model is part of the lookup; an unknown
    /// pair is a hard failure — never a neighbouring model or a
    /// different connection.
    fn resolve_step(&self, req: &Request) -> Result<ResolvedModel, ModelError> {
        self.catalog.by_address(&req.connection, &req.model)
    }

    async fn run(
        &self,
        resolved: &ResolvedModel,
        req: &Request,
        cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
        mode: &'static str,
    ) -> Result<Reply, ModelError> {
        let mut trace = RequestTrace::begin(
            &resolved.provider,
            &resolved.connection_id,
            &resolved.model_id,
            mode,
        );
        let result = self
            .run_request(resolved, req, cancel, emit)
            .instrument(trace.span.clone())
            .await;
        match &result {
            Ok(reply) => trace.succeed(reply),
            Err(error) => trace.fail(error),
        }
        result
    }

    async fn run_request(
        &self,
        resolved: &ResolvedModel,
        req: &Request,
        cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Result<Reply, ModelError> {
        if cancel.is_cancelled() {
            return Err(ModelError::new(Stop::Cancelled));
        }
        let credential = {
            let fetch = self
                .credentials
                .credential(&resolved.connection_id, cancel.clone());
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ModelError::new(Stop::Cancelled)),
                result = fetch => result.map_err(|e| e.into_model_error(resolved))?,
            }
        };
        // The credential must belong to this connection and match the
        // account kind the connection resolves to. A source returning
        // another connection's credential (or an API key where a
        // subscription token is required, or vice versa) must never
        // reach the transport: the wrong credential could bill the
        // wrong account.
        if credential.connection_id() != resolved.connection_id {
            return Err(stamp(
                ModelError::with_code(
                    Stop::AuthDenied,
                    "credential_connection_mismatch",
                    "credential source returned a credential for a different connection",
                ),
                resolved,
            ));
        }
        let kind_matches = credential.kind() == &resolved.kind
            && (resolved.kind != ConnectionKind::ChatGptSubscription
                || credential.account_id().is_some());
        if !kind_matches {
            return Err(stamp(
                ModelError::with_code(
                    Stop::AuthDenied,
                    "credential_kind_mismatch",
                    "credential kind does not match the resolved connection kind",
                ),
                resolved,
            ));
        }
        let encoded = self
            .decoder
            .encode(resolved, req)
            .map_err(|e| stamp(e, resolved))?;
        let mut headers = encoded.headers;
        headers.extend(encoded.auth.header(credential.secret()));
        // Subscription credentials authenticate with the bearer token
        // only. The siwc `AccountId` bound to a stored credential is a
        // *local random* identifier for the installed account — it is
        // never sent to the public API as an account header (or any
        // other header).
        let send = self.transport.send(TransportRequest {
            connection_id: resolved.connection_id.clone(),
            route: encoded.route,
            headers,
            body: encoded.body,
            cancel: cancel.clone(),
        });
        // One wait serves the send and the whole response: every arm that
        // takes it returns.
        let cancelled = cancel.cancelled();
        tokio::pin!(cancelled);
        let mut response = tokio::select! {
            biased;
            _ = &mut cancelled => return Err(ModelError::new(Stop::Cancelled)),
            result = send => result.map_err(|e| stamp(e.into_model_error(), resolved))?,
        };
        let mut session = self.decoder.session(resolved);

        if !(200..300).contains(&response.status) {
            let status = response.status;
            let mut body: Vec<u8> = Vec::new();
            // Stop once the prefix is full: the rest of the body is
            // never needed, and waiting for its end could wait forever.
            while body.len() < MAX_ERROR_BODY {
                tokio::select! {
                    biased;
                    _ = &mut cancelled => {
                        return Err(ModelError::new(Stop::Cancelled));
                    }
                    chunk = response.body.next() => match chunk {
                        Some(Ok(bytes)) => {
                            let take = (MAX_ERROR_BODY - body.len()).min(bytes.len());
                            body.extend_from_slice(&bytes[..take]);
                        }
                        Some(Err(error)) => {
                            return Err(stamp(error.into_model_error(), resolved));
                        }
                        None => break,
                    },
                }
            }
            let mut error = session.http_error(status, &body);
            error.retry_after = requested_delay(&response.headers);
            return Err(stamp(error, resolved));
        }

        let end = loop {
            tokio::select! {
                biased;
                _ = &mut cancelled => {
                    // Dropping `response` drops the body stream, which
                    // is what actually aborts an in-flight download.
                    return Err(ModelError::new(Stop::Cancelled));
                }
                chunk = response.body.next() => match chunk {
                    Some(Ok(bytes)) => match session.push(&bytes, &*emit) {
                        SessionUpdate::Pending => {}
                        SessionUpdate::Completed(reply) => break Ok(reply),
                        SessionUpdate::Stopped(error) => break Err(error),
                    },
                    Some(Err(error)) => break Err(error.into_model_error()),
                    None => break session.finish(),
                },
            }
        };
        let mut reply = end.map_err(|error| stamp(error, resolved))?;
        if reply.metadata.is_none() {
            reply.metadata = Some(Box::new(ProviderMetadata {
                provider: resolved.provider.clone(),
                model: resolved.model_id.clone(),
                connection: resolved.connection_id.clone(),
                response_id: None,
            }));
        }
        if reply.effort.is_none() && req.effort != Default::default() {
            reply.effort = Some(Box::new(req.effort.clone()));
        }
        Ok(reply)
    }
}

impl Model for ProviderClient {
    fn attempt(
        &self,
        req: Arc<Request>,
        cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        Box::pin(async move {
            let resolved = match self.resolve_step(&req) {
                Ok(resolved) => resolved,
                Err(error) => {
                    tracing::debug!(
                        name: "provider.resolve_failed",
                        target: "mote::providers",
                        mode = "loop",
                        connection = %req.connection,
                        model = %req.model,
                        stop = error.stop.category(),
                        http_status = error.http_status
                    );
                    return Err(error);
                }
            };
            self.run(&resolved, &req, cancel, emit, "loop").await
        })
    }
}

impl DirectModel for ProviderClient {
    fn request(&self, req: DirectRequest, cancel: CancelToken) -> Pending<'_, ResultOf<Reply>> {
        Box::pin(async move {
            // Direct requests resolve their alias exactly once, then run
            // the same address-bound attempt with no history/tools added.
            let alias = req.model.as_deref().unwrap_or("");
            let resolved = match self.catalog.resolve(alias) {
                Ok(resolved) => resolved,
                Err(error) => {
                    tracing::debug!(
                        name: "provider.resolve_failed",
                        target: "mote::providers",
                        mode = "direct",
                        connection = "",
                        model = %alias,
                        stop = error.stop.category(),
                        http_status = error.http_status
                    );
                    return Err(Fault::Model(error));
                }
            };
            let request = Request {
                effort: Default::default(),
                model: resolved.model_id.clone(),
                connection: resolved.connection_id.clone(),
                input: req.input,
                tools: req.tools,
                web_search: req.web_search,
            };
            match self
                .run(
                    &resolved,
                    &request,
                    cancel,
                    Arc::clone(&self.preview),
                    "direct",
                )
                .await
            {
                Ok(reply) => Ok(reply),
                Err(error) if error.is_cancelled() => Err(Fault::Cancelled),
                Err(error) => Err(Fault::Model(error)),
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Offline tests.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{Message, Model, Usage};
    use std::time::Duration;

    /// Newline-framed fake codec: one frame per line, buffered across
    /// arbitrary chunk splits. `ERR:<code>` frames stop with a failed
    /// error carrying that code.
    struct FakeSession {
        buf: Vec<u8>,
    }

    impl DecodeSession for FakeSession {
        fn push(&mut self, chunk: &[u8], emit: &dyn Fn(Preview)) -> SessionUpdate {
            self.buf.extend_from_slice(chunk);
            let Some(at) = self.buf.iter().position(|b| *b == b'\n') else {
                return SessionUpdate::Pending;
            };
            let frame: Vec<u8> = self.buf.drain(..=at).collect();
            let frame = String::from_utf8_lossy(&frame);
            let frame = frame.trim_end_matches('\n').to_string();
            emit(Preview::Text(frame.clone()));
            if let Some(code) = frame.strip_prefix("ERR:") {
                SessionUpdate::Stopped(ModelError::with_code(
                    Stop::Failed,
                    code.to_string(),
                    "fake decoder stop",
                ))
            } else {
                SessionUpdate::Completed(Reply {
                    thinking: String::new(),
                    sources: Vec::new(),
                    effort: None,
                    replay: None,
                    text: frame,
                    calls: vec![],
                    usage: Some(Usage {
                        input_tokens: Some(11),
                        output_tokens: Some(7),
                        total_tokens: Some(18),
                        reasoning_tokens: None,
                        cached_tokens: Some(3),
                    }),
                    metadata: None,
                })
            }
        }
        // finish() keeps the trait default: a pending buffer at EOF is
        // an early EOF.
    }

    struct FakeDecoder;

    impl ProviderDecoder for FakeDecoder {
        fn encode(
            &self,
            _resolved: &ResolvedModel,
            _req: &Request,
        ) -> Result<EncodedRequest, ModelError> {
            Ok(EncodedRequest {
                route: "/v1/responses".to_string(),
                headers: vec![("content-type".to_string(), "application/json".to_string())],
                auth: RequestAuth::Bearer,
                body: b"fake-request".to_vec(),
            })
        }

        fn session(&self, _resolved: &ResolvedModel) -> Box<dyn DecodeSession> {
            Box::new(FakeSession { buf: Vec::new() })
        }
    }

    fn resolved() -> ResolvedModel {
        ResolvedModel {
            effort_support: Default::default(),
            alias: "fast".to_string(),
            model_id: "gpt-fake".to_string(),
            connection_id: "conn-1".to_string(),
            kind: ConnectionKind::ApiKey,
            provider: "fake".to_string(),
            limits: Limits {
                window: 1000,
                reserve: 100,
                framing: 10,
            },
        }
    }

    fn step_request() -> Request {
        Request {
            web_search: false,
            effort: Default::default(),
            model: "gpt-fake".to_string(),
            connection: "conn-1".to_string(),
            input: vec![Message::Instruction("hi".to_string())],
            tools: vec![],
        }
    }

    fn make_client(
        transport: Arc<FixtureTransport>,
        credentials: StaticCredentialSource,
    ) -> (ProviderClient, Arc<StaticCatalog>) {
        let catalog = Arc::new(StaticCatalog::new(vec![resolved()]));
        let client = ProviderClient::new(
            catalog.clone(),
            Arc::new(credentials),
            transport,
            Arc::new(FakeDecoder),
        );
        (client, catalog)
    }

    fn key_credentials() -> StaticCredentialSource {
        StaticCredentialSource::new()
            .with_credential("conn-1", Credential::api_key("conn-1", "sk-test-secret"))
    }

    pub(super) struct PreviewCapture {
        pub(super) seen: Arc<Mutex<Vec<Preview>>>,
        pub(super) emit: Arc<dyn Fn(Preview) + Send + Sync>,
    }

    impl PreviewCapture {
        pub(super) fn new() -> Self {
            let seen = Arc::new(Mutex::new(Vec::new()));
            let emit = {
                let seen = Arc::clone(&seen);
                Arc::new(move |preview| seen.lock().unwrap().push(preview))
            };
            Self { seen, emit }
        }
    }

    #[tokio::test]
    async fn completed_reply_carries_the_request_effort() {
        let transport = Arc::new(FixtureTransport::new());
        transport.expect(ExpectedRequest::chunks(
            "conn-1",
            "/v1/responses",
            b"fake-request",
            200,
            &[b"ok\n"],
        ));
        let (client, _catalog) = make_client(transport.clone(), key_credentials());
        let PreviewCapture {
            seen: _previews,
            emit,
        } = PreviewCapture::new();
        let mut request = step_request();
        request.effort = crate::providers::effort::ResolvedEffort {
            requested: crate::providers::effort::EffortChoice::Level(
                crate::providers::effort::EffortLevel::High,
            ),
            effective: Some(crate::providers::effort::EffortLevel::High),
            native: crate::providers::effort::NativeEffort::Level(
                crate::providers::effort::EffortLevel::High,
            ),
            output_reserve: 0,
            adjustment: None,
        };
        let expected = request.effort.clone();
        let reply = client
            .attempt(Arc::new(request), CancelToken::new(), emit)
            .await
            .expect("completes");
        assert_eq!(reply.effort.as_deref(), Some(&expected));
    }

    #[tokio::test]
    async fn split_chunks_complete_and_stamp_metadata_without_leaking_secret() {
        let transport = Arc::new(FixtureTransport::new());
        transport.expect(ExpectedRequest::chunks(
            "conn-1",
            "/v1/responses",
            b"fake-request",
            200,
            &[b"hel", b"lo\n"],
        ));
        let (client, catalog) = make_client(transport.clone(), key_credentials());
        let PreviewCapture {
            seen: previews,
            emit,
        } = PreviewCapture::new();

        let reply = client
            .attempt(Arc::new(step_request()), CancelToken::new(), emit)
            .await
            .expect("split frame completes");
        assert_eq!(reply.text, "hello");
        assert_eq!(reply.usage.as_ref().unwrap().total_tokens, Some(18));
        let metadata = reply.metadata.expect("client stamps metadata");
        assert_eq!(metadata.provider, "fake");
        assert_eq!(metadata.model, "gpt-fake");
        assert_eq!(metadata.connection, "conn-1");
        assert_eq!(metadata.response_id, None);
        assert_eq!(
            *previews.lock().unwrap(),
            vec![Preview::Text("hello".to_string())]
        );

        let seen = transport.seen();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].header_names.iter().any(|n| n == "authorization"));
        assert!(
            !format!("{:?}", seen).contains("sk-test-secret"),
            "fixture records must never retain credential values"
        );
        // The step address was bound once, by connection.
        assert_eq!(catalog.alias_resolves(), 0);
        assert_eq!(catalog.address_lookups(), 1);
        transport.check().expect("fixture satisfied");
    }

    /// A compatible chat server that closes after its finish reason,
    /// without `[DONE]`.
    struct ChatAtEofDecoder;

    impl ProviderDecoder for ChatAtEofDecoder {
        fn encode(
            &self,
            resolved: &ResolvedModel,
            req: &Request,
        ) -> Result<EncodedRequest, ModelError> {
            FakeDecoder.encode(resolved, req)
        }

        fn session(&self, resolved: &ResolvedModel) -> Box<dyn DecodeSession> {
            Box::new(chat_completions::ChatSession::new(
                resolved,
                chat_completions::Dialect::Compatible,
            ))
        }
    }

    #[tokio::test]
    async fn a_reply_completed_by_the_end_of_the_stream_is_stamped_like_any_other() {
        let transport = Arc::new(FixtureTransport::new());
        transport.expect(ExpectedRequest::chunks(
            "conn-1",
            "/v1/responses",
            b"fake-request",
            200,
            &[b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\n"],
        ));
        let catalog = Arc::new(StaticCatalog::new(vec![resolved()]));
        let client = ProviderClient::new(
            catalog,
            Arc::new(key_credentials()),
            transport.clone(),
            Arc::new(ChatAtEofDecoder),
        );
        let mut request = step_request();
        request.effort.requested = crate::providers::effort::EffortChoice::Level(
            crate::providers::effort::EffortLevel::High,
        );
        let expected = request.effort.clone();
        let emit = PreviewCapture::new().emit;
        let reply = client
            .attempt(Arc::new(request), CancelToken::new(), emit)
            .await
            .expect("the finish reason completes it");
        assert_eq!(reply.text, "hi");
        assert_eq!(reply.effort.as_deref(), Some(&expected));
        assert!(reply.metadata.is_some());
        transport.check().expect("fixture satisfied");
    }

    #[tokio::test]
    async fn early_eof_is_transient_and_retryable() {
        let transport = Arc::new(FixtureTransport::new());
        transport.expect(ExpectedRequest::chunks(
            "conn-1",
            "/v1/responses",
            b"fake-request",
            200,
            &[b"partial"],
        ));
        let (client, _) = make_client(transport.clone(), key_credentials());
        let emit = PreviewCapture::new().emit;

        let error = client
            .attempt(Arc::new(step_request()), CancelToken::new(), emit)
            .await
            .expect_err("mid-frame EOF must fail");
        assert!(error.is_transient(), "early EOF retries: {error:?}");
        assert_eq!(error.code.as_deref(), Some("early_eof"));
        assert_eq!(error.connection.as_deref(), Some("conn-1"));
        transport.check().expect("fixture satisfied");
    }

    #[tokio::test]
    async fn a_response_of_many_chunks_waits_for_cancellation_once() {
        let mut chunks: Vec<&[u8]> = vec![b"x"; 50];
        chunks.push(b"\n");
        for status in [200, 500] {
            let transport = Arc::new(FixtureTransport::new());
            transport.expect(ExpectedRequest::chunks(
                "conn-1",
                "/v1/responses",
                b"fake-request",
                status,
                &chunks,
            ));
            let (client, _) = make_client(transport.clone(), key_credentials());
            let emit = PreviewCapture::new().emit;
            let cancel = CancelToken::new();

            let outcome = client
                .attempt(Arc::new(step_request()), cancel.clone(), emit)
                .await;

            assert_eq!(outcome.is_ok(), status == 200);
            // One for the response and one the transport keeps for the
            // body, however many chunks arrive.
            assert_eq!(cancel.waits(), 2, "status {status}");
        }
    }

    /// Cancellation wins over a chunk that is ready at the same time.
    #[tokio::test]
    async fn cancel_beats_a_ready_chunk() {
        // The chunk after the cancelling one completes the reply. A choice
        // without priority would take it about every other time, so one run
        // proves little.
        for _ in 0..64 {
            let transport = Arc::new(FixtureTransport::new());
            transport.expect(ExpectedRequest::chunks(
                "conn-1",
                "/v1/responses",
                b"fake-request",
                200,
                &[b"x", b"\n"],
            ));
            let cancel = CancelToken::new();
            let decoder = Arc::new(CancellingDecoder(cancel.clone()));
            let client = ProviderClient::new(
                Arc::new(StaticCatalog::new(vec![resolved()])),
                Arc::new(key_credentials()),
                transport,
                decoder,
            );
            let PreviewCapture {
                seen: previews,
                emit,
            } = PreviewCapture::new();

            let error = client
                .attempt(Arc::new(step_request()), cancel, emit)
                .await
                .expect_err("cancelled after the first chunk");

            assert!(error.is_cancelled(), "{error:?}");
            assert!(
                previews.lock().unwrap().is_empty(),
                "no later chunk is read"
            );
        }
    }

    /// Cancels the token as it takes the first chunk.
    struct CancellingDecoder(CancelToken);

    impl ProviderDecoder for CancellingDecoder {
        fn encode(
            &self,
            resolved: &ResolvedModel,
            req: &Request,
        ) -> Result<EncodedRequest, ModelError> {
            FakeDecoder.encode(resolved, req)
        }

        fn session(&self, _resolved: &ResolvedModel) -> Box<dyn DecodeSession> {
            Box::new(CancellingSession(
                self.0.clone(),
                FakeSession { buf: Vec::new() },
            ))
        }
    }

    struct CancellingSession(CancelToken, FakeSession);

    impl DecodeSession for CancellingSession {
        fn push(&mut self, chunk: &[u8], emit: &dyn Fn(Preview)) -> SessionUpdate {
            self.0.cancel();
            self.1.push(chunk, emit)
        }
    }

    #[tokio::test]
    async fn held_stream_ends_only_when_cancel_fires() {
        let transport = Arc::new(FixtureTransport::new());
        transport.expect(ExpectedRequest::held(
            "conn-1",
            "/v1/responses",
            b"fake-request",
        ));
        let (client, _) = make_client(transport.clone(), key_credentials());
        let emit = PreviewCapture::new().emit;
        let cancel = CancelToken::new();

        let client = Arc::new(client);
        let task_cancel = cancel.clone();
        let handle = tokio::spawn(async move {
            client
                .attempt(Arc::new(step_request()), task_cancel, emit)
                .await
        });
        // Wait until the request is actually in flight, then prove the
        // attempt alone does not finish it.
        tokio::time::timeout(Duration::from_secs(10), async {
            while transport.seen().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("request is sent");
        assert_eq!(transport.seen().len(), 1);
        assert!(!handle.is_finished(), "held stream must stay pending");

        cancel.cancel();
        let error = handle
            .await
            .expect("task joins")
            .expect_err("cancelled attempt");
        assert!(error.is_cancelled(), "{error:?}");
        // The dropped stream released its outstanding slot.
        transport
            .check()
            .expect("held stream accounted after cancel");
    }

    #[tokio::test]
    async fn error_body_read_stops_once_the_prefix_is_full() {
        let transport = Arc::new(FixtureTransport::new());
        transport.expect(ExpectedRequest {
            connection_id: "conn-1".to_string(),
            route: "/v1/responses".to_string(),
            body: b"fake-request".to_vec(),
            response: FixtureResponse::HeldAfter {
                status: 429,
                headers: vec![("retry-after".to_string(), "12".to_string())],
                chunks: vec![vec![b'x'; MAX_ERROR_BODY]],
            },
        });
        let (client, _) = make_client(transport.clone(), key_credentials());
        let emit = PreviewCapture::new().emit;

        let error = tokio::time::timeout(
            Duration::from_secs(10),
            client.attempt(Arc::new(step_request()), CancelToken::new(), emit),
        )
        .await
        .expect("a full error prefix ends the read while the body stays pending")
        .expect_err("a 429 fails the attempt");
        assert_eq!(error.http_status, Some(429));
        assert_eq!(error.retry_after, Some(Duration::from_secs(12)));
        transport
            .check()
            .expect("the unfinished error body was dropped");
    }

    #[tokio::test]
    async fn cancel_while_error_body_is_pending_below_the_limit() {
        let transport = Arc::new(FixtureTransport::new());
        transport.expect(ExpectedRequest {
            connection_id: "conn-1".to_string(),
            route: "/v1/responses".to_string(),
            body: b"fake-request".to_vec(),
            response: FixtureResponse::HeldAfter {
                status: 500,
                headers: Vec::new(),
                chunks: vec![b"partial error".to_vec()],
            },
        });
        let (client, _) = make_client(transport.clone(), key_credentials());
        let emit = PreviewCapture::new().emit;
        let cancel = CancelToken::new();

        let client = Arc::new(client);
        let task_cancel = cancel.clone();
        let handle = tokio::spawn(async move {
            client
                .attempt(Arc::new(step_request()), task_cancel, emit)
                .await
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            while transport.seen().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("request is sent");
        assert!(
            !handle.is_finished(),
            "pending error body must stay pending"
        );

        cancel.cancel();
        let error = tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("cancel ends the read")
            .expect("task joins")
            .expect_err("cancelled attempt");
        assert!(error.is_cancelled(), "{error:?}");
        transport
            .check()
            .expect("held error body accounted after cancel");
    }

    #[tokio::test]
    async fn credential_denial_never_touches_transport_and_never_falls_back() {
        let transport = Arc::new(FixtureTransport::new());
        let credentials = StaticCredentialSource::new().with_denial(
            "conn-1",
            AuthError::Denied {
                connection_id: "conn-1".to_string(),
                code: "invalid_api_key".to_string(),
                message: "rejected".to_string(),
            },
        );
        let (client, _) = make_client(transport.clone(), credentials);
        let emit = PreviewCapture::new().emit;

        let error = client
            .attempt(Arc::new(step_request()), CancelToken::new(), emit)
            .await
            .expect_err("denied credential fails the attempt");
        assert_eq!(error.stop, Stop::AuthDenied);
        assert_eq!(error.code.as_deref(), Some("invalid_api_key"));
        assert!(!error.is_transient());
        assert!(transport.seen().is_empty(), "no request may be sent");
        transport
            .check()
            .expect("no transport expectation was queued");
    }

    #[tokio::test]
    async fn http_429_limit_code_classifies_as_limit_not_transient() {
        let transport = Arc::new(FixtureTransport::new());
        transport.expect(ExpectedRequest::chunks(
            "conn-1",
            "/v1/responses",
            b"fake-request",
            429,
            &[b"usage_limit exceeded sk-secret-xyz"],
        ));
        let (client, _) = make_client(transport.clone(), key_credentials());
        let emit = PreviewCapture::new().emit;

        let error = client
            .attempt(Arc::new(step_request()), CancelToken::new(), emit)
            .await
            .expect_err("429 limit fails the attempt");
        assert_eq!(error.stop, Stop::Limit);
        assert_eq!(error.code.as_deref(), Some("usage_limit"));
        assert_eq!(error.http_status, Some(429));
        assert!(!error.is_transient(), "limits are never retried");
        assert!(
            !format!("{error:?}").contains("sk-secret-xyz"),
            "raw HTTP body text must never reach the error: {error:?}"
        );
        transport.check().expect("fixture satisfied");
    }

    #[tokio::test]
    async fn the_requested_delay_reaches_the_error() {
        for (name, value, expected) in [
            ("retry-after", "12", Some(Duration::from_secs(12))),
            ("retry-after-ms", "250", Some(Duration::from_millis(250))),
            ("retry-after", "later", None),
        ] {
            let transport = Arc::new(FixtureTransport::new());
            transport.expect(ExpectedRequest {
                connection_id: "conn-1".to_string(),
                route: "/v1/responses".to_string(),
                body: b"fake-request".to_vec(),
                response: FixtureResponse::Refused {
                    status: 429,
                    headers: vec![(name.to_string(), value.to_string())],
                },
            });
            let (client, _) = make_client(transport.clone(), key_credentials());
            let emit = PreviewCapture::new().emit;
            let error = client
                .attempt(Arc::new(step_request()), CancelToken::new(), emit)
                .await
                .expect_err("a 429 fails the attempt");
            assert_eq!(error.stop, Stop::Transient);
            assert_eq!(error.retry_after, expected, "{name}: {value}");
            transport.check().expect("fixture satisfied");
        }
    }

    #[tokio::test]
    async fn unknown_address_fails_without_sending() {
        let transport = Arc::new(FixtureTransport::new());
        let (client, _) = make_client(transport.clone(), key_credentials());
        let emit = PreviewCapture::new().emit;

        let mut wrong_connection = step_request();
        wrong_connection.connection = "conn-9".to_string();
        let error = client
            .attempt(Arc::new(wrong_connection), CancelToken::new(), emit.clone())
            .await
            .expect_err("unknown connection fails");
        assert_eq!(error.code.as_deref(), Some("unknown_address"));

        let mut wrong_model = step_request();
        wrong_model.model = "gpt-other".to_string();
        let error = client
            .attempt(Arc::new(wrong_model), CancelToken::new(), emit)
            .await
            .expect_err("address mismatch fails");
        assert_eq!(error.code.as_deref(), Some("unknown_address"));

        assert!(transport.seen().is_empty());
        transport.check().expect("nothing was sent");
    }

    #[tokio::test]
    async fn direct_request_resolves_alias_once_and_unknown_alias_is_strict() {
        let transport = Arc::new(FixtureTransport::new());
        transport.expect(ExpectedRequest::chunks(
            "conn-1",
            "/v1/responses",
            b"fake-request",
            200,
            &[b"direct\n"],
        ));
        let (client, catalog) = make_client(transport.clone(), key_credentials());

        let reply = client
            .request(
                DirectRequest {
                    web_search: false,
                    effort: None,
                    model: Some("fast".to_string()),
                    input: vec![Message::Instruction("q".to_string())],
                    tools: vec![],
                },
                CancelToken::new(),
            )
            .await
            .expect("direct request completes");
        assert_eq!(reply.text, "direct");
        assert_eq!(catalog.alias_resolves(), 1);
        assert_eq!(reply.metadata.expect("stamped").connection, "conn-1");

        let error = client
            .request(
                DirectRequest {
                    web_search: false,
                    effort: None,
                    model: Some("nope".to_string()),
                    input: vec![],
                    tools: vec![],
                },
                CancelToken::new(),
            )
            .await
            .expect_err("unknown alias fails");
        match error {
            Fault::Model(model) => {
                assert_eq!(model.code.as_deref(), Some("unknown_alias"));
            }
            other => panic!("expected Fault::Model, got {other:?}"),
        }
        assert_eq!(transport.seen().len(), 1, "unknown alias sent nothing");
        transport.check().expect("fixture satisfied");
    }

    #[tokio::test]
    async fn subscription_credential_sends_bearer_only_never_local_account_id() {
        let transport = Arc::new(FixtureTransport::new());
        transport.expect(ExpectedRequest::chunks(
            "conn-1",
            "/v1/responses",
            b"fake-request",
            200,
            &[b"ok\n"],
        ));
        let credentials = StaticCredentialSource::new().with_credential(
            "conn-1",
            Credential::subscription("conn-1", "sub-token", "acct-42"),
        );
        // The connection resolves to subscription kind, matching the
        // credential kind (the mismatch case is tested separately).
        let mut subscription_model = resolved();
        subscription_model.kind = ConnectionKind::ChatGptSubscription;
        let client = ProviderClient::new(
            Arc::new(StaticCatalog::new(vec![subscription_model])),
            Arc::new(credentials),
            transport.clone(),
            Arc::new(FakeDecoder),
        );
        let emit = PreviewCapture::new().emit;

        client
            .attempt(Arc::new(step_request()), CancelToken::new(), emit)
            .await
            .expect("subscription attempt completes");
        let seen = transport.seen();
        assert!(
            seen[0].header_names.iter().any(|n| n == "authorization"),
            "subscription sends the bearer credential: {:?}",
            seen[0].header_names
        );
        assert!(
            !seen[0]
                .header_names
                .iter()
                .any(|n| n == "chatgpt-account-id"),
            "the local siwc AccountId must never be sent as a header: {:?}",
            seen[0].header_names
        );
        assert!(!format!("{:?}", seen).contains("acct-42"));
        assert!(!format!("{:?}", seen).contains("sub-token"));
        transport.check().expect("fixture satisfied");
    }

    #[tokio::test]
    async fn fixture_transport_is_strict_in_both_directions() {
        // Unexpected request: fails the attempt and check().
        let transport = Arc::new(FixtureTransport::new());
        let (client, _) = make_client(transport.clone(), key_credentials());
        let emit = PreviewCapture::new().emit;
        let error = client
            .attempt(Arc::new(step_request()), CancelToken::new(), emit)
            .await
            .expect_err("unexpected request must fail");
        assert_eq!(error.code.as_deref(), Some("fixture_unexpected"));
        assert!(
            transport
                .check()
                .unwrap_err()
                .to_string()
                .contains("unexpected")
        );

        // Missing fixture: queued expectation never sent fails check().
        let transport = Arc::new(FixtureTransport::new());
        transport.expect(ExpectedRequest::held(
            "conn-1",
            "/v1/responses",
            b"fake-request",
        ));
        assert!(
            transport
                .check()
                .unwrap_err()
                .to_string()
                .contains("never sent")
        );

        // Mismatched body: fails the attempt and check().
        let transport = Arc::new(FixtureTransport::new());
        transport.expect(ExpectedRequest::held(
            "conn-1",
            "/v1/responses",
            b"other-body",
        ));
        let (client, _) = make_client(transport.clone(), key_credentials());
        let emit = PreviewCapture::new().emit;
        let error = client
            .attempt(Arc::new(step_request()), CancelToken::new(), emit)
            .await
            .expect_err("mismatched request must fail");
        assert_eq!(error.code.as_deref(), Some("fixture_mismatch"));
        assert!(
            transport
                .check()
                .unwrap_err()
                .to_string()
                .contains("mismatch")
        );
    }

    #[tokio::test]
    async fn multiple_models_on_one_connection_resolve_by_address() {
        let transport = Arc::new(FixtureTransport::new());
        transport.expect(ExpectedRequest::chunks(
            "conn-1",
            "/v1/responses",
            b"fake-request",
            200,
            &[b"second\n"],
        ));
        let second = ResolvedModel {
            effort_support: Default::default(),
            alias: "second".to_string(),
            model_id: "gpt-second".to_string(),
            ..resolved()
        };
        let catalog = Arc::new(StaticCatalog::new(vec![resolved(), second]));
        assert_eq!(
            catalog.by_address("conn-1", "gpt-second").unwrap().alias,
            "second"
        );
        assert_eq!(
            catalog.by_address("conn-1", "gpt-fake").unwrap().alias,
            "fast"
        );
        let client = ProviderClient::new(
            catalog,
            Arc::new(key_credentials()),
            transport.clone(),
            Arc::new(FakeDecoder),
        );
        let emit = PreviewCapture::new().emit;
        let mut req = step_request();
        req.model = "gpt-second".to_string();
        let reply = client
            .attempt(Arc::new(req), CancelToken::new(), emit)
            .await
            .expect("second model on the same connection completes");
        assert_eq!(reply.text, "second");
        assert_eq!(reply.metadata.expect("stamped").model, "gpt-second");
        transport.check().expect("fixture satisfied");
    }

    /// Credential source double returning a fixed credential regardless
    /// of the connection asked for — the misbehaving source the client
    /// must refuse.
    struct FixedSource(Credential);

    impl CredentialSource for FixedSource {
        fn credential<'a>(
            &'a self,
            _connection_id: &'a str,
            _cancel: CancelToken,
        ) -> Pending<'a, Result<Credential, AuthError>> {
            let credential = self.0.clone();
            Box::pin(async move { Ok(credential) })
        }
    }

    #[tokio::test]
    async fn credential_for_another_connection_never_reaches_transport() {
        let transport = Arc::new(FixtureTransport::new());
        let client = ProviderClient::new(
            Arc::new(StaticCatalog::new(vec![resolved()])),
            Arc::new(FixedSource(Credential::api_key("conn-9", "sk-other"))),
            transport.clone(),
            Arc::new(FakeDecoder),
        );
        let emit = PreviewCapture::new().emit;
        let error = client
            .attempt(Arc::new(step_request()), CancelToken::new(), emit)
            .await
            .expect_err("wrong-connection credential must fail");
        assert_eq!(error.stop, Stop::AuthDenied);
        assert_eq!(
            error.code.as_deref(),
            Some("credential_connection_mismatch")
        );
        assert!(!error.is_transient());
        assert!(transport.seen().is_empty(), "nothing may be sent or billed");
        transport.check().expect("nothing was sent");
    }

    #[tokio::test]
    async fn credential_of_wrong_kind_never_reaches_transport() {
        let transport = Arc::new(FixtureTransport::new());
        // Resolved connection is API-key kind; a subscription credential
        // for the same connection is still the wrong account kind.
        let client = ProviderClient::new(
            Arc::new(StaticCatalog::new(vec![resolved()])),
            Arc::new(FixedSource(Credential::subscription(
                "conn-1",
                "sub-token",
                "acct-1",
            ))),
            transport.clone(),
            Arc::new(FakeDecoder),
        );
        let emit = PreviewCapture::new().emit;
        let error = client
            .attempt(Arc::new(step_request()), CancelToken::new(), emit)
            .await
            .expect_err("wrong-kind credential must fail");
        assert_eq!(error.stop, Stop::AuthDenied);
        assert_eq!(error.code.as_deref(), Some("credential_kind_mismatch"));
        assert!(transport.seen().is_empty(), "nothing may be sent or billed");
        transport.check().expect("nothing was sent");
    }

    /// Decoder double whose encoding always fails, as a malformed tool
    /// schema would in a real adapter.
    struct BadEncodeDecoder;

    impl ProviderDecoder for BadEncodeDecoder {
        fn encode(
            &self,
            _resolved: &ResolvedModel,
            _req: &Request,
        ) -> Result<EncodedRequest, ModelError> {
            Err(ModelError::with_code(
                Stop::Failed,
                "unsupported_schema",
                "tool schema is not representable for this provider",
            ))
        }

        fn session(&self, _resolved: &ResolvedModel) -> Box<dyn DecodeSession> {
            Box::new(FakeSession { buf: Vec::new() })
        }
    }

    #[tokio::test]
    async fn encode_failure_sends_nothing() {
        let transport = Arc::new(FixtureTransport::new());
        let client = ProviderClient::new(
            Arc::new(StaticCatalog::new(vec![resolved()])),
            Arc::new(key_credentials()),
            transport.clone(),
            Arc::new(BadEncodeDecoder),
        );
        let emit = PreviewCapture::new().emit;
        let error = client
            .attempt(Arc::new(step_request()), CancelToken::new(), emit)
            .await
            .expect_err("unencodable request must fail");
        assert_eq!(error.code.as_deref(), Some("unsupported_schema"));
        assert_eq!(error.provider.as_deref(), Some("fake"));
        assert_eq!(error.connection.as_deref(), Some("conn-1"));
        assert!(transport.seen().is_empty());
        transport.check().expect("nothing was sent");
    }

    #[test]
    fn credential_debug_never_shows_secret() {
        let credential = Credential::api_key("conn-1", "sk-do-not-print");
        assert!(!format!("{credential:?}").contains("sk-do-not-print"));
        assert_eq!(credential.kind(), &ConnectionKind::ApiKey);
    }
}
