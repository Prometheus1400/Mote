//! Phase 7D: the OpenCode Go adapter.
//!
//! OpenCode Go is a subscription served through the OpenCode Console
//! gateway. The documented external-harness path authenticates with a
//! Console API key (`Authorization: Bearer oc_sk_...`) against the Go
//! base URL `https://opencode.ai/inference/go`; the pay-as-you-go base
//! URL is a different billing plan and is never used here (ADR 0067).
//!
//! This adapter chooses the direct Chat Completions wire format listed
//! for `deepseek-v4.1-flash`, against the exact Go endpoint
//! [`CHAT_COMPLETIONS_ENDPOINT`]. It implements the existing
//! [`ProviderDecoder`] / [`DecodeSession`] pair so the shared
//! [`crate::providers::ProviderClient`] and injected transport (including
//! [`crate::providers::FixtureTransport`]) are reused unchanged.
//!
//! Invariants owned here:
//!
//! * Only API-key connections are accepted; the documented Go flow for
//!   external harnesses is a Console API key, not an OAuth/device
//!   sign-in. The encoder rejects subscription-token connections before
//!   anything is sent.
//! * Every request carries the stable `x-opencode-session` header and
//!   an explicit `mote/<version>` User-Agent (the Go docs require both
//!   a per-conversation session identity and identification by the
//!   calling agent). Header values are validated before encoding.
//! * Request history is encoded as Chat Completions messages:
//!   instructions as one system message, user text, assistant text and
//!   `tool_calls` (preserving call IDs, names and raw argument strings),
//!   and tool outcomes keyed by the exact call ID. Function tools are
//!   top-level `{type: "function", function: {name, parameters}}`;
//!   invalid or duplicate schemas/names fail encoding before send.
//!   DeepSeek thinking mode is enabled by default and, whenever a
//!   request carries `tools`, requires every previous assistant turn's
//!   `reasoning_content` to be passed back or the API returns 400.
//!   Streamed `reasoning_content` is kept as opaque continuation data
//!   in `Reply.replay` (version 1, one `{"reasoning_content": ...}`
//!   payload item, bound to this provider, connection and model) and
//!   re-sent on every earlier assistant turn whose replay validates for
//!   the target. Reasoning is never shown as answer text.
//!   Effort maps from `request.effort.native`: `Boolean(false)` (off)
//!   sends `thinking: {type: "disabled"}`; `Level(x)` sends
//!   `thinking: {type: "enabled"}` with `reasoning_effort` `low`, `high`
//!   or `max` (minimal and low map to low; medium, high and xhigh map to
//!   high, per DeepSeek's documented aliases). When thinking is enabled,
//!   every emitted assistant turn without a valid replay for the target
//!   (old sessions, model switches, turns whose reply had no reasoning)
//!   gets `reasoning_content: ""`, following Pi's DeepSeek handling. Foreign,
//!   cross-model or malformed payload content is never copied into it.
//!   For `Omitted`, tool-bearing requests keep today's
//!   `thinking: disabled` unless the history is safe: at least one
//!   replayed assistant turn and every emitted assistant turn carries a
//!   valid replay for the target. Non-tool requests send no thinking
//!   field for `Omitted`; their streamed reasoning still counts toward
//!   usage. See
//!   `docs/research/opencode-go.md` for the evidence and the
//!   gateway-forwarding caveat.
//! * Streaming uses `stream_options.include_usage` and completes only
//!   on an explicit `[DONE]` after a valid `finish_reason`. Tool-call
//!   argument fragments are accumulated by their streamed index,
//!   cross-checked for stable IDs/names, and validated (ID, name,
//!   non-empty parseable JSON arguments, unique call IDs) before any
//!   call is released. Interruption, early EOF, malformed chunks,
//!   truncation, limits and failure events never release calls.
//! * Provider error messages are never copied into `ModelError`; only
//!   sanitized raw codes/types and typed stops are kept. Quota/balance
//!   failures map to [`Stop::Limit`]; an unavailable Go entitlement maps
//!   to [`Stop::AuthDenied`]; rate limits without a quota code stay
//!   transient.
//!
//! Billing caveat (from the Go docs): turning on **Use balance** on the
//! Go subscription page makes the provider fall back to the workspace's
//! pay-as-you-go balance after Go usage limits instead of blocking.
//! That fallback happens provider-side and cannot be prevented by this
//! adapter; keep Use balance off when Go-only billing is required (see
//! `docs/research/opencode-go.md`).
//!
//! Phase 7E wiring supplies the stable conversation session ID to
//! [`OpenCodeGoDecoder::new`], uses an API-key connection for the Go
//! subscription, and must allow this exact absolute route through the
//! production transport. Production credentials are never read by this
//! module.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::contracts::{
    Call, Definition, Entry, Message, ModelError, Preview, ProviderMetadata, ProviderReplay, Reply,
    Request, Stop, Usage,
};
use crate::effort::{EffortLevel, NativeEffort};
use crate::providers::{
    ConnectionKind, DecodeSession, EncodedRequest, ProviderDecoder, ResolvedModel, SessionUpdate,
    catalog::{OPENCODE_GO_CONNECTION_ID, OPENCODE_GO_PROVIDER},
    default_http_error,
};

/// Provider identity stamped onto replies and errors for this adapter.
pub const PROVIDER: &str = OPENCODE_GO_PROVIDER;

/// Catalog connection identity for the OpenCode Go subscription.
pub const CONNECTION_ID: &str = OPENCODE_GO_CONNECTION_ID;

/// The verified direct API model id for DeepSeek V4.1 Flash 1214 on
/// OpenCode Go's Chat Completions endpoint.
pub const DEEPSEEK_V4_1_FLASH_MODEL_ID: &str = "deepseek-v4.1-flash";

/// Model ids this adapter is verified to request. The OpenCode/Pi
/// selection prefix (`opencode-go/...`) and the free variant are not
/// direct Go model ids.
pub const SUPPORTED_MODEL_IDS: &[&str] = &[DEEPSEEK_V4_1_FLASH_MODEL_ID];

/// Exact Go-plan Chat Completions endpoint from the Console harness and
/// Go documentation. The pay-as-you-go endpoint is a different billing
/// plan and must not be substituted.
pub const CHAT_COMPLETIONS_ENDPOINT: &str =
    "https://opencode.ai/inference/go/openai/v1/chat/completions";

/// Required per-conversation session header. The value must remain
/// stable across every request in one conversation.
pub const SESSION_HEADER: &str = "x-opencode-session";

/// Default User-Agent; the Go docs require the calling agent to
/// identify itself rather than use a generic HTTP/SDK user agent.
pub const USER_AGENT: &str = concat!("mote/", env!("CARGO_PKG_VERSION"));

/// Upper bound on one SSE frame's accumulated `data:` payload.
const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// The OpenCode Go adapter. Stateless per attempt; the stable session
/// ID and User-Agent are conversation/configuration properties owned
/// by the caller.
#[derive(Clone, Debug)]
pub struct OpenCodeGoDecoder {
    session_id: String,
    user_agent: String,
}

impl OpenCodeGoDecoder {
    /// Create an adapter that sends `session_id` as the stable
    /// `x-opencode-session` header on every request. `session_id`
    /// should be generated once per conversation and reused for all
    /// turns and retries.
    pub fn new(session_id: impl Into<String>) -> OpenCodeGoDecoder {
        OpenCodeGoDecoder {
            session_id: session_id.into(),
            user_agent: USER_AGENT.to_string(),
        }
    }

    /// Override the default `mote/<version>` User-Agent. The value is
    /// validated before encoding.
    pub fn with_user_agent(mut self, user_agent: impl Into<String>) -> OpenCodeGoDecoder {
        self.user_agent = user_agent.into();
        self
    }
}

impl ProviderDecoder for OpenCodeGoDecoder {
    fn encode(
        &self,
        resolved: &ResolvedModel,
        req: &Request,
    ) -> Result<EncodedRequest, ModelError> {
        encode_request(self, resolved, req)
    }

    fn session(&self, resolved: &ResolvedModel) -> Box<dyn DecodeSession> {
        Box::new(OpenCodeGoSession::new(resolved))
    }
}

// ---------------------------------------------------------------------------
// Encoding.
// ---------------------------------------------------------------------------

fn encode_request(
    decoder: &OpenCodeGoDecoder,
    resolved: &ResolvedModel,
    req: &Request,
) -> Result<EncodedRequest, ModelError> {
    if resolved.provider != PROVIDER {
        return Err(ModelError::with_code(
            Stop::Failed,
            "unsupported_provider",
            "OpenCode Go adapter requires the opencode-go provider",
        ));
    }
    if resolved.connection_id != CONNECTION_ID {
        return Err(ModelError::with_code(
            Stop::Failed,
            "unsupported_connection",
            "OpenCode Go adapter requires the opencode-go connection",
        ));
    }
    if resolved.kind != ConnectionKind::ApiKey {
        return Err(ModelError::with_code(
            Stop::Failed,
            "unsupported_connection_kind",
            "OpenCode Go requires an API-key connection",
        ));
    }

    validate_session_id(&decoder.session_id)?;
    validate_user_agent(&decoder.user_agent)?;

    if resolved.model_id.is_empty() {
        return Err(ModelError::with_code(
            Stop::Failed,
            "invalid_model",
            "resolved model id is empty",
        ));
    }
    if !SUPPORTED_MODEL_IDS.contains(&resolved.model_id.as_str()) {
        return Err(ModelError::with_code(
            Stop::Failed,
            "unsupported_model",
            "resolved model id is not a verified OpenCode Go model",
        ));
    }
    let model = resolved.model_id.clone();

    let tools = encode_tools(&req.tools)?;
    let native = req.effort.native.clone();
    let history = encode_messages(&req.input, resolved, fills_reasoning(&native));
    let thinking = thinking_for(native, !tools.is_empty(), &history)?;

    let mut body = Map::new();
    body.insert("model".to_string(), Value::String(model));
    body.insert("stream".to_string(), Value::Bool(true));
    body.insert(
        "stream_options".to_string(),
        json!({ "include_usage": true }),
    );
    body.insert("messages".to_string(), Value::Array(history.messages));
    if !tools.is_empty() {
        body.insert("tools".to_string(), Value::Array(tools));
        body.insert("tool_choice".to_string(), Value::String("auto".into()));
    }
    if let Some(thinking) = thinking {
        body.insert("thinking".to_string(), thinking.body);
        if let Some(level) = thinking.reasoning_effort {
            body.insert(
                "reasoning_effort".to_string(),
                Value::String(level.to_string()),
            );
        }
    }

    let bytes = serde_json::to_vec(&Value::Object(body)).map_err(|_| {
        ModelError::with_code(
            Stop::Failed,
            "encode_failed",
            "request could not be encoded as JSON",
        )
    })?;
    Ok(EncodedRequest {
        route: CHAT_COMPLETIONS_ENDPOINT.to_string(),
        headers: vec![
            ("content-type".to_string(), "application/json".to_string()),
            ("accept".to_string(), "text/event-stream".to_string()),
            (SESSION_HEADER.to_string(), decoder.session_id.clone()),
            ("user-agent".to_string(), decoder.user_agent.clone()),
        ],
        body: bytes,
    })
}

fn validate_session_id(value: &str) -> Result<(), ModelError> {
    if value.is_empty() || !value.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(ModelError::with_code(
            Stop::Failed,
            "invalid_session_id",
            "OpenCode Go session id must be a non-empty visible ASCII token",
        ));
    }
    Ok(())
}

fn validate_user_agent(value: &str) -> Result<(), ModelError> {
    if value.trim().is_empty() || !value.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        return Err(ModelError::with_code(
            Stop::Failed,
            "invalid_user_agent",
            "OpenCode Go User-Agent must be non-empty visible ASCII",
        ));
    }
    Ok(())
}

/// Encode tools as Chat Completions function tools, preserving schemas
/// verbatim and failing before send on empty/duplicate names or invalid
/// schemas.
fn encode_tools(definitions: &[Definition]) -> Result<Vec<Value>, ModelError> {
    let mut seen: Vec<&str> = Vec::with_capacity(definitions.len());
    let mut tools = Vec::with_capacity(definitions.len());
    for definition in definitions {
        let name = definition.name.trim();
        if name.is_empty() {
            return Err(ModelError::with_code(
                Stop::Failed,
                "invalid_tool_name",
                "tool definition has an empty name",
            ));
        }
        if seen.contains(&name) {
            return Err(ModelError::with_code(
                Stop::Failed,
                "duplicate_tool_name",
                format!("duplicate tool definition `{name}`"),
            ));
        }
        seen.push(name);
        let schema: Value = serde_json::from_str(&definition.schema).map_err(|_| {
            ModelError::with_code(
                Stop::Failed,
                "invalid_tool_schema",
                format!("schema of tool `{name}` is not valid JSON"),
            )
        })?;
        if !schema.is_object() {
            return Err(ModelError::with_code(
                Stop::Failed,
                "invalid_tool_schema",
                format!("schema of tool `{name}` is not a JSON object"),
            ));
        }
        tools.push(json!({
            "type": "function",
            "function": {
                "name": definition.name,
                "parameters": schema,
            },
        }));
    }
    Ok(tools)
}

/// Chat Completions messages. `replayed` counts emitted assistant turns that
/// carried a valid replay for the target; `complete` is false when any
/// emitted assistant turn lacked one (its `reasoning_content` was not
/// filled). Only `Omitted` consults these; explicit thinking fills gaps.
struct EncodedHistory {
    messages: Vec<Value>,
    replayed: usize,
    complete: bool,
}

/// The `thinking` body value and optional `reasoning_effort` for one request.
struct Thinking {
    body: Value,
    reasoning_effort: Option<&'static str>,
}

/// Return the `reasoning_content` carried by `replay` when it is valid for
/// this exact provider, connection and model. Anything else is treated as
/// absent continuation material.
fn target_reasoning(replay: &ProviderReplay, resolved: &ResolvedModel) -> Option<String> {
    replay
        .validate_for(PROVIDER, &resolved.connection_id, &resolved.model_id)
        .ok()?;
    let [item] = replay.payload.as_slice() else {
        return None;
    };
    item.get("reasoning_content")?.as_str().map(str::to_string)
}

/// Whether this native effort sends thinking enabled, so every emitted
/// assistant turn must carry `reasoning_content` (filled with `""` when no
/// valid replay exists).
fn fills_reasoning(native: &NativeEffort) -> bool {
    match native {
        NativeEffort::Boolean(true) => true,
        NativeEffort::Level(level) => *level != EffortLevel::Off,
        NativeEffort::Omitted | NativeEffort::Boolean(false) | NativeEffort::Budget(_) => false,
    }
}

/// Decide the `thinking` field for one request.
///
/// * `Boolean(false)` and `Level(Off)`: thinking disabled.
/// * `Omitted`: tool-bearing requests keep the historical disabled mode
///   unless the history is safe for thinking; other requests send no field.
/// * `Level(_)` and `Boolean(true)`: thinking enabled. Turns without valid
///   replay were already filled with `""`, so the effort is never dropped.
/// * `Budget(_)` is not a DeepSeek control and is rejected.
fn thinking_for(
    native: NativeEffort,
    tool_bearing: bool,
    history: &EncodedHistory,
) -> Result<Option<Thinking>, ModelError> {
    let disabled = Some(Thinking {
        body: json!({ "type": "disabled" }),
        reasoning_effort: None,
    });
    match native {
        NativeEffort::Omitted => {
            let safe = history.complete && history.replayed > 0;
            if tool_bearing && !safe {
                Ok(disabled)
            } else {
                Ok(None)
            }
        }
        NativeEffort::Boolean(false) | NativeEffort::Level(EffortLevel::Off) => Ok(disabled),
        NativeEffort::Boolean(true) => Ok(Some(Thinking {
            body: json!({ "type": "enabled" }),
            reasoning_effort: None,
        })),
        NativeEffort::Level(level) => Ok(Some(Thinking {
            body: json!({ "type": "enabled" }),
            reasoning_effort: Some(deepseek_effort(level)),
        })),
        NativeEffort::Budget(_) => Err(ModelError::with_code(
            Stop::Failed,
            "unsupported_effort",
            "OpenCode Go accepts only off, low, high or max effort",
        )),
    }
}

/// DeepSeek's documented mapping: minimal aliases low; medium and xhigh
/// alias high.
fn deepseek_effort(level: EffortLevel) -> &'static str {
    match level {
        EffortLevel::Minimal | EffortLevel::Low => "low",
        EffortLevel::Medium | EffortLevel::High | EffortLevel::XHigh => "high",
        EffortLevel::Max => "max",
        // `Off` is handled by the caller; keep the mapping total.
        EffortLevel::Off => "low",
    }
}

fn encode_messages(
    input: &[Message],
    resolved: &ResolvedModel,
    fill_missing: bool,
) -> EncodedHistory {
    let mut instructions: Vec<&str> = Vec::new();
    let mut messages: Vec<Value> = Vec::new();
    let mut replayed = 0;
    let mut complete = true;
    for message in input {
        match message {
            Message::Instruction(text) => {
                if !text.is_empty() {
                    instructions.push(text);
                }
            }
            Message::Conversation(entry) => match entry {
                Entry::User(text) => {
                    messages.push(json!({ "role": "user", "content": text }));
                }
                Entry::Assistant(reply) => {
                    let reasoning = reply
                        .replay
                        .as_ref()
                        .and_then(|replay| target_reasoning(replay, resolved));
                    if reply.calls.is_empty() && reply.text.is_empty() && reasoning.is_none() {
                        // Nothing to send for an empty turn without reasoning.
                    } else {
                        let mut message = Map::new();
                        message.insert("role".to_string(), Value::String("assistant".into()));
                        message.insert("content".to_string(), Value::String(reply.text.clone()));
                        if !reply.calls.is_empty() {
                            let calls: Vec<Value> = reply
                                .calls
                                .iter()
                                .map(|call| {
                                    json!({
                                        "id": call.id,
                                        "type": "function",
                                        "function": {
                                            "name": call.name,
                                            "arguments": call.args,
                                        },
                                    })
                                })
                                .collect();
                            message.insert("tool_calls".to_string(), Value::Array(calls));
                        }
                        match reasoning {
                            Some(reasoning) => {
                                message.insert(
                                    "reasoning_content".to_string(),
                                    Value::String(reasoning),
                                );
                                replayed += 1;
                            }
                            None => {
                                // Foreign, cross-model or malformed continuation is
                                // never copied. Thinking mode only needs a field.
                                if fill_missing {
                                    message.insert(
                                        "reasoning_content".to_string(),
                                        Value::String(String::new()),
                                    );
                                }
                                complete = false;
                            }
                        }
                        messages.push(Value::Object(message));
                    }
                }
                Entry::Tool(outcome) => {
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": outcome.id,
                        "content": outcome.content,
                    }));
                }
                // Bookkeeping, not conversation (see module docs).
                Entry::Extension(_) => {}
            },
        }
    }
    if !instructions.is_empty() {
        messages.insert(
            0,
            json!({
                "role": "system",
                "content": instructions.join("\n\n"),
            }),
        );
    }
    EncodedHistory {
        messages,
        replayed,
        complete,
    }
}

// ---------------------------------------------------------------------------
// Failure classification.
// ---------------------------------------------------------------------------

const LIMIT_SUBSTRINGS: [&str; 8] = [
    "insufficient_quota",
    "insufficient_balance",
    "usage_limit",
    "plan_limit",
    "limit_reached",
    "quota_exceeded",
    "allowance_exceeded",
    "credit_balance_exhausted",
];

const OVERFLOW_CODES: [&str; 5] = [
    "context_length_exceeded",
    "context_window_exceeded",
    "max_input_tokens",
    "input_too_large",
    "context_too_long",
];

const AUTH_CODES: [&str; 10] = [
    "invalid_api_key",
    "invalid_authentication",
    "invalid_credential",
    "invalid_credentials",
    "authentication_error",
    "permission_error",
    "entitlementerror",
    "entitlement_error",
    "subscription_required",
    "unauthenticated",
];

const INVALID_REQUEST_CODES: [&str; 3] =
    ["invalid_request", "invalid_request_error", "bad_request"];

const TRANSIENT_CODES: [&str; 10] = [
    "server_error",
    "internal_server_error",
    "api_error",
    "overloaded_error",
    "service_unavailable",
    "temporarily_unavailable",
    "rate_limit_error",
    "rate_limit_exceeded",
    "timeout",
    "gateway_timeout",
];

fn limit_error(code: Option<String>, status: Option<u16>) -> ModelError {
    let mut error = ModelError::with_code(
        Stop::Limit,
        code.unwrap_or_else(|| "usage_limit".to_string()),
        "provider usage limit reached",
    );
    if let Some(status) = status {
        error = error.with_http_status(status);
    }
    error
}

fn auth_error(code: Option<String>, status: Option<u16>) -> ModelError {
    let mut error = ModelError::with_code(
        Stop::AuthDenied,
        code.unwrap_or_else(|| "auth_denied".to_string()),
        "provider rejected the credential for this connection",
    );
    if let Some(status) = status {
        error = error.with_http_status(status);
    }
    error
}

fn transient_error(code: Option<String>, status: Option<u16>) -> ModelError {
    let mut error = match code {
        Some(code) => ModelError::with_code(
            Stop::Transient,
            code,
            "provider failure is transient; the attempt may be retried",
        ),
        None => ModelError::new(Stop::Transient),
    };
    if let Some(status) = status {
        error = error.with_http_status(status);
    }
    error
}

fn failed_error(code: Option<String>, status: Option<u16>) -> ModelError {
    let mut error = ModelError::with_code(
        Stop::Failed,
        code.unwrap_or_else(|| "provider_failure".to_string()),
        "provider failed the request",
    );
    if let Some(status) = status {
        error = error.with_http_status(status);
    }
    error
}

fn malformed(code: &str, message: &str) -> ModelError {
    ModelError::with_code(Stop::Failed, code, message)
}

/// Extract `(code, type)` from a provider error envelope without ever
/// touching `message`. Supports both `{"error": {...}}` and top-level
/// object shapes.
fn error_identity(value: &Value) -> (Option<String>, Option<String>) {
    let source = value
        .get("error")
        .filter(|error| error.is_object())
        .unwrap_or(value);
    let code = source
        .get("code")
        .and_then(Value::as_str)
        .filter(|code| !code.is_empty())
        .map(str::to_string);
    let kind = source
        .get("type")
        .and_then(Value::as_str)
        .filter(|kind| !kind.is_empty())
        .map(str::to_string);
    (code, kind)
}

/// Status-independent classification for codes that positively identify
/// a failure family. Preserves the raw code when returning a typed stop.
fn recognized_code_error(code: Option<&str>, status: Option<u16>) -> Option<ModelError> {
    let code = code?;
    let code_value = Some(code.to_string());
    let lower = code.to_ascii_lowercase();
    if OVERFLOW_CODES.contains(&lower.as_str()) {
        let mut error = ModelError::with_code(
            Stop::ContextOverflow,
            code,
            "input exceeds the model context window",
        );
        if let Some(status) = status {
            error = error.with_http_status(status);
        }
        return Some(error);
    }
    if LIMIT_SUBSTRINGS.iter().any(|limit| lower.contains(limit)) {
        return Some(limit_error(code_value, status));
    }
    if AUTH_CODES.contains(&lower.as_str()) {
        return Some(auth_error(code_value, status));
    }
    if INVALID_REQUEST_CODES.contains(&lower.as_str()) {
        return Some(failed_error(code_value, status));
    }
    if TRANSIENT_CODES.contains(&lower.as_str()) {
        return Some(transient_error(code_value, status));
    }
    None
}

fn classify_stream_failure(code: Option<String>, kind: Option<&str>) -> ModelError {
    if let Some(error) = recognized_code_error(code.as_deref(), None) {
        return error;
    }
    if let Some(error) = recognized_code_error(kind, None) {
        return error;
    }
    match kind.map(str::to_ascii_lowercase).as_deref() {
        Some("authentication_error" | "permission_error") => auth_error(code, None),
        Some("invalid_request_error") => failed_error(code, None),
        Some("server_error" | "api_error" | "overloaded_error" | "rate_limit_error") => {
            transient_error(code, None)
        }
        _ => failed_error(code, None),
    }
}

fn classify_http_error(status: u16, body: &[u8]) -> ModelError {
    let parsed = serde_json::from_slice::<Value>(body).ok();
    let (code, kind) = parsed.as_ref().map(error_identity).unwrap_or((None, None));
    if status == 402 {
        if let Some(known) = code
            .as_deref()
            .and_then(|code| recognized_code_error(Some(code), Some(status)))
            .or_else(|| {
                kind.as_deref()
                    .and_then(|kind| recognized_code_error(Some(kind), Some(status)))
            })
        {
            return known;
        }
        return limit_error(code.or_else(|| Some("http_402".to_string())), Some(status));
    }
    if let Some(error) = code
        .as_deref()
        .and_then(|code| recognized_code_error(Some(code), Some(status)))
    {
        return error;
    }
    if let Some(error) = kind
        .as_deref()
        .and_then(|kind| recognized_code_error(Some(kind), Some(status)))
    {
        return error;
    }
    let mut error = default_http_error(status, body);
    if let Some(code) = code {
        if error
            .code
            .as_deref()
            .is_none_or(|existing| existing.starts_with("http_"))
        {
            error = error.with_raw_code(code);
        }
    }
    error
}

// ---------------------------------------------------------------------------
// Incremental SSE decoding.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct Fragment {
    id: Option<String>,
    name: Option<String>,
    args: String,
}

/// Incremental decoder for one OpenCode Go Chat Completions attempt.
pub struct OpenCodeGoSession {
    resolved: ResolvedModel,
    buf: Vec<u8>,
    event_name: Option<String>,
    data_lines: Vec<String>,
    data_bytes: usize,
    first_line: bool,
    response_id: Option<String>,
    model: Option<String>,
    text: String,
    reasoning: String,
    fragments: BTreeMap<u64, Fragment>,
    finish_reason: Option<String>,
    usage: Option<Usage>,
    terminal: Option<SessionUpdate>,
}

impl OpenCodeGoSession {
    pub fn new(resolved: &ResolvedModel) -> OpenCodeGoSession {
        OpenCodeGoSession {
            resolved: resolved.clone(),
            buf: Vec::new(),
            event_name: None,
            data_lines: Vec::new(),
            data_bytes: 0,
            first_line: true,
            response_id: None,
            model: None,
            text: String::new(),
            reasoning: String::new(),
            fragments: BTreeMap::new(),
            finish_reason: None,
            usage: None,
            terminal: None,
        }
    }

    fn stop(&mut self, error: ModelError) -> SessionUpdate {
        let update = SessionUpdate::Stopped(error);
        self.terminal = Some(update.clone());
        update
    }

    fn complete(&mut self, reply: Reply) -> SessionUpdate {
        let update = SessionUpdate::Completed(reply);
        self.terminal = Some(update.clone());
        update
    }

    /// Drain every complete SSE line currently buffered.
    fn drain_lines(&mut self, emit: &dyn Fn(Preview)) -> Option<SessionUpdate> {
        loop {
            if self.terminal.is_some() {
                return self.terminal.clone();
            }
            let Some(at) = self.buf.iter().position(|b| *b == b'\n') else {
                if self.buf.len() > MAX_FRAME_BYTES {
                    return Some(self.stop(malformed(
                        "frame_too_large",
                        "provider event frame exceeds the size bound",
                    )));
                }
                return None;
            };
            let mut line: Vec<u8> = self.buf.drain(..=at).collect();
            line.pop(); // '\n'
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if let Some(update) = self.process_line(&line, emit) {
                return Some(update);
            }
        }
    }

    fn process_line(&mut self, line: &[u8], emit: &dyn Fn(Preview)) -> Option<SessionUpdate> {
        let mut text = String::from_utf8_lossy(line).into_owned();
        if self.first_line {
            self.first_line = false;
            if let Some(stripped) = text.strip_prefix('\u{feff}') {
                text = stripped.to_string();
            }
        }
        if text.is_empty() {
            return self.dispatch_event(emit);
        }
        if text.starts_with(':') {
            return None; // SSE comment / keep-alive.
        }
        let (field, value) = match text.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (text.as_str(), ""),
        };
        match field {
            "data" => {
                self.data_bytes += value.len();
                if self.data_bytes > MAX_FRAME_BYTES {
                    return Some(self.stop(malformed(
                        "frame_too_large",
                        "provider event frame exceeds the size bound",
                    )));
                }
                self.data_lines.push(value.to_string());
            }
            "event" => {
                self.event_name = Some(value.trim().to_string());
            }
            _ => {}
        }
        None
    }

    fn dispatch_event(&mut self, emit: &dyn Fn(Preview)) -> Option<SessionUpdate> {
        let event_name = self.event_name.take();
        let data_lines = std::mem::take(&mut self.data_lines);
        self.data_bytes = 0;
        if data_lines.is_empty() {
            return None;
        }
        let data = data_lines.join("\n");
        if data.trim() == "[DONE]" {
            return Some(self.on_done());
        }
        let value: Value = match serde_json::from_str(&data) {
            Ok(value) => value,
            Err(_) => {
                return Some(self.stop(malformed(
                    "malformed_event",
                    "provider event is not valid JSON",
                )));
            }
        };
        if event_name.as_deref() == Some("error") {
            let (code, kind) = error_identity(&value);
            return Some(self.stop(classify_stream_failure(code, kind.as_deref())));
        }
        self.process_chunk(&value, emit)
    }

    fn process_chunk(&mut self, value: &Value, emit: &dyn Fn(Preview)) -> Option<SessionUpdate> {
        let Some(object) = value.as_object() else {
            return Some(self.stop(malformed(
                "malformed_event",
                "provider chunk is not a JSON object",
            )));
        };
        let is_error = object.get("error").is_some_and(|error| !error.is_null())
            || object
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind == "error");
        if is_error {
            let (code, kind) = error_identity(value);
            return Some(self.stop(classify_stream_failure(code, kind.as_deref())));
        }

        if let Some(id) = object.get("id") {
            if !id.is_null() {
                let Some(id) = id.as_str() else {
                    return Some(self.stop(malformed(
                        "malformed_event",
                        "provider chunk id is not a string",
                    )));
                };
                if !id.is_empty() {
                    match &self.response_id {
                        None => self.response_id = Some(id.to_string()),
                        Some(known) if known == id => {}
                        Some(_) => {
                            return Some(self.stop(malformed(
                                "inconsistent_response_id",
                                "provider chunks name different responses",
                            )));
                        }
                    }
                }
            }
        }
        if let Some(model) = object.get("model") {
            if !model.is_null() {
                let Some(model) = model.as_str() else {
                    return Some(self.stop(malformed(
                        "malformed_event",
                        "provider chunk model is not a string",
                    )));
                };
                if !model.is_empty() {
                    match &self.model {
                        None => self.model = Some(model.to_string()),
                        Some(known) if known == model => {}
                        Some(_) => {
                            return Some(self.stop(malformed(
                                "inconsistent_model",
                                "provider chunks name different models",
                            )));
                        }
                    }
                }
            }
        }

        let choices = match object.get("choices") {
            Some(Value::Array(choices)) => choices.as_slice(),
            Some(_) => {
                return Some(self.stop(malformed(
                    "malformed_event",
                    "provider chunk choices is not an array",
                )));
            }
            None if object.get("usage").is_some() => &[],
            None => {
                return Some(self.stop(malformed(
                    "malformed_event",
                    "provider chunk has no choices",
                )));
            }
        };
        if choices.len() > 1 {
            return Some(self.stop(malformed(
                "malformed_event",
                "provider returned more than one choice",
            )));
        }
        if let Some(choice) = choices.first() {
            if let Some(update) = self.process_choice(choice, emit) {
                return Some(update);
            }
        }
        if let Some(usage) = object.get("usage") {
            if !usage.is_null() {
                let parsed = match parse_usage(usage) {
                    Ok(usage) => usage,
                    Err(error) => return Some(self.stop(error)),
                };
                match &self.usage {
                    Some(existing) if existing != &parsed => {
                        return Some(self.stop(malformed(
                            "inconsistent_usage",
                            "provider chunks report different usage",
                        )));
                    }
                    Some(_) => {}
                    None => self.usage = Some(parsed),
                }
            }
        }
        None
    }

    fn process_choice(&mut self, choice: &Value, emit: &dyn Fn(Preview)) -> Option<SessionUpdate> {
        let Some(choice) = choice.as_object() else {
            return Some(self.stop(malformed(
                "malformed_event",
                "provider choice is not an object",
            )));
        };
        if choice.get("index").and_then(Value::as_u64) != Some(0) {
            return Some(self.stop(malformed(
                "malformed_event",
                "provider choice index is missing or unsupported",
            )));
        }
        let delta = choice.get("delta");
        let Some(delta) = delta.and_then(Value::as_object) else {
            return Some(self.stop(malformed(
                "malformed_event",
                "provider choice has no delta object",
            )));
        };
        if self.finish_reason.is_some() && delta_has_payload(delta) {
            return Some(self.stop(malformed(
                "delta_after_finish",
                "provider streamed content or tool fragments after finish_reason",
            )));
        }
        if let Some(role) = delta.get("role") {
            if !role.is_null() && role.as_str() != Some("assistant") {
                return Some(self.stop(malformed(
                    "malformed_event",
                    "provider delta role is not assistant",
                )));
            }
        }
        if delta
            .get("function_call")
            .is_some_and(|call| !call.is_null())
        {
            return Some(self.stop(malformed(
                "unsupported_tool_call",
                "legacy function_call deltas are not supported",
            )));
        }
        if delta
            .get("refusal")
            .and_then(Value::as_str)
            .is_some_and(|refusal| !refusal.is_empty())
        {
            return Some(self.stop(malformed(
                "provider_refusal",
                "provider refused to complete the response",
            )));
        }
        if let Some(content) = delta.get("content") {
            if !content.is_null() {
                let Some(content) = content.as_str() else {
                    return Some(self.stop(malformed(
                        "malformed_event",
                        "provider delta content is not a string",
                    )));
                };
                if !content.is_empty() {
                    self.text.push_str(content);
                    emit(Preview::Text(self.text.clone()));
                }
            }
        }
        if let Some(reasoning) = delta.get("reasoning_content") {
            if !reasoning.is_null() {
                let Some(reasoning) = reasoning.as_str() else {
                    return Some(self.stop(malformed(
                        "malformed_event",
                        "provider delta reasoning_content is not a string",
                    )));
                };
                // Continuation material only: never previewed as answer text.
                self.reasoning.push_str(reasoning);
            }
        }
        if let Some(tool_calls) = delta.get("tool_calls") {
            if !tool_calls.is_null() {
                let Some(tool_calls) = tool_calls.as_array() else {
                    return Some(self.stop(malformed(
                        "malformed_event",
                        "provider delta tool_calls is not an array",
                    )));
                };
                for entry in tool_calls {
                    match apply_tool_delta(&mut self.fragments, entry) {
                        Ok(Some(args)) => emit(Preview::Tool(args)),
                        Ok(None) => {}
                        Err(error) => return Some(self.stop(error)),
                    }
                }
            }
        }
        if let Some(finish_reason) = choice.get("finish_reason") {
            if !finish_reason.is_null() {
                let Some(finish_reason) = finish_reason.as_str() else {
                    return Some(self.stop(malformed(
                        "malformed_finish_reason",
                        "provider finish_reason is not a string",
                    )));
                };
                if let Some(update) = self.on_finish_reason(finish_reason) {
                    return Some(update);
                }
            }
        }
        None
    }

    fn on_finish_reason(&mut self, reason: &str) -> Option<SessionUpdate> {
        match reason {
            "stop" | "tool_calls" => {
                match &self.finish_reason {
                    None => self.finish_reason = Some(reason.to_string()),
                    Some(existing) if existing == reason => {}
                    Some(_) => {
                        return Some(self.stop(malformed(
                            "inconsistent_finish_reason",
                            "provider chunks report different finish reasons",
                        )));
                    }
                }
                None
            }
            "length" => Some(self.stop(ModelError::with_code(
                Stop::Truncated,
                "length",
                "provider stopped at the output token limit",
            ))),
            "content_filter" => Some(self.stop(ModelError::with_code(
                Stop::Failed,
                "content_filter",
                "provider filtered the response",
            ))),
            _ => Some(self.stop(ModelError::with_code(
                Stop::Failed,
                "unsupported_finish_reason",
                "provider reported an unsupported finish reason",
            ))),
        }
    }

    fn on_done(&mut self) -> SessionUpdate {
        let Some(finish_reason) = self.finish_reason.clone() else {
            return self.stop(malformed(
                "missing_finish_reason",
                "provider stream completed without a finish_reason",
            ));
        };
        let calls = match validate_calls(&self.fragments, &finish_reason) {
            Ok(calls) => calls,
            Err(error) => return self.stop(error),
        };
        let model = self
            .model
            .clone()
            .unwrap_or_else(|| self.resolved.model_id.clone());
        let replay = (!self.reasoning.is_empty()).then(|| ProviderReplay {
            version: 1,
            provider: self.resolved.provider.clone(),
            connection: self.resolved.connection_id.clone(),
            model: self.resolved.model_id.clone(),
            payload: vec![json!({
                "reasoning_content": std::mem::take(&mut self.reasoning),
            })],
        });
        let reply = Reply {
            effort: None,
            replay,
            text: std::mem::take(&mut self.text),
            calls,
            usage: self.usage.clone(),
            metadata: Some(ProviderMetadata {
                provider: self.resolved.provider.clone(),
                model,
                connection: self.resolved.connection_id.clone(),
                response_id: self.response_id.clone(),
            }),
        };
        self.complete(reply)
    }
}

fn delta_has_payload(delta: &Map<String, Value>) -> bool {
    delta
        .get("content")
        .is_some_and(|value| !value.is_null() && value.as_str().is_none_or(|text| !text.is_empty()))
        || delta.get("reasoning_content").is_some_and(|value| {
            !value.is_null() && value.as_str().is_none_or(|text| !text.is_empty())
        })
        || delta.get("tool_calls").is_some_and(|value| {
            !value.is_null() && value.as_array().is_none_or(|calls| !calls.is_empty())
        })
        || delta
            .get("refusal")
            .and_then(Value::as_str)
            .is_some_and(|refusal| !refusal.is_empty())
}

fn apply_tool_delta(
    fragments: &mut BTreeMap<u64, Fragment>,
    entry: &Value,
) -> Result<Option<String>, ModelError> {
    let Some(entry) = entry.as_object() else {
        return Err(malformed(
            "malformed_tool_call",
            "streamed tool call is not an object",
        ));
    };
    let Some(index) = entry.get("index").and_then(Value::as_u64) else {
        return Err(malformed(
            "malformed_tool_call",
            "streamed tool call has no numeric index",
        ));
    };
    let fragment = fragments.entry(index).or_default();
    if let Some(id) = entry.get("id") {
        if !id.is_null() {
            let Some(id) = id.as_str() else {
                return Err(malformed(
                    "malformed_tool_call",
                    "streamed tool call id is not a string",
                ));
            };
            if !id.is_empty() {
                match &fragment.id {
                    None => fragment.id = Some(id.to_string()),
                    Some(known) if known == id => {}
                    Some(_) => {
                        return Err(malformed(
                            "inconsistent_call",
                            "streamed tool call id changed",
                        ));
                    }
                }
            }
        }
    }
    if let Some(kind) = entry.get("type") {
        if !kind.is_null() {
            let Some(kind) = kind.as_str() else {
                return Err(malformed(
                    "malformed_tool_call",
                    "streamed tool call type is not a string",
                ));
            };
            if kind != "function" {
                return Err(malformed(
                    "unsupported_tool_type",
                    "streamed tool call type is not function",
                ));
            }
        }
    }
    let mut changed = None;
    if let Some(function) = entry.get("function") {
        if !function.is_null() {
            let Some(function) = function.as_object() else {
                return Err(malformed(
                    "malformed_tool_call",
                    "streamed tool call function is not an object",
                ));
            };
            if let Some(name) = function.get("name") {
                if !name.is_null() {
                    let Some(name) = name.as_str() else {
                        return Err(malformed(
                            "malformed_tool_call",
                            "streamed tool call name is not a string",
                        ));
                    };
                    if !name.is_empty() {
                        match &fragment.name {
                            None => fragment.name = Some(name.to_string()),
                            Some(known) if known == name => {}
                            Some(_) => {
                                return Err(malformed(
                                    "inconsistent_call",
                                    "streamed tool call name changed",
                                ));
                            }
                        }
                    }
                }
            }
            if let Some(args) = function.get("arguments") {
                if !args.is_null() {
                    let Some(args) = args.as_str() else {
                        return Err(malformed(
                            "malformed_tool_call",
                            "streamed tool call arguments are not a string",
                        ));
                    };
                    if !args.is_empty() {
                        fragment.args.push_str(args);
                        changed = Some(fragment.args.clone());
                    }
                }
            }
        }
    }
    Ok(changed)
}

fn validate_calls(
    fragments: &BTreeMap<u64, Fragment>,
    finish_reason: &str,
) -> Result<Vec<Call>, ModelError> {
    if finish_reason == "tool_calls" && fragments.is_empty() {
        return Err(malformed(
            "missing_tool_calls",
            "provider finished with tool_calls but streamed none",
        ));
    }
    if finish_reason == "stop" && !fragments.is_empty() {
        return Err(malformed(
            "inconsistent_finish_reason",
            "provider streamed tool calls but finished with stop",
        ));
    }
    let mut calls = Vec::with_capacity(fragments.len());
    let mut seen_ids: Vec<String> = Vec::with_capacity(fragments.len());
    for fragment in fragments.values() {
        let Some(id) = fragment.id.clone().filter(|id| !id.is_empty()) else {
            return Err(malformed(
                "incomplete_tool_call",
                "streamed tool call is missing an id",
            ));
        };
        let Some(name) = fragment.name.clone().filter(|name| !name.is_empty()) else {
            return Err(malformed(
                "incomplete_tool_call",
                "streamed tool call is missing a name",
            ));
        };
        if seen_ids.contains(&id) {
            return Err(malformed(
                "inconsistent_call",
                "streamed response repeats a call id",
            ));
        }
        seen_ids.push(id.clone());
        if fragment.args.is_empty() {
            return Err(malformed(
                "malformed_call_arguments",
                "streamed tool call arguments are missing or empty",
            ));
        }
        if serde_json::from_str::<Value>(&fragment.args).is_err() {
            return Err(malformed(
                "malformed_call_arguments",
                "streamed tool call arguments are not valid JSON",
            ));
        }
        calls.push(Call {
            id,
            name,
            args: fragment.args.clone(),
        });
    }
    Ok(calls)
}

fn optional_u64(object: &Map<String, Value>, key: &str) -> Result<Option<u64>, ModelError> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_u64().map(Some).ok_or_else(|| {
            malformed(
                "malformed_usage",
                "provider usage field is not a non-negative integer",
            )
        }),
    }
}

fn nested_usage(usage: &Value, detail_key: &str, field: &str) -> Result<Option<u64>, ModelError> {
    match usage.get(detail_key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(details)) => optional_u64(details, field),
        Some(_) => Err(malformed(
            "malformed_usage",
            "provider usage details field is not an object",
        )),
    }
}

fn parse_usage(usage: &Value) -> Result<Usage, ModelError> {
    let Some(object) = usage.as_object() else {
        return Err(malformed(
            "malformed_usage",
            "provider usage is not an object",
        ));
    };
    Ok(Usage {
        input_tokens: optional_u64(object, "prompt_tokens")?,
        output_tokens: optional_u64(object, "completion_tokens")?,
        total_tokens: optional_u64(object, "total_tokens")?,
        reasoning_tokens: nested_usage(usage, "completion_tokens_details", "reasoning_tokens")?,
        cached_tokens: nested_usage(usage, "prompt_tokens_details", "cached_tokens")?,
    })
}

impl DecodeSession for OpenCodeGoSession {
    fn push(&mut self, chunk: &[u8], emit: &dyn Fn(Preview)) -> SessionUpdate {
        if let Some(terminal) = &self.terminal {
            return terminal.clone();
        }
        self.buf.extend_from_slice(chunk);
        match self.drain_lines(emit) {
            Some(update) => update,
            None => SessionUpdate::Pending,
        }
    }

    fn finish(&mut self) -> SessionUpdate {
        if let Some(terminal) = &self.terminal {
            return terminal.clone();
        }
        let noop = |_preview: Preview| {};
        let remaining = std::mem::take(&mut self.buf);
        if !remaining.is_empty() {
            for line in remaining.split(|b| *b == b'\n') {
                let line = if line.last() == Some(&b'\r') {
                    &line[..line.len() - 1]
                } else {
                    line
                };
                if let Some(update) = self.process_line(line, &noop) {
                    return update;
                }
            }
        }
        if let Some(update) = self.dispatch_event(&noop) {
            return update;
        }
        if let Some(terminal) = &self.terminal {
            return terminal.clone();
        }
        self.stop(ModelError::with_code(
            Stop::Transient,
            "early_eof",
            "provider stream ended before a complete response",
        ))
    }

    fn http_error(&mut self, status: u16, body: &[u8]) -> ModelError {
        let error = classify_http_error(status, body);
        self.terminal = Some(SessionUpdate::Stopped(error.clone()));
        error
    }
}

// ---------------------------------------------------------------------------
// Offline tests.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::sync::Arc;

    use serde_json::json;

    use crate::contracts::{
        Availability, CancelToken, ExtensionEntry, Limits, Model, Outcome, Status,
    };
    use crate::effort::{EffortChoice, ResolveMode, ResolvedEffort};
    use crate::providers::{
        Credential, ExpectedRequest, FixtureTransport, ProviderClient, StaticCatalog,
        StaticCredentialSource,
    };

    const MODEL_ID: &str = DEEPSEEK_V4_1_FLASH_MODEL_ID;

    fn resolved(kind: ConnectionKind) -> ResolvedModel {
        ResolvedModel {
            effort_support: Default::default(),
            alias: "go".to_string(),
            model_id: MODEL_ID.to_string(),
            connection_id: CONNECTION_ID.to_string(),
            kind,
            provider: PROVIDER.to_string(),
            limits: Limits {
                window: 128_000,
                reserve: 4_000,
                framing: 200,
            },
        }
    }

    fn request() -> Request {
        Request {
            effort: Default::default(),
            model: MODEL_ID.to_string(),
            connection: CONNECTION_ID.to_string(),
            input: vec![
                Message::Instruction("sys one".to_string()),
                Message::Instruction(String::new()),
                Message::Instruction("sys two".to_string()),
                Message::Conversation(Entry::User("hi".to_string())),
                Message::Conversation(Entry::Assistant(Reply {
                    effort: None,
                    replay: None,
                    text: "Checking.".to_string(),
                    calls: vec![Call {
                        id: "call_read_1".to_string(),
                        name: "read".to_string(),
                        args: "{\"path\":\"a.txt\"}".to_string(),
                    }],
                    usage: None,
                    metadata: None,
                })),
                Message::Conversation(Entry::Tool(Outcome::new(
                    "call_read_1",
                    Status::Succeeded,
                    "file body",
                ))),
                Message::Conversation(Entry::Extension(ExtensionEntry {
                    owner: "test".to_string(),
                    kind: "bookkeeping".to_string(),
                    payload: json!({"hidden": true}),
                })),
                Message::Conversation(Entry::Assistant(Reply {
                    effort: None,
                    replay: None,
                    text: "done".to_string(),
                    calls: vec![],
                    usage: None,
                    metadata: None,
                })),
            ],
            tools: vec![Definition {
                name: "read".to_string(),
                schema: "{\"type\":\"object\",\"properties\":{\"path\":{\"type\":\"string\"}}}"
                    .to_string(),
                availability: Availability::Everywhere,
            }],
        }
    }

    fn fixture(name: &str) -> Vec<u8> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/data/opencode_go")
            .join(name);
        std::fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
    }

    fn feed(
        session: &mut Box<dyn DecodeSession>,
        bytes: &[u8],
        chunk: usize,
    ) -> (SessionUpdate, Vec<Preview>) {
        let previews = RefCell::new(Vec::new());
        let mut update = SessionUpdate::Pending;
        for piece in bytes.chunks(chunk.max(1)) {
            update = session.push(piece, &|preview| previews.borrow_mut().push(preview));
            if !matches!(update, SessionUpdate::Pending) {
                break;
            }
        }
        (update, previews.into_inner())
    }

    fn stopped(update: SessionUpdate) -> ModelError {
        match update {
            SessionUpdate::Stopped(error) => error,
            other => panic!("expected Stopped, got {other:?}"),
        }
    }

    fn completed(update: SessionUpdate) -> Reply {
        match update {
            SessionUpdate::Completed(reply) => reply,
            other => panic!("expected Completed, got {other:?}"),
        }
    }

    fn error_text(error: &ModelError) -> &str {
        error.message.as_deref().unwrap_or("")
    }

    #[test]
    fn encode_go_chat_completions_preserves_history_and_tools() {
        let decoder = OpenCodeGoDecoder::new("ses_stable_123");
        let mut req = request();
        // The OpenCode/Pi selection prefix is never sent as the model id;
        // the resolved direct model id is authoritative.
        req.model = "opencode-go/deepseek-v4.1-flash".to_string();
        let encoded = decoder
            .encode(&resolved(ConnectionKind::ApiKey), &req)
            .expect("encode");
        assert_eq!(encoded.route, CHAT_COMPLETIONS_ENDPOINT);
        assert_eq!(
            encoded.headers,
            vec![
                ("content-type".to_string(), "application/json".to_string()),
                ("accept".to_string(), "text/event-stream".to_string()),
                (
                    "x-opencode-session".to_string(),
                    "ses_stable_123".to_string()
                ),
                ("user-agent".to_string(), USER_AGENT.to_string()),
            ]
        );
        assert!(
            encoded
                .headers
                .iter()
                .all(|(name, _)| name != "authorization")
        );
        let body: Value = serde_json::from_slice(&encoded.body).expect("json body");
        assert_eq!(
            body,
            json!({
                "model": "deepseek-v4.1-flash",
                "stream": true,
                "stream_options": {"include_usage": true},
                "messages": [
                    {"role": "system", "content": "sys one\n\nsys two"},
                    {"role": "user", "content": "hi"},
                    {
                        "role": "assistant",
                        "content": "Checking.",
                        "tool_calls": [{
                            "id": "call_read_1",
                            "type": "function",
                            "function": {
                                "name": "read",
                                "arguments": "{\"path\":\"a.txt\"}"
                            }
                        }]
                    },
                    {"role": "tool", "tool_call_id": "call_read_1", "content": "file body"},
                    {"role": "assistant", "content": "done"}
                ],
                "tools": [{
                    "type": "function",
                    "function": {
                        "name": "read",
                        "parameters": {
                            "type": "object",
                            "properties": {"path": {"type": "string"}}
                        }
                    }
                }],
                "tool_choice": "auto",
                "thinking": {"type": "disabled"}
            })
        );
    }

    #[test]
    fn encode_without_tools_or_instructions_omits_optional_fields() {
        let decoder = OpenCodeGoDecoder::new("ses_plain").with_user_agent("mote-test/1.0");
        let req = Request {
            effort: Default::default(),
            model: MODEL_ID.to_string(),
            connection: CONNECTION_ID.to_string(),
            input: vec![Message::Conversation(Entry::User("ping".to_string()))],
            tools: vec![],
        };
        let encoded = decoder
            .encode(&resolved(ConnectionKind::ApiKey), &req)
            .expect("encode");
        assert_eq!(
            encoded
                .headers
                .iter()
                .find(|(name, _)| name == "user-agent")
                .map(|(_, value)| value.as_str()),
            Some("mote-test/1.0")
        );
        let body: Value = serde_json::from_slice(&encoded.body).expect("json body");
        assert_eq!(
            body,
            json!({
                "model": MODEL_ID,
                "stream": true,
                "stream_options": {"include_usage": true},
                "messages": [{"role": "user", "content": "ping"}]
            })
        );
        assert!(body.get("tools").is_none());
        assert!(body.get("tool_choice").is_none());
        assert!(body.get("thinking").is_none());
    }

    #[test]
    fn encode_rejects_unsupported_connections_and_invalid_inputs() {
        let decoder = OpenCodeGoDecoder::new("ses_1");
        let mut subscription = resolved(ConnectionKind::ChatGptSubscription);
        subscription.model_id = MODEL_ID.to_string();
        let error = decoder
            .encode(&subscription, &request())
            .expect_err("subscription connection is unsupported");
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("unsupported_connection_kind"));

        let mut wrong_provider = resolved(ConnectionKind::ApiKey);
        wrong_provider.provider = crate::providers::catalog::OPENAI_PROVIDER.to_string();
        let error = decoder
            .encode(&wrong_provider, &request())
            .expect_err("wrong provider is unsupported");
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("unsupported_provider"));

        let mut wrong_connection = resolved(ConnectionKind::ApiKey);
        wrong_connection.connection_id =
            crate::providers::catalog::API_KEY_CONNECTION_ID.to_string();
        let error = decoder
            .encode(&wrong_connection, &request())
            .expect_err("wrong connection is unsupported");
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("unsupported_connection"));

        for name in [
            "opencode-go/deepseek-v4.1-flash",
            "deepseek-v4.1-flash-free",
            "gpt-other",
        ] {
            let mut unsupported_model = resolved(ConnectionKind::ApiKey);
            unsupported_model.model_id = name.to_string();
            let error = decoder
                .encode(&unsupported_model, &request())
                .expect_err("unverified model is unsupported");
            assert_eq!(error.stop, Stop::Failed, "{name}");
            assert_eq!(error.code.as_deref(), Some("unsupported_model"), "{name}");
        }

        let bad_session = OpenCodeGoDecoder::new("ses_bad\r\nX-Injected: 1");
        let error = bad_session
            .encode(&resolved(ConnectionKind::ApiKey), &request())
            .expect_err("CRLF session rejected");
        assert_eq!(error.code.as_deref(), Some("invalid_session_id"));

        let empty_session = OpenCodeGoDecoder::new("");
        let error = empty_session
            .encode(&resolved(ConnectionKind::ApiKey), &request())
            .expect_err("empty session rejected");
        assert_eq!(error.code.as_deref(), Some("invalid_session_id"));

        let bad_agent = decoder.clone().with_user_agent("mote\nbad");
        let error = bad_agent
            .encode(&resolved(ConnectionKind::ApiKey), &request())
            .expect_err("control user agent rejected");
        assert_eq!(error.code.as_deref(), Some("invalid_user_agent"));

        let empty_agent = decoder.clone().with_user_agent("   ");
        let error = empty_agent
            .encode(&resolved(ConnectionKind::ApiKey), &request())
            .expect_err("empty user agent rejected");
        assert_eq!(error.code.as_deref(), Some("invalid_user_agent"));

        let mut empty_model = resolved(ConnectionKind::ApiKey);
        empty_model.model_id.clear();
        let mut req = request();
        req.model.clear();
        let error = decoder
            .encode(&empty_model, &req)
            .expect_err("empty model rejected");
        assert_eq!(error.code.as_deref(), Some("invalid_model"));

        let mut req = request();
        req.tools = vec![Definition::new("read", "{}"), Definition::new("read", "{}")];
        let error = decoder
            .encode(&resolved(ConnectionKind::ApiKey), &req)
            .expect_err("duplicate tool rejected");
        assert_eq!(error.code.as_deref(), Some("duplicate_tool_name"));

        let mut req = request();
        req.tools = vec![Definition::new("", "{}")];
        let error = decoder
            .encode(&resolved(ConnectionKind::ApiKey), &req)
            .expect_err("empty tool name rejected");
        assert_eq!(error.code.as_deref(), Some("invalid_tool_name"));

        let mut req = request();
        req.tools = vec![Definition::new("read", "not-json")];
        let error = decoder
            .encode(&resolved(ConnectionKind::ApiKey), &req)
            .expect_err("invalid schema rejected");
        assert_eq!(error.code.as_deref(), Some("invalid_tool_schema"));

        let mut req = request();
        req.tools = vec![Definition::new("read", "[]")];
        let error = decoder
            .encode(&resolved(ConnectionKind::ApiKey), &req)
            .expect_err("non-object schema rejected");
        assert_eq!(error.code.as_deref(), Some("invalid_tool_schema"));
    }

    #[test]
    fn streams_text_tools_usage_and_explicit_done_across_byte_splits() {
        let decoder = OpenCodeGoDecoder::new("ses_stable_123");
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let bytes = fixture("tool_calls_usage.sse");
        let (update, previews) = feed(&mut session, &bytes, 7);
        let reply = completed(update);
        assert_eq!(reply.text, "Let me check.");
        assert_eq!(
            reply.calls,
            vec![
                Call {
                    id: "call_read_1".to_string(),
                    name: "read".to_string(),
                    args: "{\"path\":\"a.txt\"}".to_string(),
                },
                Call {
                    id: "call_write_2".to_string(),
                    name: "write".to_string(),
                    args: "{\"path\":\"b.txt\",\"content\":\"hi\"}".to_string(),
                },
            ]
        );
        assert_eq!(
            reply.usage,
            Some(Usage {
                input_tokens: Some(100),
                output_tokens: Some(25),
                total_tokens: Some(125),
                reasoning_tokens: Some(7),
                cached_tokens: Some(40),
            })
        );
        let metadata = reply.metadata.expect("metadata");
        assert_eq!(metadata.provider, PROVIDER);
        assert_eq!(metadata.model, MODEL_ID);
        assert_eq!(metadata.connection, CONNECTION_ID);
        assert_eq!(metadata.response_id.as_deref(), Some("chatcmpl_go_1"));
        assert_eq!(
            previews,
            vec![
                Preview::Text("Let me ".to_string()),
                Preview::Text("Let me check.".to_string()),
                Preview::Tool("{\"path\":".to_string()),
                Preview::Tool("{\"path\":\"a.txt\"}".to_string()),
                Preview::Tool("{\"path\":\"b.txt\",\"content\":\"hi\"}".to_string()),
            ]
        );
        // Terminal state is sticky; EOF alone never changes a completed reply.
        assert!(matches!(
            session.push(b"data: {\"late\":true}\n\n", &|_| {}),
            SessionUpdate::Completed(_)
        ));
        assert!(matches!(session.finish(), SessionUpdate::Completed(_)));
    }

    #[test]
    fn streams_text_with_bom_crlf_and_no_usage() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(
            b"data: {\"id\":\"chatcmpl_plain\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\r\n\r\ndata: [DONE]\r\n\r\n",
        );
        let decoder = OpenCodeGoDecoder::new("ses_plain");
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let (update, previews) = feed(&mut session, &bytes, 1);
        let reply = completed(update);
        assert_eq!(reply.text, "hi");
        assert!(reply.calls.is_empty());
        assert_eq!(reply.usage, None);
        assert_eq!(previews, vec![Preview::Text("hi".to_string())]);
        assert_eq!(
            reply.metadata.expect("metadata").response_id.as_deref(),
            Some("chatcmpl_plain")
        );
    }

    #[test]
    fn interrupted_tool_stream_releases_no_calls() {
        let decoder = OpenCodeGoDecoder::new("ses_interrupted");
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let bytes = fixture("interrupted_tool_call.sse");
        let (update, previews) = feed(&mut session, &bytes, 5);
        assert_eq!(update, SessionUpdate::Pending);
        assert!(previews.contains(&Preview::Tool("{\"path\":\"a\"".to_string())));
        let error = stopped(session.finish());
        assert_eq!(error.stop, Stop::Transient);
        assert_eq!(error.code.as_deref(), Some("early_eof"));
        // Sticky failure on further EOF/input.
        assert!(matches!(session.finish(), SessionUpdate::Stopped(_)));
        assert!(matches!(
            session.push(b"data: [DONE]\n\n", &|_| {}),
            SessionUpdate::Stopped(_)
        ));
    }

    #[test]
    fn completed_call_without_done_still_yields_no_calls() {
        let stream = sse_chunks(&[json!({
            "id": "c1",
            "choices": [{
                "index": 0,
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_1",
                        "type": "function",
                        "function": {"name": "read", "arguments": "{\"path\":\"a\"}"}
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        })]);
        let stream = String::from_utf8(stream)
            .expect("utf8")
            .replace("data: [DONE]\n\n", "");
        let decoder = OpenCodeGoDecoder::new("ses_no_done");
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let (update, _) = feed(&mut session, stream.as_bytes(), 11);
        assert_eq!(update, SessionUpdate::Pending);
        let error = stopped(session.finish());
        assert_eq!(error.stop, Stop::Transient);
        assert_eq!(error.code.as_deref(), Some("early_eof"));
    }

    #[test]
    fn quota_stream_failure_is_limit_without_leaking_provider_text() {
        let decoder = OpenCodeGoDecoder::new("ses_quota");
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let bytes = fixture("quota_error.sse");
        let (update, _) = feed(&mut session, &bytes, 4);
        let error = stopped(update);
        assert_eq!(error.stop, Stop::Limit);
        assert_eq!(error.code.as_deref(), Some("insufficient_quota"));
        assert!(!error_text(&error).contains("secret"));
        assert!(!format!("{error:?}").contains("secret"));
        assert!(matches!(session.finish(), SessionUpdate::Stopped(_)));
    }

    #[test]
    fn malformed_or_incomplete_tool_streams_release_no_calls() {
        let decoder = OpenCodeGoDecoder::new("ses_bad_call");
        let cases: Vec<(&str, Vec<Value>, Stop, &str)> = vec![
            (
                "missing finish reason",
                vec![json!({
                    "id": "c1",
                    "choices": [{"index": 0, "delta": {"content": "hi"}, "finish_reason": null}]
                })],
                Stop::Failed,
                "missing_finish_reason",
            ),
            (
                "tool_calls finish with no calls",
                vec![json!({
                    "id": "c1",
                    "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
                })],
                Stop::Failed,
                "missing_tool_calls",
            ),
            (
                "missing id",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "type": "function",
                                "function": {"name": "read", "arguments": "{}"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
                    }),
                ],
                Stop::Failed,
                "incomplete_tool_call",
            ),
            (
                "missing name",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_1",
                                "type": "function",
                                "function": {"arguments": "{}"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
                    }),
                ],
                Stop::Failed,
                "incomplete_tool_call",
            ),
            (
                "empty arguments",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_1",
                                "type": "function",
                                "function": {"name": "read", "arguments": ""}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
                    }),
                ],
                Stop::Failed,
                "malformed_call_arguments",
            ),
            (
                "invalid arguments json",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_1",
                                "type": "function",
                                "function": {"name": "read", "arguments": "{"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
                    }),
                ],
                Stop::Failed,
                "malformed_call_arguments",
            ),
            (
                "duplicate call ids",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [
                                {
                                    "index": 0,
                                    "id": "call_dup",
                                    "type": "function",
                                    "function": {"name": "read", "arguments": "{}"}
                                },
                                {
                                    "index": 1,
                                    "id": "call_dup",
                                    "type": "function",
                                    "function": {"name": "write", "arguments": "{}"}
                                }
                            ]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
                    }),
                ],
                Stop::Failed,
                "inconsistent_call",
            ),
            (
                "changed call id",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_1",
                                "type": "function",
                                "function": {"name": "read", "arguments": "{\"a\":"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_2",
                                "function": {"arguments": "1}"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                ],
                Stop::Failed,
                "inconsistent_call",
            ),
            (
                "changed call name",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_1",
                                "type": "function",
                                "function": {"name": "read", "arguments": "{"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "function": {"name": "write", "arguments": "}"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                ],
                Stop::Failed,
                "inconsistent_call",
            ),
            (
                "stop finish with calls",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_1",
                                "type": "function",
                                "function": {"name": "read", "arguments": "{}"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
                    }),
                ],
                Stop::Failed,
                "inconsistent_finish_reason",
            ),
            (
                "length finish",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_1",
                                "type": "function",
                                "function": {"name": "read", "arguments": "{\"path\":"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "length"}]
                    }),
                ],
                Stop::Truncated,
                "length",
            ),
            (
                "content filter finish",
                vec![json!({
                    "id": "c1",
                    "choices": [{"index": 0, "delta": {}, "finish_reason": "content_filter"}]
                })],
                Stop::Failed,
                "content_filter",
            ),
            (
                "tool fragment after finish reason",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_1",
                                "type": "function",
                                "function": {"name": "read", "arguments": "{"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "function": {"arguments": "}"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                ],
                Stop::Failed,
                "delta_after_finish",
            ),
        ];
        for (name, chunks, expected_stop, expected_code) in cases {
            let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
            let bytes = sse_chunks(&chunks);
            let (update, _) = feed(&mut session, &bytes, 9);
            let error = stopped(update);
            assert_eq!(error.stop, expected_stop, "{name}: stop");
            assert_eq!(error.code.as_deref(), Some(expected_code), "{name}: code");
        }

        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let (update, _) = feed(&mut session, b"data: {not json}\n\n", 4);
        let error = stopped(update);
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("malformed_event"));
    }

    fn sse_chunks(chunks: &[Value]) -> Vec<u8> {
        let mut body = String::new();
        for chunk in chunks {
            body.push_str("data: ");
            body.push_str(&chunk.to_string());
            body.push_str("\n\n");
        }
        body.push_str("data: [DONE]\n\n");
        body.into_bytes()
    }

    #[test]
    fn http_errors_map_go_statuses_and_preserve_only_safe_codes() {
        let decoder = OpenCodeGoDecoder::new("ses_http");
        let http_error = |status: u16, body: &[u8]| {
            let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
            session.http_error(status, body)
        };

        let error = http_error(
            401,
            br#"{"error":{"code":"invalid_api_key","type":"authentication_error","message":"secret auth hint"}}"#,
        );
        assert_eq!(error.stop, Stop::AuthDenied);
        assert_eq!(error.code.as_deref(), Some("invalid_api_key"));
        assert_eq!(error.http_status, Some(401));
        assert!(!error_text(&error).contains("secret"));

        let entitlement = fixture("entitlement_error.json");
        let error = http_error(403, &entitlement);
        assert_eq!(error.stop, Stop::AuthDenied);
        assert_eq!(error.code.as_deref(), Some("EntitlementError"));
        assert_eq!(error.http_status, Some(403));
        assert!(!error_text(&error).contains("OpenCode Go subscription required"));
        assert!(!format!("{error:?}").contains("OpenCode Go subscription required"));

        let error = http_error(
            402,
            br#"{"error":{"message":"secret insufficient balance detail"}}"#,
        );
        assert_eq!(error.stop, Stop::Limit);
        assert_eq!(error.code.as_deref(), Some("http_402"));
        assert_eq!(error.http_status, Some(402));
        assert!(!error_text(&error).contains("secret"));

        let rate_limit = fixture("rate_limit_error.json");
        let error = http_error(429, &rate_limit);
        assert_eq!(error.stop, Stop::Transient);
        assert_eq!(error.code.as_deref(), Some("rate_limit_exceeded"));
        assert_eq!(error.http_status, Some(429));
        assert!(!error_text(&error).contains("secret"));

        let quota = fixture("http_quota_error.json");
        let error = http_error(429, &quota);
        assert_eq!(error.stop, Stop::Limit);
        assert_eq!(error.code.as_deref(), Some("insufficient_quota"));
        assert_eq!(error.http_status, Some(429));
        assert!(!error_text(&error).contains("secret"));

        let error = http_error(503, b"service unavailable");
        assert_eq!(error.stop, Stop::Transient);
        assert_eq!(error.code.as_deref(), Some("http_503"));
        assert_eq!(error.http_status, Some(503));

        let error = http_error(
            400,
            br#"{"error":{"type":"weird_error","message":"secret detail"}}"#,
        );
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("http_400"));
        assert_eq!(error.http_status, Some(400));
        assert!(!error_text(&error).contains("secret"));
    }

    fn provider_client(
        catalog: Arc<StaticCatalog>,
        credentials: Arc<StaticCredentialSource>,
        transport: Arc<FixtureTransport>,
        decoder: OpenCodeGoDecoder,
    ) -> ProviderClient {
        ProviderClient::new(catalog, credentials, transport, Arc::new(decoder))
    }

    #[tokio::test]
    async fn provider_client_posts_exact_go_endpoint_with_isolated_api_key() {
        let decoder = OpenCodeGoDecoder::new("ses_stable_123");
        let resolved = resolved(ConnectionKind::ApiKey);
        let req = Request {
            effort: Default::default(),
            model: MODEL_ID.to_string(),
            connection: CONNECTION_ID.to_string(),
            input: vec![Message::Conversation(Entry::User("hi".to_string()))],
            tools: vec![],
        };
        let encoded = decoder.encode(&resolved, &req).expect("encode");
        let transport = Arc::new(FixtureTransport::new());
        let bytes = fixture("tool_calls_usage.sse");
        let chunks: Vec<Vec<u8>> = bytes.chunks(19).map(|chunk| chunk.to_vec()).collect();
        transport.expect(ExpectedRequest::stream(
            CONNECTION_ID,
            CHAT_COMPLETIONS_ENDPOINT,
            encoded.body.clone(),
            200,
            chunks,
        ));
        let catalog = Arc::new(StaticCatalog::new(vec![resolved]));
        let credentials = Arc::new(
            StaticCredentialSource::new()
                .with_credential(
                    CONNECTION_ID,
                    Credential::api_key(CONNECTION_ID, "oc_sk_fake_secret"),
                )
                .with_credential("other", Credential::api_key("other", "oc_sk_other_secret")),
        );
        let client = provider_client(catalog.clone(), credentials, transport.clone(), decoder);
        let previews = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = {
            let previews = Arc::clone(&previews);
            Arc::new(move |preview| previews.lock().unwrap().push(preview))
        };
        let reply = client
            .attempt(Arc::new(req), CancelToken::new(), sink)
            .await
            .expect("go response completes");
        assert_eq!(reply.text, "Let me check.");
        assert_eq!(reply.calls.len(), 2);
        assert_eq!(
            reply.metadata.as_ref().expect("metadata").connection,
            CONNECTION_ID
        );
        assert_eq!(
            reply.metadata.as_ref().expect("metadata").provider,
            PROVIDER
        );
        let seen = transport.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].connection_id, CONNECTION_ID);
        assert_eq!(seen[0].route, CHAT_COMPLETIONS_ENDPOINT);
        for header in [
            "authorization",
            "content-type",
            "accept",
            "x-opencode-session",
            "user-agent",
        ] {
            assert!(
                seen[0].header_names.iter().any(|name| name == header),
                "missing header {header}"
            );
        }
        assert!(!format!("{seen:?}").contains("oc_sk_fake_secret"));
        assert!(!format!("{reply:?}").contains("oc_sk_fake_secret"));
        assert_eq!(catalog.address_lookups(), 1);
        assert_eq!(catalog.alias_resolves(), 0);
        transport.check().expect("fixture satisfied");
    }

    #[tokio::test]
    async fn provider_client_rejects_wrong_credentials_before_sending() {
        let decoder = OpenCodeGoDecoder::new("ses_stable_123");
        let resolved = resolved(ConnectionKind::ApiKey);
        let req = Arc::new(Request {
            effort: Default::default(),
            model: MODEL_ID.to_string(),
            connection: CONNECTION_ID.to_string(),
            input: vec![Message::Conversation(Entry::User("hi".to_string()))],
            tools: vec![],
        });

        // Credential belongs to another connection.
        let transport = Arc::new(FixtureTransport::new());
        let catalog = Arc::new(StaticCatalog::new(vec![resolved.clone()]));
        let credentials = Arc::new(
            StaticCredentialSource::new()
                .with_credential(CONNECTION_ID, Credential::api_key("other", "oc_sk_wrong")),
        );
        let client = provider_client(catalog, credentials, transport.clone(), decoder.clone());
        let error = client
            .attempt(Arc::clone(&req), CancelToken::new(), Arc::new(|_| {}))
            .await
            .expect_err("wrong connection credential rejected");
        assert_eq!(error.stop, Stop::AuthDenied);
        assert_eq!(
            error.code.as_deref(),
            Some("credential_connection_mismatch")
        );
        assert!(transport.seen().is_empty());
        transport.check().expect("no transport call was made");

        // Subscription token kind is not accepted for an API-key connection.
        let transport = Arc::new(FixtureTransport::new());
        let catalog = Arc::new(StaticCatalog::new(vec![resolved]));
        let credentials = Arc::new(StaticCredentialSource::new().with_credential(
            CONNECTION_ID,
            Credential::subscription(CONNECTION_ID, "fake_subscription_token", "acct_local"),
        ));
        let client = provider_client(catalog, credentials, transport.clone(), decoder);
        let error = client
            .attempt(Arc::clone(&req), CancelToken::new(), Arc::new(|_| {}))
            .await
            .expect_err("subscription credential rejected for API-key connection");
        assert_eq!(error.stop, Stop::AuthDenied);
        assert_eq!(error.code.as_deref(), Some("credential_kind_mismatch"));
        assert!(transport.seen().is_empty());
        transport.check().expect("no transport call was made");
    }

    #[tokio::test]
    async fn provider_client_rejects_subscription_connection_before_sending() {
        let decoder = OpenCodeGoDecoder::new("ses_stable_123");
        let resolved = resolved(ConnectionKind::ChatGptSubscription);
        let req = Arc::new(Request {
            effort: Default::default(),
            model: MODEL_ID.to_string(),
            connection: CONNECTION_ID.to_string(),
            input: vec![Message::Conversation(Entry::User("hi".to_string()))],
            tools: vec![],
        });
        let transport = Arc::new(FixtureTransport::new());
        let catalog = Arc::new(StaticCatalog::new(vec![resolved]));
        let credentials = Arc::new(StaticCredentialSource::new().with_credential(
            CONNECTION_ID,
            Credential::subscription(CONNECTION_ID, "fake_subscription_token", "acct_local"),
        ));
        let client = provider_client(catalog, credentials, transport.clone(), decoder);
        let error = client
            .attempt(req, CancelToken::new(), Arc::new(|_| {}))
            .await
            .expect_err("subscription connection rejected by encoder");
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("unsupported_connection_kind"));
        assert_eq!(error.provider.as_deref(), Some(PROVIDER));
        assert_eq!(error.connection.as_deref(), Some(CONNECTION_ID));
        assert!(transport.seen().is_empty());
        transport.check().expect("no transport call was made");
    }

    #[tokio::test]
    async fn provider_client_maps_go_http_entitlement_error_without_leaking_text() {
        let decoder = OpenCodeGoDecoder::new("ses_stable_123");
        let resolved = resolved(ConnectionKind::ApiKey);
        let req = Request {
            effort: Default::default(),
            model: MODEL_ID.to_string(),
            connection: CONNECTION_ID.to_string(),
            input: vec![Message::Conversation(Entry::User("hi".to_string()))],
            tools: vec![],
        };
        let encoded = decoder.encode(&resolved, &req).expect("encode");
        let body = fixture("entitlement_error.json");
        let transport = Arc::new(FixtureTransport::new());
        transport.expect(ExpectedRequest::stream(
            CONNECTION_ID,
            CHAT_COMPLETIONS_ENDPOINT,
            encoded.body,
            403,
            vec![body],
        ));
        let catalog = Arc::new(StaticCatalog::new(vec![resolved]));
        let credentials = Arc::new(StaticCredentialSource::new().with_credential(
            CONNECTION_ID,
            Credential::api_key(CONNECTION_ID, "oc_sk_fake_secret"),
        ));
        let client = provider_client(catalog, credentials, transport.clone(), decoder);
        let error = client
            .attempt(Arc::new(req), CancelToken::new(), Arc::new(|_| {}))
            .await
            .expect_err("Go entitlement error");
        assert_eq!(error.stop, Stop::AuthDenied);
        assert_eq!(error.code.as_deref(), Some("EntitlementError"));
        assert_eq!(error.http_status, Some(403));
        assert_eq!(error.provider.as_deref(), Some(PROVIDER));
        assert_eq!(error.connection.as_deref(), Some(CONNECTION_ID));
        assert!(!error_text(&error).contains("OpenCode Go subscription required"));
        transport.check().expect("fixture satisfied");
    }

    #[tokio::test]
    async fn provider_client_rejects_miswired_openai_api_key_route_before_sending() {
        let decoder = OpenCodeGoDecoder::new("ses_stable_123");
        let mut miswired = resolved(ConnectionKind::ApiKey);
        miswired.provider = crate::providers::catalog::OPENAI_PROVIDER.to_string();
        miswired.connection_id = crate::providers::catalog::API_KEY_CONNECTION_ID.to_string();
        let connection = miswired.connection_id.clone();
        let req = Arc::new(Request {
            effort: Default::default(),
            model: MODEL_ID.to_string(),
            connection: connection.clone(),
            input: vec![Message::Conversation(Entry::User("hi".to_string()))],
            tools: vec![],
        });
        let transport = Arc::new(FixtureTransport::new());
        let catalog = Arc::new(StaticCatalog::new(vec![miswired]));
        let credentials = Arc::new(StaticCredentialSource::new().with_credential(
            &connection,
            Credential::api_key(&connection, "oc_sk_wrong_route"),
        ));
        let client = provider_client(catalog, credentials, transport.clone(), decoder);
        let error = client
            .attempt(req, CancelToken::new(), Arc::new(|_| {}))
            .await
            .expect_err("OpenAI API-key route must not reach the Go endpoint");
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("unsupported_provider"));
        assert_eq!(
            error.provider.as_deref(),
            Some(crate::providers::catalog::OPENAI_PROVIDER)
        );
        assert!(transport.seen().is_empty());
        transport.check().expect("no transport call was made");
    }

    // ----- Reasoning continuation and effort mapping -----------------------

    fn effort_for(level: EffortLevel) -> ResolvedEffort {
        crate::effort::resolve_for_route(
            PROVIDER,
            crate::effort::OPENCODE_GO_COMPLETIONS,
            MODEL_ID,
            EffortChoice::Level(level),
            ResolveMode::Explicit,
        )
        .expect("Go route supports this level")
    }

    fn native(native: NativeEffort) -> ResolvedEffort {
        ResolvedEffort {
            native,
            ..Default::default()
        }
    }

    fn read_tool() -> Vec<Definition> {
        request().tools
    }

    fn replay_with(model: &str, payload: Vec<Value>) -> ProviderReplay {
        ProviderReplay {
            version: 1,
            provider: PROVIDER.to_string(),
            connection: CONNECTION_ID.to_string(),
            model: model.to_string(),
            payload,
        }
    }

    fn reasoning_replay(reasoning: &str) -> ProviderReplay {
        replay_with(MODEL_ID, vec![json!({"reasoning_content": reasoning})])
    }

    fn assistant(text: &str, calls: Vec<Call>, replay: Option<ProviderReplay>) -> Message {
        Message::Conversation(Entry::Assistant(Reply {
            text: text.to_string(),
            effort: None,
            replay,
            calls,
            usage: None,
            metadata: None,
        }))
    }

    fn read_call() -> Vec<Call> {
        vec![Call {
            id: "call_read_1".to_string(),
            name: "read".to_string(),
            args: "{\"path\":\"a.txt\"}".to_string(),
        }]
    }

    fn user(text: &str) -> Message {
        Message::Conversation(Entry::User(text.to_string()))
    }

    fn encode_with(
        effort: ResolvedEffort,
        input: Vec<Message>,
        tools: Vec<Definition>,
    ) -> Result<Value, ModelError> {
        let decoder = OpenCodeGoDecoder::new("ses_effort");
        let req = Request {
            effort,
            model: MODEL_ID.to_string(),
            connection: CONNECTION_ID.to_string(),
            input,
            tools,
        };
        let encoded = decoder.encode(&resolved(ConnectionKind::ApiKey), &req)?;
        Ok(serde_json::from_slice(&encoded.body).expect("json body"))
    }

    fn tool_stream_chunks() -> Vec<Value> {
        vec![
            json!({"id":"chatcmpl_go_r","model":MODEL_ID,"choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"Need to read. "},"finish_reason":null}]}),
            json!({"id":"chatcmpl_go_r","model":MODEL_ID,"choices":[{"index":0,"delta":{"reasoning_content":"Use the read tool."},"finish_reason":null}]}),
            json!({"id":"chatcmpl_go_r","model":MODEL_ID,"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_read_1","type":"function","function":{"name":"read","arguments":"{\"path\":"}}]},"finish_reason":null}]}),
            json!({"id":"chatcmpl_go_r","model":MODEL_ID,"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.txt\"}"}}]},"finish_reason":"tool_calls"}]}),
            json!({"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}),
        ]
    }

    #[test]
    fn streamed_reasoning_becomes_versioned_replay_for_tool_and_text_turns() {
        let decoder = OpenCodeGoDecoder::new("ses_replay");
        let tool_bytes = sse_chunks(&tool_stream_chunks());
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let (update, previews) = feed(&mut session, &tool_bytes, 11);
        let reply = completed(update);
        assert_eq!(reply.text, "");
        assert_eq!(reply.calls.len(), 1);
        assert_eq!(
            reply.replay,
            Some(reasoning_replay("Need to read. Use the read tool."))
        );
        assert!(
            previews
                .iter()
                .all(|preview| !matches!(preview, Preview::Text(text) if text.contains("Need"))),
            "reasoning must never be previewed as answer text"
        );

        let text_bytes = sse_chunks(&[
            json!({"model":MODEL_ID,"choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"Plain."},"finish_reason":null}]}),
            json!({"model":MODEL_ID,"choices":[{"index":0,"delta":{"content":"Done."},"finish_reason":"stop"}]}),
        ]);
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let reply = completed(feed(&mut session, &text_bytes, 64).0);
        assert_eq!(reply.text, "Done.");
        assert_eq!(reply.replay, Some(reasoning_replay("Plain.")));

        let plain_bytes = sse_chunks(&[
            json!({"model":MODEL_ID,"choices":[{"index":0,"delta":{"content":"Hi."},"finish_reason":"stop"}]}),
        ]);
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let reply = completed(feed(&mut session, &plain_bytes, 64).0);
        assert_eq!(reply.replay, None, "no reasoning means no replay");
    }

    #[test]
    fn cancelled_or_truncated_reasoning_streams_produce_no_replay() {
        let decoder = OpenCodeGoDecoder::new("ses_partial");
        // The stream ends after the tool call but before [DONE].
        let bytes = sse_chunks(&tool_stream_chunks());
        let without_done = &bytes[..bytes.len() - "data: [DONE]\n\n".len()];
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let (update, _) = feed(&mut session, without_done, 9);
        assert_eq!(update, SessionUpdate::Pending);
        let error = stopped(session.finish());
        assert_eq!(error.code.as_deref(), Some("early_eof"));

        // Output-limit truncation after reasoning.
        let truncated = sse_chunks(&[
            json!({"model":MODEL_ID,"choices":[{"index":0,"delta":{"reasoning_content":"partial"},"finish_reason":"length"}]}),
        ]);
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let error = stopped(feed(&mut session, &truncated, 32).0);
        assert_eq!(error.stop, Stop::Truncated);
    }

    #[test]
    fn explicit_effort_maps_to_deepseek_thinking_controls() {
        let tools = read_tool();
        let cases = [
            (EffortLevel::Low, Some("low")),
            (EffortLevel::High, Some("high")),
            (EffortLevel::Max, Some("max")),
            (EffortLevel::Off, None),
        ];
        for (level, reasoning) in cases {
            let body =
                encode_with(effort_for(level), vec![user("hi")], tools.clone()).expect("encode");
            match reasoning {
                Some(reasoning) => {
                    assert_eq!(body["thinking"], json!({"type": "enabled"}), "{level:?}");
                    assert_eq!(body["reasoning_effort"], json!(reasoning), "{level:?}");
                }
                None => {
                    assert_eq!(body["thinking"], json!({"type": "disabled"}), "{level:?}");
                    assert!(body.get("reasoning_effort").is_none(), "{level:?}");
                }
            }
        }
    }

    #[test]
    fn omitted_effort_keeps_tool_thinking_disabled_unless_history_is_replayed() {
        let tools = read_tool();
        // A fresh tool-bearing conversation keeps the historical disabled mode.
        let body = encode_with(
            native(NativeEffort::Omitted),
            vec![user("hi")],
            tools.clone(),
        )
        .expect("encode");
        assert_eq!(body["thinking"], json!({"type": "disabled"}));

        // Replayed history on every assistant turn is safe for thinking.
        let input = vec![
            user("hi"),
            assistant("Hello.", vec![], Some(reasoning_replay("Greeting."))),
            user("read a.txt"),
            assistant(
                "Checking.",
                read_call(),
                Some(reasoning_replay("Need to read.")),
            ),
            Message::Conversation(Entry::Tool(Outcome::new(
                "call_read_1",
                Status::Succeeded,
                "file body",
            ))),
        ];
        let body = encode_with(native(NativeEffort::Omitted), input.clone(), tools.clone())
            .expect("encode");
        assert!(body.get("thinking").is_none(), "provider default when safe");
        let messages = body["messages"].as_array().expect("messages");
        assert_eq!(messages[1]["reasoning_content"], json!("Greeting."));
        assert_eq!(messages[3]["reasoning_content"], json!("Need to read."));

        // Without tools, Omitted sends no thinking field, whatever the history.
        let body = encode_with(native(NativeEffort::Omitted), input, vec![]).expect("encode");
        assert!(body.get("thinking").is_none());
    }

    #[test]
    fn explicit_effort_fills_unreplayable_turns_with_empty_reasoning() {
        let tools = read_tool();
        let foreign = [
            // Turn with tool calls but no replay, for example from another provider.
            assistant("Checking.", read_call(), None),
            // Replay from another model on the same connection.
            assistant(
                "Checking.",
                read_call(),
                Some(replay_with(
                    "deepseek-other",
                    vec![json!({"reasoning_content": "x"})],
                )),
            ),
            // Replay from another provider.
            assistant(
                "Checking.",
                read_call(),
                Some(ProviderReplay {
                    provider: "openai".to_string(),
                    ..reasoning_replay("x")
                }),
            ),
            // Payload that does not match the version-1 shape.
            assistant(
                "Checking.",
                read_call(),
                Some(replay_with(
                    MODEL_ID,
                    vec![
                        json!({"reasoning_content": "a"}),
                        json!({"reasoning_content": "b"}),
                    ],
                )),
            ),
        ];
        for previous in foreign {
            let input = vec![user("read a.txt"), previous.clone()];

            // Thinking enabled: the turn is filled with "", never with foreign content.
            let body = encode_with(effort_for(EffortLevel::High), input.clone(), tools.clone())
                .expect("explicit effort still encodes");
            assert_eq!(body["thinking"], json!({"type": "enabled"}));
            assert_eq!(body["reasoning_effort"], json!("high"));
            assert_eq!(body["messages"][1]["reasoning_content"], json!(""));
            assert_eq!(
                body["messages"][1]["tool_calls"][0]["id"],
                json!("call_read_1")
            );

            // Without tools the same fill applies, since thinking is still enabled.
            let body = encode_with(effort_for(EffortLevel::High), input.clone(), vec![])
                .expect("no tools encodes");
            assert_eq!(body["messages"][1]["reasoning_content"], json!(""));

            // Effort off disables thinking and sends no reasoning field for the turn.
            let body = encode_with(effort_for(EffortLevel::Off), input, tools.clone())
                .expect("off encodes");
            assert_eq!(body["thinking"], json!({"type": "disabled"}));
            assert!(body["messages"][1].get("reasoning_content").is_none());
        }
    }

    #[test]
    fn reply_without_reasoning_then_tool_request_is_accepted_at_explicit_effort() {
        // The model returned no reasoning for an earlier turn, then a tool
        // request follows at a non-off effort.
        let input = vec![
            user("read a.txt"),
            assistant("Checking.", read_call(), None),
            Message::Conversation(Entry::Tool(Outcome::new(
                "call_read_1",
                Status::Succeeded,
                "file body",
            ))),
            user("summarize"),
        ];
        let body = encode_with(effort_for(EffortLevel::Max), input, read_tool())
            .expect("no reasoning on a prior turn must not block the request");
        assert_eq!(body["thinking"], json!({"type": "enabled"}));
        assert_eq!(body["reasoning_effort"], json!("max"));
        let messages = body["messages"].as_array().expect("messages");
        assert_eq!(messages[1]["role"], json!("assistant"));
        assert_eq!(messages[1]["reasoning_content"], json!(""));
        assert_eq!(messages[2]["role"], json!("tool"));
        assert_eq!(messages[2]["tool_call_id"], json!("call_read_1"));
    }

    #[test]
    fn omitted_effort_with_foreign_tool_history_disables_thinking() {
        let input = vec![
            user("read a.txt"),
            assistant(
                "Checking.",
                read_call(),
                Some(replay_with(
                    "deepseek-other",
                    vec![json!({"reasoning_content": "x"})],
                )),
            ),
        ];
        let body = encode_with(native(NativeEffort::Omitted), input, read_tool()).expect("encode");
        assert_eq!(body["thinking"], json!({"type": "disabled"}));
        assert!(body["messages"][1].get("reasoning_content").is_none());
    }

    #[test]
    fn unsupported_budget_effort_is_rejected_before_send() {
        let error = encode_with(native(NativeEffort::Budget(2048)), vec![user("hi")], vec![])
            .expect_err("budgets are not a DeepSeek control");
        assert_eq!(error.code.as_deref(), Some("unsupported_effort"));
    }

    #[tokio::test]
    async fn reasoning_reply_round_trips_into_next_request_with_effort() {
        let decoder = OpenCodeGoDecoder::new("ses_round_trip");
        let resolved = resolved(ConnectionKind::ApiKey);
        let effort = effort_for(EffortLevel::High);
        let transport = Arc::new(FixtureTransport::new());
        let catalog = Arc::new(StaticCatalog::new(vec![resolved.clone()]));
        let credentials = Arc::new(StaticCredentialSource::new().with_credential(
            CONNECTION_ID,
            Credential::api_key(CONNECTION_ID, "oc_sk_fake_secret"),
        ));
        let client = provider_client(catalog, credentials, transport.clone(), decoder.clone());

        // Step 1: reasoning plus a tool call, at high effort.
        let first = Request {
            effort: effort.clone(),
            model: MODEL_ID.to_string(),
            connection: CONNECTION_ID.to_string(),
            input: vec![user("read a.txt")],
            tools: read_tool(),
        };
        let first_body = decoder.encode(&resolved, &first).expect("encode first");
        let first_json: Value = serde_json::from_slice(&first_body.body).unwrap();
        assert_eq!(first_json["thinking"], json!({"type": "enabled"}));
        assert_eq!(first_json["reasoning_effort"], json!("high"));
        transport.expect(ExpectedRequest::stream(
            CONNECTION_ID,
            CHAT_COMPLETIONS_ENDPOINT,
            first_body.body.clone(),
            200,
            sse_chunks(&tool_stream_chunks())
                .chunks(17)
                .map(|chunk| chunk.to_vec())
                .collect(),
        ));
        let reply = client
            .attempt(Arc::new(first), CancelToken::new(), Arc::new(|_| {}))
            .await
            .expect("tool reply completes");
        assert_eq!(reply.calls.len(), 1);
        assert_eq!(
            reply.replay,
            Some(reasoning_replay("Need to read. Use the read tool."))
        );

        // Step 2: saved turns, including a text-only turn with its own replay.
        let input = vec![
            user("hi"),
            assistant("Hello.", vec![], Some(reasoning_replay("Greeting."))),
            user("read a.txt"),
            Message::Conversation(Entry::Assistant(reply.clone())),
            Message::Conversation(Entry::Tool(Outcome::new(
                "call_read_1",
                Status::Succeeded,
                "file body",
            ))),
        ];
        let second = Request {
            effort,
            model: MODEL_ID.to_string(),
            connection: CONNECTION_ID.to_string(),
            input,
            tools: read_tool(),
        };
        let second_body = decoder.encode(&resolved, &second).expect("encode second");
        transport.expect(ExpectedRequest::stream(
            CONNECTION_ID,
            CHAT_COMPLETIONS_ENDPOINT,
            second_body.body.clone(),
            200,
            sse_chunks(&[json!({"model":MODEL_ID,"choices":[{"index":0,"delta":{"content":"Done."},"finish_reason":"stop"}]})])
                .chunks(64)
                .map(|chunk| chunk.to_vec())
                .collect(),
        ));
        client
            .attempt(Arc::new(second), CancelToken::new(), Arc::new(|_| {}))
            .await
            .expect("next request completes");

        let seen = transport.seen();
        assert_eq!(seen.len(), 2);
        let captured: Value = serde_json::from_slice(&seen[1].body).expect("captured json");
        assert_eq!(captured["thinking"], json!({"type": "enabled"}));
        assert_eq!(captured["reasoning_effort"], json!("high"));
        let messages = captured["messages"].as_array().expect("messages");
        assert_eq!(messages[1]["reasoning_content"], json!("Greeting."));
        assert_eq!(messages[3]["content"], json!(""));
        assert_eq!(
            messages[3]["reasoning_content"],
            json!("Need to read. Use the read tool.")
        );
        assert_eq!(messages[3]["tool_calls"][0]["id"], json!("call_read_1"));
        transport.check().expect("fixtures satisfied");
    }
}
