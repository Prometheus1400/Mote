//! Phase 4B: the single OpenAI Responses adapter serving both the
//! API-key connection and the ChatGPT-subscription (plan) connection
//! (ADR 0066). It implements the fallible [`ProviderDecoder`] /
//! [`DecodeSession`] pair from `src/providers.rs`: encoding is done
//! once per attempt by the shared client, and a fresh session decodes
//! one attempt's SSE byte stream.
//!
//! Invariants this adapter owns:
//!
//! * Both kinds post to `/v1/responses` with `stream: true` and
//!   `store: false`. Instructions travel in the top-level
//!   `instructions` member (the plan route refuses system-role input
//!   items); conversation history is encoded as Responses input items
//!   preserving user/assistant text, tool call IDs, names and raw
//!   argument strings, and tool outcomes as `function_call_output`.
//! * Function tools are encoded exactly as resolved: API-key requests
//!   carry a top-level `tools` array; subscription requests carry no
//!   top-level tools but one grouped `additional_tools` input item
//!   (the plan preview requires namespaces or `additional_tools`
//!   grouping for function tools). Web search is a top-level tool that
//!   the provider runs. Schemas are parsed as JSON and
//!   embedded verbatim as `parameters`; an unparseable schema fails
//!   encoding before anything is sent.
//! * A reply becomes executable only on an explicit
//!   `response.completed` event whose response reports status
//!   `completed` and carries its authoritative `output` array.
//!   When the provider ran a server tool such as web search, that
//!   array can be empty and the items arrive only through
//!   `response.output_item.done`; those complete items stand in for
//!   it then, never streamed deltas. Parseable JSON or EOF alone
//!   never completes, stream previews are never promoted into a
//!   reply, and call arguments are never
//!   synthesized: a completed call item whose `status` (when
//!   present) is not `completed`, or whose `arguments` are missing,
//!   empty, or not a string, rejects the whole completion.
//!   Fragmented calls are assembled by item/call identity across
//!   interleaved deltas, cross-checked against the completed
//!   response's output (item ids and output positions included),
//!   and discarded on any failure (truncation,
//!   disconnect/EOF, malformed or inconsistent completion, failure
//!   events, limits): a failed session yields [`SessionUpdate::Stopped`]
//!   carrying no reply at all, so nothing can be dispatched.
//! * Failure classification preserves the provider's raw error code
//!   (sanitized by [`ModelError`]) alongside a typed [`Stop`]:
//!   plan/API-key limits => [`Stop::Limit`], context-length codes =>
//!   [`Stop::ContextOverflow`], incomplete `max_output_tokens` =>
//!   [`Stop::Truncated`], identified server/unavailable failures =>
//!   [`Stop::Transient`], rejected credentials =>
//!   [`Stop::AuthDenied`], invalid requests and any other
//!   unidentified stream failure => [`Stop::Failed`] (fail closed:
//!   only identified transient failures are retried, ADR 0037).
//!   Provider message text is never copied into
//!   errors. Subscription codes are the exact siwc 0.1.0
//!   `plan::Refusal` codes (see `classify_code`).
//!
//! Extension history entries are bookkeeping owned by their writers,
//! not conversation items; they are not sent to the provider (the
//! context layer turns anything model-facing into instructions or
//! conversation items before building a [`Request`]).

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Map, Value, json};

use crate::contracts::{
    Call, Definition, Entry, Message, ModelError, Preview, ProviderMetadata, ProviderReplay, Reply,
    Request, Source, Stop, ToolPreview, Usage,
};
use crate::effort::{EffortLevel, NativeEffort};
use crate::images;
use crate::providers::{
    ConnectionKind, DecodeSession, EffortRoute, EncodedRequest, ProviderDecoder, RequestAuth,
    ResolvedModel, SessionUpdate, default_http_error, early_eof, encode_json,
};

/// The one route both connection kinds post to.
pub const RESPONSES_ROUTE: &str = "/v1/responses";

/// Upper bound on one SSE frame's accumulated `data:` payload. A frame
/// larger than this is a malformed stream, not a longer wait.
const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// Event types that decide the attempt's fate. When the SSE `event:`
/// name and the JSON `type` disagree for one of these, the stream is
/// malformed (mirrors siwc's decisive-event check).
const DECISIVE_EVENTS: [&str; 4] = [
    "response.completed",
    "response.incomplete",
    "response.failed",
    "error",
];

/// The OpenAI adapter. Stateless; one instance serves every resolved
/// OpenAI model on either connection kind. Phase 4E wires it into the
/// production [`crate::providers::ProviderClient`].
#[derive(Clone, Debug, Default)]
pub struct OpenAiDecoder;

impl OpenAiDecoder {
    pub fn new() -> OpenAiDecoder {
        OpenAiDecoder
    }
}

impl ProviderDecoder for OpenAiDecoder {
    fn encode(
        &self,
        resolved: &ResolvedModel,
        req: &Request,
    ) -> Result<EncodedRequest, ModelError> {
        encode_request(resolved, req)
    }

    fn session(&self, resolved: &ResolvedModel) -> Box<dyn DecodeSession> {
        Box::new(OpenAiSession::new(resolved))
    }
}

// ---------------------------------------------------------------------------
// Encoding.
// ---------------------------------------------------------------------------

fn encode_request(resolved: &ResolvedModel, req: &Request) -> Result<EncodedRequest, ModelError> {
    Ok(EncodedRequest {
        route: RESPONSES_ROUTE.to_string(),
        headers: vec![
            ("content-type".to_string(), "application/json".to_string()),
            ("accept".to_string(), "text/event-stream".to_string()),
        ],
        auth: RequestAuth::Bearer,
        body: encode_json(encode_body(resolved, req)?)?,
    })
}

/// The Responses request body, also used for configured endpoints.
pub(super) fn encode_body(
    resolved: &ResolvedModel,
    req: &Request,
) -> Result<Map<String, Value>, ModelError> {
    let model = if !resolved.model_id.is_empty() {
        resolved.model_id.clone()
    } else {
        req.model.clone()
    };
    if model.is_empty() {
        return Err(ModelError::with_code(
            Stop::Failed,
            "invalid_model",
            "resolved model id is empty",
        ));
    }

    let mut tools = encode_tools(&req.tools)?;
    let reasoning_effort = reasoning_effort_value(&req.effort.native)?;
    let (instructions, mut input) = encode_input(&req.input, resolved, &model)?;

    let mut body = serde_json::Map::new();
    body.insert("model".to_string(), Value::String(model.clone()));
    body.insert("stream".to_string(), Value::Bool(true));
    body.insert("store".to_string(), Value::Bool(false));
    if let Some(instructions) = instructions {
        body.insert("instructions".to_string(), Value::String(instructions));
    }
    let mut reasoning = Map::new();
    if let Some(effort) = reasoning_effort {
        // Encrypted continuation remains independent of readable summaries.
        reasoning.insert("effort".to_string(), json!(effort));
        body.insert(
            "include".to_string(),
            json!(["reasoning.encrypted_content"]),
        );
    }
    let reasoning_supported = EffortRoute::new(&resolved.provider, &resolved.kind)
        .built_in_support(&model)
        .levels()
        .is_some();
    if reasoning_effort.is_some_and(|effort| effort != "none")
        || (reasoning_effort.is_none() && reasoning_supported)
    {
        reasoning.insert("summary".to_string(), json!("auto"));
    }
    if !reasoning.is_empty() {
        body.insert("reasoning".to_string(), Value::Object(reasoning));
    }

    if resolved.kind == ConnectionKind::ChatGptSubscription {
        // Plan route: tools travel grouped in an additional_tools
        // input item, never as a top-level tools array.
        if !tools.is_empty() {
            let grouped = json!({
                "type": "additional_tools",
                "role": "developer",
                "tools": tools,
            });
            input.insert(0, grouped);
            tools.clear();
        }
    }
    if req.web_search {
        // The provider runs this one itself, on both connections.
        tools.push(json!({ "type": "web_search" }));
    }
    if !tools.is_empty() {
        body.insert("tools".to_string(), Value::Array(tools));
        body.insert("tool_choice".to_string(), Value::String("auto".to_string()));
    }

    body.insert("input".to_string(), Value::Array(input));
    Ok(body)
}

/// Encode tool definitions as Responses function tools, exactly as
/// resolved (`strict: false`: core schemas are not necessarily
/// strict-mode compatible, and rewriting them would change what the
/// model sees). Fails before sending on an unparseable or non-object
/// schema, an empty name, or a duplicate name.
fn encode_tools(definitions: &[Definition]) -> Result<Vec<Value>, ModelError> {
    let mut seen: HashSet<&str> = HashSet::with_capacity(definitions.len());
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
        if !seen.insert(name) {
            return Err(ModelError::with_code(
                Stop::Failed,
                "duplicate_tool_name",
                format!("duplicate tool definition `{name}`"),
            ));
        }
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
        let mut tool = json!({
            "type": "function",
            "name": definition.name,
            "parameters": schema,
            "strict": false,
        });
        if !definition.description.is_empty() {
            tool["description"] = json!(definition.description);
        }
        tools.push(tool);
    }
    Ok(tools)
}

/// Map the resolved native effort to the Responses `reasoning.effort`
/// value. `Omitted` lets the provider choose effort; the request can still
/// ask for a summary. A budget or boolean is not a Responses effort shape.
pub(super) fn reasoning_effort_value(
    native: &NativeEffort,
) -> Result<Option<&'static str>, ModelError> {
    match native {
        NativeEffort::Omitted => Ok(None),
        NativeEffort::Level(EffortLevel::Off) => Ok(Some("none")),
        NativeEffort::Level(EffortLevel::Minimal) => Ok(Some("minimal")),
        NativeEffort::Level(EffortLevel::Low) => Ok(Some("low")),
        NativeEffort::Level(EffortLevel::Medium) => Ok(Some("medium")),
        NativeEffort::Level(EffortLevel::High) => Ok(Some("high")),
        NativeEffort::Level(EffortLevel::XHigh) => Ok(Some("xhigh")),
        NativeEffort::Level(EffortLevel::Max) => Ok(Some("max")),
        NativeEffort::Boolean(_) | NativeEffort::Budget(_) => Err(ModelError::with_code(
            Stop::Failed,
            "unsupported_native_effort",
            "effort is not expressible as a Responses reasoning effort",
        )),
    }
}

/// True when `item` is a complete reasoning output item carrying the
/// encrypted continuation content this adapter replays.
fn is_replayable_reasoning(item: &Value) -> bool {
    item.get("type").and_then(Value::as_str) == Some("reasoning")
        && item
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| !id.is_empty())
        && item
            .get("encrypted_content")
            .and_then(Value::as_str)
            .is_some_and(|content| !content.is_empty())
        && item
            .get("status")
            .is_none_or(|status| status.as_str() == Some("completed"))
}

/// The reply's continuation payload, only when it validates for this
/// exact target (provider, connection and model) and every item is a
/// replayable reasoning item. Anything else is omitted, never coerced.
fn usable_replay<'a>(
    reply: &'a Reply,
    resolved: &ResolvedModel,
    model: &str,
) -> Option<&'a ProviderReplay> {
    let replay = reply.replay.as_ref()?;
    replay
        .validate_for(&resolved.provider, &resolved.connection_id, model)
        .ok()?;
    replay
        .payload
        .iter()
        .all(is_replayable_reasoning)
        .then_some(replay)
}

/// Encode the selected input. [`Message::Instruction`]s are joined in
/// order into the top-level instructions string; conversation entries
/// become Responses input items. Returns `(instructions, items)`.
fn encode_input(
    input: &[Message],
    resolved: &ResolvedModel,
    model: &str,
) -> Result<(Option<String>, Vec<Value>), ModelError> {
    let mut instructions: Vec<&str> = Vec::new();
    let mut items: Vec<Value> = Vec::new();
    for message in input {
        match message {
            Message::Instruction(text) => {
                if !text.is_empty() {
                    instructions.push(text);
                }
            }
            Message::Conversation(entry) => match entry {
                Entry::User(text) => {
                    items.push(json!({ "role": "user", "content": text.text }));
                }
                Entry::Message(message) => {
                    items.push(json!({ "role": "user", "content": message.for_model() }));
                }
                Entry::Assistant(reply) => {
                    // Reasoning items precede the turn's text and calls,
                    // the order the provider produced them in.
                    if let Some(replay) = usable_replay(reply, resolved, model) {
                        items.extend(replay.payload.iter().cloned());
                    }
                    if !reply.text.is_empty() {
                        items.push(json!({ "role": "assistant", "content": reply.text }));
                    }
                    for call in &reply.calls {
                        items.push(json!({
                            "type": "function_call",
                            "call_id": call.id,
                            "name": call.name,
                            "arguments": call.args,
                        }));
                    }
                }
                Entry::Tool(outcome) => {
                    let (text, images) = images::to_send(outcome);
                    let output = if images.is_empty() {
                        json!(text)
                    } else {
                        let mut parts = vec![json!({ "type": "input_text", "text": text })];
                        parts.extend(images.iter().map(|image| {
                            json!({
                                "type": "input_image",
                                "detail": "auto",
                                "image_url": image.url(),
                            })
                        }));
                        json!(parts)
                    };
                    items.push(json!({
                        "type": "function_call_output",
                        "call_id": outcome.id,
                        "output": output,
                    }));
                }
                // Bookkeeping, not conversation (see module docs).
                Entry::Extension(_) => {}
            },
        }
    }
    let instructions = if instructions.is_empty() {
        None
    } else {
        Some(instructions.join("\n\n"))
    };
    Ok((instructions, items))
}

// ---------------------------------------------------------------------------
// Failure classification.
// ---------------------------------------------------------------------------

/// Raw codes (or code substrings where noted) that mean the serving
/// plan/quota is exhausted: [`Stop::Limit`], never retried, never
/// rerouted to another connection or credential.
const LIMIT_SUBSTRINGS: [&str; 6] = [
    "insufficient_quota",
    "usage_limit",
    "plan_limit",
    "limit_reached",
    "credit_balance_exhausted",
    "subscription_sharing_usage_limit_exceeded",
];

/// Codes meaning the input does not fit the model's context window.
const OVERFLOW_CODES: [&str; 4] = [
    "context_length_exceeded",
    "context_window_exceeded",
    "max_input_tokens",
    "input_too_large",
];

/// Codes identifying a rejected credential, independent of any HTTP
/// status: [`Stop::AuthDenied`], never retried.
const AUTH_CODES: [&str; 4] = [
    "invalid_api_key",
    "invalid_authentication",
    "invalid_credential",
    "invalid_credentials",
];

/// Codes identifying a request the provider rejected as invalid:
/// [`Stop::Failed`], never retried (the same request would fail
/// identically).
const INVALID_REQUEST_CODES: [&str; 3] =
    ["invalid_request", "invalid_request_error", "bad_request"];

/// Codes identifying a server-side failure that may succeed on a
/// retry: the only stream codes classified [`Stop::Transient`]
/// (ADR 0037 retries identified transient failures only).
const TRANSIENT_CODES: [&str; 8] = [
    "server_error",
    "internal_server_error",
    "api_error",
    "overloaded_error",
    "service_unavailable",
    "temporarily_unavailable",
    "rate_limit_error",
    "rate_limit_exceeded",
];

/// Classify one provider error code (stream failure or HTTP error body)
/// into a typed stop, preserving the raw code. `status` is the HTTP
/// status when there is one (HTTP failures only). Provider message
/// text never enters the error.
fn classify_code(code: Option<&str>, status: Option<u16>) -> ModelError {
    let code_value: Option<String> = code.map(str::to_string);
    if let Some(error) = recognized_code_error(code, status) {
        return error;
    }
    // No recognized code: the HTTP status (when present) decides, via
    // the shared HTTP mapping, preserving any raw code. Without a
    // status the failure is unidentified and fails closed as
    // [`Stop::Failed`] — only identified transient failures retry
    // (ADR 0037) — preserving any raw code that was supplied.
    match status {
        Some(status) => {
            let mut error = default_http_error(status, b"");
            if let Some(code) = code_value {
                // `default_http_error` already preserved limit codes
                // when they classified as limits; keep other raw codes.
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
        None => failed_error(code_value, None),
    }
}

/// Status-independent classification for codes that positively
/// identify the failure family: plan refusals, overflow, limits,
/// rejected credentials, invalid requests, and identified
/// server-side (transient) failures. Returns `None` when the code
/// identifies nothing, leaving the caller to apply the HTTP status
/// mapping or fail closed.
fn recognized_code_error(code: Option<&str>, status: Option<u16>) -> Option<ModelError> {
    let code_value: Option<String> = code.map(str::to_string);
    // Exact siwc 0.1.0 plan refusal codes.
    match code {
        Some("subscription_sharing_usage_limit_exceeded") => {
            return Some(limit_error(code_value, status));
        }
        Some("subscription_sharing_user_not_eligible")
        | Some("chatpass_v2_scope_not_authorized")
        | Some("chatpass_v2_invalid_authorization_context")
        | Some("subscription_sharing_invalid_user") => {
            return Some(auth_error(code_value, status));
        }
        Some("subscription_sharing_usage_unavailable")
        | Some("subscription_sharing_user_unavailable") => {
            // siwc keeps an unavailable-by-code reason only on 429/5xx;
            // other statuses are decided by the status itself.
            if status.is_none_or(|s| s == 429 || (500..600).contains(&s)) {
                return Some(transient_error(code_value, status));
            }
            return None;
        }
        Some("subscription_sharing_unsupported_capability")
        | Some("subscription_sharing_route_not_supported") => {
            return Some(failed_error(code_value, status));
        }
        _ => {}
    }
    let code = code?;
    if OVERFLOW_CODES.contains(&code) {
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
    if LIMIT_SUBSTRINGS.iter().any(|limit| code.contains(limit)) {
        return Some(limit_error(code_value, status));
    }
    if AUTH_CODES.contains(&code) {
        return Some(auth_error(code_value, status));
    }
    if INVALID_REQUEST_CODES.contains(&code) {
        return Some(failed_error(code_value, status));
    }
    if TRANSIENT_CODES.contains(&code) {
        return Some(transient_error(code_value, status));
    }
    None
}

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

/// Extract the error code only (never any message text) from a provider
/// error object/value: `{"error":{"code":…}}` or a top-level `code`.
fn extract_code(value: &Value) -> Option<String> {
    let source = value
        .get("error")
        .filter(|error| error.is_object())
        .unwrap_or(value);
    source
        .get("code")
        .and_then(Value::as_str)
        .map(str::to_string)
}

// ---------------------------------------------------------------------------
// Incremental SSE decoding.
// ---------------------------------------------------------------------------

/// One streamed function call being assembled. Keyed by item id (the
/// identity delta events carry); `output_index` is the fallback key.
#[derive(Clone, Debug, Default)]
struct Fragment {
    item_id: Option<String>,
    call_id: Option<String>,
    name: Option<String>,
    output_index: Option<u64>,
    args: String,
    final_args: Option<String>,
}

/// Incremental decoder for one Responses attempt. Buffers arbitrary
/// byte splits, frames SSE events, assembles text and interleaved
/// fragmented calls, and completes only on explicit
/// `response.completed` evidence.
pub struct OpenAiSession {
    resolved: ResolvedModel,
    buf: Vec<u8>,
    event_name: Option<String>,
    data_lines: Vec<String>,
    data_bytes: usize,
    first_line: bool,
    response_id: Option<String>,
    text: String,
    /// Identity/start of the text part currently being streamed
    /// into `text`; `output_text.done` reports one part's text, not
    /// the cumulative text of earlier items.
    text_part_key: Option<String>,
    text_part_start: usize,
    text_part_done: bool,
    /// Readable summaries, keyed by output item and summary part in wire order.
    summaries: BTreeMap<(u64, u64), String>,
    /// Complete items from `response.output_item.done`, keyed by output
    /// position. Used only when `response.completed` carries an empty
    /// `output` array, as it does after a server tool such as web search.
    done_items: BTreeMap<u64, Value>,
    fragments: Vec<Fragment>,
    fragment_keys: HashMap<String, usize>,
    terminal: Option<Result<Reply, ModelError>>,
}

impl OpenAiSession {
    pub fn new(resolved: &ResolvedModel) -> OpenAiSession {
        OpenAiSession {
            resolved: resolved.clone(),
            buf: Vec::new(),
            event_name: None,
            data_lines: Vec::new(),
            data_bytes: 0,
            first_line: true,
            response_id: None,
            text: String::new(),
            text_part_key: None,
            text_part_start: 0,
            text_part_done: false,
            summaries: BTreeMap::new(),
            done_items: BTreeMap::new(),
            fragments: Vec::new(),
            fragment_keys: HashMap::new(),
            terminal: None,
        }
    }

    fn stop(&mut self, error: ModelError) -> Result<Reply, ModelError> {
        let end = Err(error);
        self.terminal = Some(end.clone());
        end
    }

    fn complete(&mut self, reply: Reply) -> Result<Reply, ModelError> {
        let end = Ok(reply);
        self.terminal = Some(end.clone());
        end
    }

    /// Drain every complete line currently buffered. Returns the
    /// terminal update if a dispatched event produced one.
    fn drain_lines(&mut self, emit: &dyn Fn(Preview)) -> Option<Result<Reply, ModelError>> {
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
            line.pop(); // the '\n'
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if let Some(update) = self.process_line(&line, emit) {
                return Some(update);
            }
        }
    }

    fn process_line(
        &mut self,
        line: &[u8],
        emit: &dyn Fn(Preview),
    ) -> Option<Result<Reply, ModelError>> {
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
            // "id:" / "retry:" and unknown fields carry no payload here.
            _ => {}
        }
        None
    }

    fn dispatch_event(&mut self, emit: &dyn Fn(Preview)) -> Option<Result<Reply, ModelError>> {
        let event_name = self.event_name.take();
        let data_lines = std::mem::take(&mut self.data_lines);
        self.data_bytes = 0;
        if data_lines.is_empty() {
            // A decisive event name with no payload cannot be trusted.
            return match event_name.as_deref() {
                Some(name)
                    if DECISIVE_EVENTS.contains(&name)
                        && name != "error"
                        && name != "response.failed" =>
                {
                    Some(self.stop(malformed(
                        "malformed_event",
                        "decisive provider event carried no data",
                    )))
                }
                _ => None,
            };
        }
        let data = data_lines.join("\n");
        if data.trim() == "[DONE]" {
            return None;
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
        self.process_event(event_name.as_deref(), &value, emit)
    }

    fn process_event(
        &mut self,
        event_name: Option<&str>,
        value: &Value,
        emit: &dyn Fn(Preview),
    ) -> Option<Result<Reply, ModelError>> {
        let obj = value.as_object();
        let kind = obj
            .and_then(|obj| obj.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("");

        // Decisive SSE-name vs JSON-type disagreement is malformed.
        if let Some(name) = event_name
            && DECISIVE_EVENTS.contains(&name)
            && name != kind
        {
            return Some(self.stop(malformed(
                "malformed_event",
                "provider event name and type disagree",
            )));
        }

        // Track the response identity; lifecycle events must agree.
        if let Some(response) = value.get("response")
            && let Some(id) = response.get("id").and_then(Value::as_str)
            && !id.is_empty()
        {
            match &self.response_id {
                None => self.response_id = Some(id.to_string()),
                Some(known) if known == id => {}
                Some(_) => {
                    return Some(self.stop(malformed(
                        "inconsistent_response_id",
                        "provider events name different responses",
                    )));
                }
            }
        }

        match kind {
            "response.completed" => self.on_completed(value),
            "response.incomplete" => self.on_incomplete(value),
            "response.failed" => {
                let code = value
                    .get("response")
                    .and_then(|response| response.get("error"))
                    .and_then(extract_code)
                    .or_else(|| extract_code(value));
                let error_type = value
                    .get("response")
                    .and_then(|response| response.get("error"))
                    .and_then(|error| error.get("type"))
                    .and_then(Value::as_str);
                Some(self.stop(classify_stream_failure(code, error_type)))
            }
            "error" => {
                let code = extract_code(value);
                let error_type = value
                    .get("error")
                    .and_then(|error| error.get("type"))
                    .and_then(Value::as_str)
                    .or_else(|| value.get("type").and_then(Value::as_str));
                Some(self.stop(classify_stream_failure(code, error_type)))
            }
            "response.reasoning_summary_text.delta"
            | "response.reasoning_summary_text.done"
            | "response.reasoning_summary_part.done" => {
                if let (Some(output), Some(index)) = (
                    value.get("output_index").and_then(Value::as_u64),
                    value.get("summary_index").and_then(Value::as_u64),
                ) {
                    let (text, append) = match kind {
                        "response.reasoning_summary_text.delta" => {
                            (value.get("delta").and_then(Value::as_str), true)
                        }
                        "response.reasoning_summary_text.done" => {
                            (value.get("text").and_then(Value::as_str), false)
                        }
                        _ => (value.get("part").and_then(summary_text), false),
                    };
                    if let Some(text) = text {
                        let part = self.summaries.entry((output, index)).or_default();
                        if append {
                            part.push_str(text);
                        } else {
                            *part = text.to_string();
                        }
                        emit(Preview::Thinking(join_summaries(&self.summaries)));
                    }
                }
                None
            }
            "response.output_text.delta" => {
                if let Some(delta) = value.get("delta").and_then(Value::as_str) {
                    let key = text_part_key(value);
                    if key != self.text_part_key || self.text_part_done {
                        self.text_part_key = key;
                        self.text_part_start = self.text.len();
                        self.text_part_done = false;
                    }
                    self.text.push_str(delta);
                    emit(Preview::Text(self.text.clone()));
                }
                None
            }
            "response.output_text.done" => {
                if let Some(part_text) = value.get("text").and_then(Value::as_str) {
                    // `done` carries this part's full text only;
                    // compare against the slice streamed for the
                    // current part, not all earlier items in `text`.
                    let key = text_part_key(value);
                    if key != self.text_part_key {
                        self.text_part_key = key;
                        self.text_part_start = self.text.len();
                        self.text_part_done = false;
                    }
                    let current = self.text[self.text_part_start..].to_string();
                    if current.is_empty() {
                        self.text.push_str(part_text);
                        emit(Preview::Text(self.text.clone()));
                    } else if current != part_text {
                        return Some(self.stop(malformed(
                            "inconsistent_text",
                            "completed text differs from streamed text",
                        )));
                    }
                    self.text_part_done = true;
                }
                None
            }
            "response.output_item.added" => {
                if let Some(item) = value.get("item")
                    && item.get("type").and_then(Value::as_str) == Some("function_call")
                {
                    let index = fragment_index(self, value, item);
                    self.touch_fragment(index, value, item);
                }
                None
            }
            "response.function_call_arguments.delta" => {
                let item_id = value
                    .get("item_id")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let output_index = value.get("output_index").and_then(Value::as_u64);
                let index = self.fragment_for_delta(item_id.as_deref(), output_index);
                if let Some(fragment) = self.fragments.get_mut(index)
                    && let Some(delta) = value.get("delta").and_then(Value::as_str)
                {
                    fragment.args.push_str(delta);
                    if let Some(name) = &fragment.name {
                        emit(Preview::Tool(ToolPreview::new(name, &fragment.args)));
                    }
                }
                None
            }
            "response.function_call_arguments.done" => {
                let item_id = value
                    .get("item_id")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let output_index = value.get("output_index").and_then(Value::as_u64);
                let index = self.fragment_for_delta(item_id.as_deref(), output_index);
                let args = value.get("arguments").and_then(Value::as_str);
                let name = value
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if let Some(fragment) = self.fragments.get_mut(index) {
                    if let Some(name) = name {
                        if let Some(known) = &fragment.name {
                            if *known != name {
                                return Some(self.stop(malformed(
                                    "inconsistent_call",
                                    "call name changed during streaming",
                                )));
                            }
                        } else {
                            fragment.name = Some(name);
                        }
                    }
                    if let Some(args) = args {
                        if !fragment.args.is_empty() && fragment.args != args {
                            return Some(self.stop(malformed(
                                "inconsistent_call_arguments",
                                "completed call arguments differ from streamed arguments",
                            )));
                        }
                        if fragment.args.is_empty() {
                            fragment.args = args.to_string();
                        }
                        fragment.final_args = Some(args.to_string());
                    }
                }
                None
            }
            "response.output_item.done" => {
                if let Some(item) = value.get("item") {
                    if let Some(index) = value.get("output_index").and_then(Value::as_u64) {
                        self.done_items.insert(index, item.clone());
                    }
                    match item.get("type").and_then(Value::as_str) {
                        Some("function_call") => {
                            let index = fragment_index(self, value, item);
                            if let Some(update) = self.check_item(index, item) {
                                return Some(update);
                            }
                            self.touch_fragment(index, value, item);
                        }
                        Some("reasoning") => {
                            if let Some(index) = value.get("output_index").and_then(Value::as_u64)
                                && replace_summaries(&mut self.summaries, index, item)
                            {
                                emit(Preview::Thinking(join_summaries(&self.summaries)));
                            }
                        }
                        _ => {}
                    }
                }
                None
            }
            _ if obj.is_some() && value.get("error").is_some() => {
                let code = extract_code(value);
                let error_type = value
                    .get("error")
                    .and_then(|error| error.get("type"))
                    .and_then(Value::as_str);
                Some(self.stop(classify_stream_failure(code, error_type)))
            }
            // Raw reasoning is not displayable. Lifecycle, content-part
            // and unknown events are informational only.
            _ => None,
        }
    }

    fn fragment_for_delta(&mut self, item_id: Option<&str>, output_index: Option<u64>) -> usize {
        if let Some(item_id) = item_id
            && let Some(index) = self.fragment_keys.get(item_id)
        {
            return *index;
        }
        if let Some(output_index) = output_index
            && let Some(fragment) = self
                .fragments
                .iter()
                .find(|fragment| fragment.output_index == Some(output_index))
        {
            return self
                .fragments
                .iter()
                .position(|candidate| std::ptr::eq(candidate, fragment))
                .unwrap_or(0);
        }
        let key = match (item_id, output_index) {
            (Some(item_id), _) => item_id.to_string(),
            (None, Some(output_index)) => format!("output:{output_index}"),
            (None, None) => format!("fragment:{}", self.fragments.len()),
        };
        let index = self.fragments.len();
        self.fragments.push(Fragment {
            item_id: item_id.map(str::to_string),
            output_index,
            ..Fragment::default()
        });
        self.fragment_keys.insert(key, index);
        index
    }

    /// Validate an `output_item.done` call item against the fragment
    /// assembled so far (name/args consistency).
    fn check_item(&mut self, index: usize, item: &Value) -> Option<Result<Reply, ModelError>> {
        let fragment = self.fragments.get(index)?;
        if let Some(name) = item.get("name").and_then(Value::as_str)
            && let Some(known) = &fragment.name
            && known != name
        {
            return Some(self.stop(malformed(
                "inconsistent_call",
                "call name changed during streaming",
            )));
        }
        if let Some(args) = item.get("arguments").and_then(Value::as_str)
            && !fragment.args.is_empty()
            && !args.is_empty()
            && fragment.args != args
        {
            return Some(self.stop(malformed(
                "inconsistent_call_arguments",
                "completed call arguments differ from streamed arguments",
            )));
        }
        None
    }

    fn touch_fragment(&mut self, index: usize, event: &Value, item: &Value) {
        let output_index = event.get("output_index").and_then(Value::as_u64);
        let item_id = item.get("id").and_then(Value::as_str).map(str::to_string);
        let call_id = item
            .get("call_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        let name = item.get("name").and_then(Value::as_str).map(str::to_string);
        let args = item
            .get("arguments")
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Some(item_id) = &item_id {
            self.fragment_keys.entry(item_id.clone()).or_insert(index);
        }
        if let Some(fragment) = self.fragments.get_mut(index) {
            if fragment.item_id.is_none() {
                fragment.item_id = item_id;
            }
            if fragment.call_id.is_none() {
                fragment.call_id = call_id;
            }
            if fragment.name.is_none() {
                fragment.name = name;
            }
            if fragment.output_index.is_none() {
                fragment.output_index = output_index;
            }
            if let Some(args) = args {
                if fragment.args.is_empty() && !args.is_empty() {
                    fragment.args = args.clone();
                }
                fragment.final_args = Some(args);
            }
        }
    }

    fn on_incomplete(&mut self, value: &Value) -> Option<Result<Reply, ModelError>> {
        let reason = value
            .get("response")
            .and_then(|response| response.get("incomplete_details"))
            .and_then(|details| details.get("reason"))
            .and_then(Value::as_str);
        let error = match reason {
            Some("content_filter") => ModelError::with_code(
                Stop::Failed,
                "content_filter",
                "provider stopped the response for content reasons",
            ),
            Some("max_output_tokens") => ModelError::with_code(
                Stop::Truncated,
                "max_output_tokens",
                "response was truncated at the output token limit",
            ),
            Some(other) => {
                ModelError::with_code(Stop::Truncated, other, "response ended incomplete")
            }
            None => ModelError::with_code(
                Stop::Truncated,
                "incomplete_response",
                "response ended incomplete",
            ),
        };
        Some(self.stop(error))
    }

    fn on_completed(&mut self, value: &Value) -> Option<Result<Reply, ModelError>> {
        let response = value.get("response");
        let status = response
            .and_then(|response| response.get("status"))
            .and_then(Value::as_str);
        if status != Some("completed") {
            return Some(self.stop(malformed(
                "malformed_completion",
                "completion event did not report a completed status",
            )));
        }
        // A completed envelope carrying a non-null error is not a
        // completion, whatever its output array contains.
        let envelope_error = response
            .and_then(|response| response.get("error"))
            .filter(|error| !error.is_null())
            .or_else(|| value.get("error").filter(|error| !error.is_null()));
        if envelope_error.is_some() {
            return Some(self.stop(malformed(
                "malformed_completion",
                "completed response carries an error",
            )));
        }
        let response_id = response
            .and_then(|response| response.get("id"))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .or_else(|| self.response_id.clone());
        let model = response
            .and_then(|response| response.get("model"))
            .and_then(Value::as_str)
            .filter(|model| !model.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| self.resolved.model_id.clone());

        // The completed response must carry its authoritative output
        // array; streamed text/fragments are never promoted into a
        // reply on their own, and arguments are never synthesized.
        let Some(output) = response.and_then(|response| response.get("output")) else {
            return Some(self.stop(malformed(
                "malformed_completion",
                "completed response carries no output array",
            )));
        };
        let Some(items) = output.as_array() else {
            return Some(self.stop(malformed(
                "malformed_completion",
                "completion output is not an array",
            )));
        };
        // After a server tool such as web search, the completed response
        // carries an empty output array and the items arrived only through
        // `response.output_item.done`. Those complete items are the
        // authoritative output then; streamed deltas are still checked
        // against their text below.
        let from_done: Vec<Value>;
        let items: &[Value] = if items.is_empty() && !self.done_items.is_empty() {
            from_done = self.done_items.values().cloned().collect();
            &from_done
        } else {
            items
        };
        let mut text = String::new();
        let mut sources = Vec::new();
        let mut final_calls: Vec<FinalCall> = Vec::new();
        // Replay is independent of the readable summary. It requires
        // complete reasoning items that all precede visible output.
        let mut reasoning: Vec<Value> = Vec::new();
        let mut replay_faithful = true;
        let mut seen_visible_output = false;
        for (index, item) in items.iter().enumerate() {
            if !item.is_object() {
                return Some(self.stop(malformed(
                    "malformed_completion",
                    "completed output item is not an object",
                )));
            }
            match item.get("type").and_then(Value::as_str) {
                Some("reasoning") => {
                    replace_summaries(&mut self.summaries, index as u64, item);
                    if seen_visible_output || !is_replayable_reasoning(item) {
                        replay_faithful = false;
                    } else {
                        reasoning.push(item.clone());
                    }
                }
                Some("message") => {
                    seen_visible_output = true;
                    // An explicitly incomplete message, a message
                    // with no content, or a malformed content part
                    // rejects the whole completion -- including any
                    // call item already collected -- rather than
                    // dispatching a partial reply.
                    if let Some(status) = item.get("status")
                        && status.as_str() != Some("completed")
                    {
                        return Some(self.stop(malformed(
                            "malformed_completion",
                            "completed response carries a message item that is not completed",
                        )));
                    }
                    let Some(content) = item.get("content") else {
                        return Some(self.stop(malformed(
                            "malformed_completion",
                            "completed message carries no content",
                        )));
                    };
                    let Some(parts) = content.as_array() else {
                        return Some(self.stop(malformed(
                            "malformed_completion",
                            "completed message content is not an array",
                        )));
                    };
                    for part in parts {
                        if !part.is_object() {
                            return Some(self.stop(malformed(
                                "malformed_completion",
                                "completed message part is not an object",
                            )));
                        }
                        match part.get("type").and_then(Value::as_str) {
                            Some("output_text") => {
                                let Some(part_text) = part.get("text").and_then(Value::as_str)
                                else {
                                    return Some(self.stop(malformed(
                                        "malformed_completion",
                                        "completed text part carries no text",
                                    )));
                                };
                                text.push_str(part_text);
                                let cited = part.get("annotations").and_then(Value::as_array);
                                for citation in cited.into_iter().flatten() {
                                    if citation.get("type").and_then(Value::as_str)
                                        == Some("url_citation")
                                    {
                                        Source::collect(&mut sources, citation);
                                    }
                                }
                            }
                            Some("refusal") => {
                                return Some(self.stop(malformed(
                                    "content_refusal",
                                    "provider refused part of the response",
                                )));
                            }
                            Some(_) => {
                                return Some(self.stop(malformed(
                                    "malformed_completion",
                                    "completed message carries an unknown content part",
                                )));
                            }
                            None => {
                                return Some(self.stop(malformed(
                                    "malformed_completion",
                                    "completed message part carries no type",
                                )));
                            }
                        }
                    }
                }
                Some("function_call") => {
                    seen_visible_output = true;
                    if let Some(status) = item.get("status")
                        && status.as_str() != Some("completed")
                    {
                        return Some(self.stop(malformed(
                            "incomplete_call_item",
                            "completed response carries a call item that is not completed",
                        )));
                    }
                    let Some(args) = item
                        .get("arguments")
                        .and_then(Value::as_str)
                        .filter(|args| !args.is_empty())
                    else {
                        return Some(self.stop(malformed(
                            "malformed_call_arguments",
                            "completed call arguments are missing, empty, or not a string",
                        )));
                    };
                    let Some(call_id) = item
                        .get("call_id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                    else {
                        return Some(self.stop(malformed(
                            "malformed_completion",
                            "completed call is missing its call id",
                        )));
                    };
                    let Some(name) = item
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())
                    else {
                        return Some(self.stop(malformed(
                            "malformed_completion",
                            "completed call is missing its name",
                        )));
                    };
                    final_calls.push(FinalCall {
                        call: Call {
                            id: call_id.to_string(),
                            name: name.to_string(),
                            args: args.to_string(),
                        },
                        item_id: item.get("id").and_then(Value::as_str).map(str::to_string),
                        index,
                    });
                }
                // An item with no type, or a tool-shaped item this
                // adapter does not execute, is malformed tool output:
                // silently dropping it would accept a partial reply.
                // Reasoning items are handled above as continuation
                // material; other typed items carry no reply.
                Some(other) if other.contains("tool") || other.contains("function") => {
                    return Some(self.stop(malformed(
                        "malformed_completion",
                        "completed response carries an unsupported tool item",
                    )));
                }
                Some(_) => {}
                None => {
                    return Some(self.stop(malformed(
                        "malformed_completion",
                        "completed output item carries no type",
                    )));
                }
            }
        }

        // Cross-check streamed accumulation against the completion:
        // text, call names, arguments, and — wherever both sides
        // carry them — item ids and output positions.
        if !self.text.is_empty() && self.text != text {
            return Some(self.stop(malformed(
                "inconsistent_text",
                "completed text differs from streamed text",
            )));
        }
        if let Err(error) = check_fragments(&self.fragments, &final_calls) {
            return Some(self.stop(error));
        }
        if let Err(error) = check_calls(&final_calls) {
            return Some(self.stop(error));
        }
        let calls: Vec<Call> = final_calls
            .into_iter()
            .map(|final_call| final_call.call)
            .collect();

        let usage = response
            .and_then(|response| response.get("usage"))
            .map(|usage| {
                let number = |value: &Value, key: &str| value.get(key).and_then(Value::as_u64);
                Usage {
                    input_tokens: number(usage, "input_tokens"),
                    output_tokens: number(usage, "output_tokens"),
                    total_tokens: number(usage, "total_tokens"),
                    reasoning_tokens: usage
                        .get("output_tokens_details")
                        .and_then(|details| details.get("reasoning_tokens"))
                        .and_then(Value::as_u64),
                    cached_tokens: usage
                        .get("input_tokens_details")
                        .and_then(|details| details.get("cached_tokens"))
                        .and_then(Value::as_u64),
                }
            });

        // Origin is the resolved route the request was pinned to; a
        // snapshot name in the response must not orphan the continuation.
        let replay = (replay_faithful && !reasoning.is_empty()).then(|| ProviderReplay {
            version: 1,
            provider: self.resolved.provider.clone(),
            connection: self.resolved.connection_id.clone(),
            model: self.resolved.model_id.clone(),
            payload: reasoning,
        });

        Some(self.complete(Reply {
            thinking: join_summaries(&self.summaries),
            sources,
            text,
            effort: None,
            replay: replay.map(Box::new),
            calls,
            usage,
            metadata: Some(Box::new(ProviderMetadata {
                provider: self.resolved.provider.clone(),
                model,
                connection: self.resolved.connection_id.clone(),
                response_id,
            })),
        }))
    }
}

struct FinalCall {
    call: Call,
    item_id: Option<String>,
    index: usize,
}

/// A completion must match every streamed call on identity, position, name and arguments.
fn check_fragments(fragments: &[Fragment], final_calls: &[FinalCall]) -> Result<(), ModelError> {
    for fragment in fragments {
        let matched = fragment
            .call_id
            .as_ref()
            .and_then(|id| final_calls.iter().find(|fc| &fc.call.id == id))
            .or_else(|| {
                fragment.item_id.as_ref().and_then(|id| {
                    final_calls
                        .iter()
                        .find(|fc| fc.item_id.as_deref() == Some(id.as_str()))
                })
            });
        let Some(matched) = matched else {
            // Every fragment represents a streamed call; a
            // completion that omits it is partial, even when the
            // streamed fragments never learned the call id.
            return Err(malformed(
                "inconsistent_call",
                "completed response omits a streamed call",
            ));
        };
        if let (Some(streamed_id), Some(final_id)) = (&fragment.item_id, &matched.item_id)
            && streamed_id != final_id
        {
            return Err(malformed(
                "inconsistent_call",
                "call item id changed between streaming and completion",
            ));
        }
        if let Some(output_index) = fragment.output_index
            && output_index != matched.index as u64
        {
            return Err(malformed(
                "inconsistent_call",
                "call item moved output position between streaming and completion",
            ));
        }
        if let Some(name) = &fragment.name
            && *name != matched.call.name
        {
            return Err(malformed(
                "inconsistent_call",
                "call name changed during streaming",
            ));
        }
        let streamed = fragment
            .final_args
            .as_deref()
            .filter(|args| !args.is_empty())
            .unwrap_or(&fragment.args);
        if !streamed.is_empty() && streamed != matched.call.args {
            return Err(malformed(
                "inconsistent_call_arguments",
                "completed call arguments differ from streamed arguments",
            ));
        }
    }
    Ok(())
}

/// Every completed call has a unique call id and arguments that parse as JSON.
fn check_calls(final_calls: &[FinalCall]) -> Result<(), ModelError> {
    // Validate every completed call before it can be dispatched:
    // unique call IDs and parseable JSON arguments, preserved
    // exactly as completed. Well-formed but schema-invalid
    // arguments complete here; tool validation at dispatch
    // rejects those, and the decoder never rewrites them.
    let mut seen_ids: HashSet<&str> = HashSet::with_capacity(final_calls.len());
    for final_call in final_calls {
        let call = &final_call.call;
        if !seen_ids.insert(call.id.as_str()) {
            return Err(malformed(
                "inconsistent_call",
                "completed response repeats a call id",
            ));
        }
        if serde_json::from_str::<Value>(&call.args).is_err() {
            return Err(malformed(
                "malformed_call_arguments",
                "completed call arguments are not valid JSON",
            ));
        }
    }
    Ok(())
}

fn summary_text(part: &Value) -> Option<&str> {
    (part.get("type")?.as_str()? == "summary_text").then_some(part.get("text")?.as_str()?)
}

fn replace_summaries(
    summaries: &mut BTreeMap<(u64, u64), String>,
    output: u64,
    item: &Value,
) -> bool {
    let Some(parts) = item.get("summary").and_then(Value::as_array) else {
        return false;
    };
    summaries.retain(|&(index, _), _| index != output);
    summaries.extend(parts.iter().enumerate().filter_map(|(index, part)| {
        Some(((output, index as u64), summary_text(part)?.to_string()))
    }));
    true
}

fn join_summaries(summaries: &BTreeMap<(u64, u64), String>) -> String {
    summaries
        .values()
        .map(String::as_str)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Identity of the text part an `output_text` delta/done event
/// belongs to, from whichever of item/output/content indices the
/// event carries; `None` when it carries none.
fn text_part_key(value: &Value) -> Option<String> {
    let item_id = value.get("item_id").and_then(Value::as_str).unwrap_or("");
    let output_index = value.get("output_index").and_then(Value::as_u64);
    let content_index = value.get("content_index").and_then(Value::as_u64);
    if item_id.is_empty() && output_index.is_none() && content_index.is_none() {
        return None;
    }
    Some(format!("{item_id}|{output_index:?}|{content_index:?}"))
}

fn fragment_index(session: &mut OpenAiSession, event: &Value, item: &Value) -> usize {
    let item_id = item.get("id").and_then(Value::as_str);
    if let Some(item_id) = item_id
        && let Some(index) = session.fragment_keys.get(item_id)
    {
        return *index;
    }
    if let Some(output_index) = event.get("output_index").and_then(Value::as_u64)
        && let Some(fragment) = session
            .fragments
            .iter()
            .find(|fragment| fragment.output_index == Some(output_index))
    {
        let index = session
            .fragments
            .iter()
            .position(|candidate| std::ptr::eq(candidate, fragment))
            .unwrap_or(0);
        if let Some(item_id) = item_id {
            session
                .fragment_keys
                .entry(item_id.to_string())
                .or_insert(index);
        }
        return index;
    }
    let index = session.fragments.len();
    session.fragments.push(Fragment {
        item_id: item_id.map(str::to_string),
        output_index: event.get("output_index").and_then(Value::as_u64),
        ..Fragment::default()
    });
    if let Some(item_id) = item_id {
        session.fragment_keys.insert(item_id.to_string(), index);
    }
    index
}

/// Classify a stream-level failure (`response.failed`, `error`, bare
/// error objects). The provider's message text is never read.
fn classify_stream_failure(code: Option<String>, error_type: Option<&str>) -> ModelError {
    // A recognized raw code decides first (plan, limit, overflow,
    // auth, invalid-request, server families).
    if let Some(error) = recognized_code_error(code.as_deref(), None) {
        return error;
    }
    // Otherwise the error `type` identifies the family. The raw code
    // is preserved when one was supplied; the type itself is the
    // preserved code only when no code was supplied. Anything else
    // — unknown type, unknown code, or neither — fails closed as
    // [`Stop::Failed`]: retrying an unidentified failure would replay
    // a request that may fail identically (ADR 0037).
    let preserved = |kind: &str| code.clone().or_else(|| Some(kind.to_string()));
    match error_type {
        Some(kind @ ("authentication_error" | "permission_error")) => {
            auth_error(preserved(kind), None)
        }
        Some(kind @ "invalid_request_error") => failed_error(preserved(kind), None),
        Some(kind @ ("server_error" | "api_error" | "overloaded_error" | "rate_limit_error")) => {
            transient_error(preserved(kind), None)
        }
        _ => failed_error(code, None),
    }
}

impl DecodeSession for OpenAiSession {
    fn push(&mut self, chunk: &[u8], emit: &dyn Fn(Preview)) -> SessionUpdate {
        if let Some(terminal) = &self.terminal {
            return terminal.clone().into();
        }
        self.buf.extend_from_slice(chunk);
        match self.drain_lines(emit) {
            Some(end) => end.into(),
            None => SessionUpdate::Pending,
        }
    }

    fn finish(&mut self) -> Result<Reply, ModelError> {
        if let Some(terminal) = &self.terminal {
            return terminal.clone();
        }
        // Flush any unterminated final line/event, then decide: only
        // an explicit completion already recorded counts as success.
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
        self.stop(early_eof())
    }

    fn http_error(&mut self, status: u16, body: &[u8]) -> ModelError {
        if self.resolved.kind == ConnectionKind::ChatGptSubscription {
            // Exact siwc plan codes first; `classify_code` falls back
            // to the shared status mapping (via default_http_error)
            // for everything else.
            if let Ok(value) = serde_json::from_slice::<Value>(body)
                && let Some(code) = extract_code(&value)
            {
                let mapped = classify_code(Some(&code), Some(status));
                // classify_code treats unknown codes through the
                // shared mapping and re-attaches the raw code.
                return mapped;
            }
        }
        let mut error = default_http_error(status, body);
        if let Ok(value) = serde_json::from_slice::<Value>(body)
            && let Some(code) = extract_code(&value)
        {
            let mapped = classify_code(Some(&code), Some(status));
            // Keep the shared mapping's stop for generic statuses
            // but prefer the code-aware classification when it
            // recognized the code (limit/overflow/auth families).
            if mapped.stop != Stop::Transient || error.stop == Stop::Transient {
                // Preserve http_status already set by both paths.
                error = mapped;
            } else if error
                .code
                .as_deref()
                .is_some_and(|existing| existing.starts_with("http_"))
            {
                error = error.with_raw_code(code);
            }
        }
        error
    }
}

// ---------------------------------------------------------------------------
// Offline tests (ADR 0080): deterministic fixtures only, no network,
// no credentials. Missing fixtures fail the test.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{Limits, Outcome, Status};
    use crate::effort::ResolvedEffort;
    use std::cell::RefCell;
    use std::path::PathBuf;

    fn fixture(name: &str) -> Vec<u8> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/data/responses")
            .join(name);
        std::fs::read(&path)
            .unwrap_or_else(|err| panic!("missing responses fixture {}: {err}", path.display()))
    }

    fn resolved(kind: ConnectionKind) -> ResolvedModel {
        resolved_on(kind, "conn-1")
    }

    fn resolved_on(kind: ConnectionKind, connection: &str) -> ResolvedModel {
        ResolvedModel {
            effort_support: Default::default(),
            alias: "fast".to_string(),
            model_id: "gpt-fake".to_string(),
            connection_id: connection.to_string(),
            kind,
            provider: "openai".to_string(),
            limits: Limits {
                window: 1000,
                reserve: 100,
                framing: 10,
            },
        }
    }

    fn request() -> Request {
        let assistant = Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: "looking".to_string(),
            calls: vec![Call {
                id: "call_prev".to_string(),
                name: "read".to_string(),
                args: "{\"path\":\"a.txt\"}".to_string(),
            }],
            usage: None,
            metadata: None,
        };
        Request {
            web_search: false,
            effort: Default::default(),
            model: "gpt-fake".to_string(),
            connection: "conn-1".to_string(),
            input: vec![
                Message::Instruction("be brief".to_string()),
                Message::Conversation(Entry::User("read a.txt".into())),
                Message::Conversation(Entry::Assistant(assistant)),
                Message::Conversation(Entry::Tool(Outcome {
                    children: Vec::new(),
                    images: Vec::new(),
                    id: "call_prev".to_string(),
                    status: Status::Succeeded,
                    content: "contents".to_string(),
                })),
            ],
            tools: vec![Definition {
description: String::new(),
                availability: crate::contracts::Availability::Everywhere,
                name: "read".to_string(),
                schema: "{\"type\":\"object\",\"properties\":{\"path\":{\"type\":\"string\"}},\"required\":[\"path\"]}".to_string(),
            }],
        }
    }

    fn make_session(kind: ConnectionKind) -> OpenAiSession {
        OpenAiSession::new(&resolved(kind))
    }

    /// Feed `bytes` in fixed-size chunks; returns the final update and
    /// every preview emitted along the way.
    fn feed(
        session: &mut OpenAiSession,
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
        let collected = previews.into_inner();
        (update, collected)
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

    #[test]
    fn encode_api_key_top_level_tools_and_preserved_history() {
        let decoder = OpenAiDecoder::new();
        let encoded = decoder
            .encode(&resolved(ConnectionKind::ApiKey), &request())
            .expect("encode");
        assert_eq!(encoded.route, RESPONSES_ROUTE);
        assert!(
            encoded
                .headers
                .iter()
                .any(|(name, value)| name == "accept" && value == "text/event-stream")
        );
        let body: Value = serde_json::from_slice(&encoded.body).expect("body json");
        assert_eq!(body["model"], "gpt-fake");
        assert_eq!(body["stream"], true);
        assert_eq!(body["store"], false);
        assert_eq!(body["instructions"], "be brief");
        let tools = body["tools"].as_array().expect("top-level tools");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["type"], "function");
        assert_eq!(tools[0]["name"], "read");
        assert_eq!(tools[0]["parameters"]["required"], json!(["path"]));
        assert_eq!(
            tools[0]["parameters"]["properties"]["path"]["type"],
            "string"
        );
        let input = body["input"].as_array().expect("input array");
        assert_eq!(input.len(), 4);
        assert_eq!(input[0]["role"], "user");
        assert_eq!(input[0]["content"], "read a.txt");
        assert_eq!(input[1]["role"], "assistant");
        assert_eq!(input[1]["content"], "looking");
        assert_eq!(input[2]["type"], "function_call");
        // Assistant calls precede the tool outcome in the items list.
        let call_item = input
            .iter()
            .find(|item| item["type"] == "function_call")
            .expect("call item");
        assert_eq!(call_item["call_id"], "call_prev");
        assert_eq!(call_item["name"], "read");
        assert_eq!(call_item["arguments"], "{\"path\":\"a.txt\"}");
        let outcome_item = input
            .iter()
            .find(|item| item["type"] == "function_call_output")
            .expect("outcome item");
        assert_eq!(outcome_item["call_id"], "call_prev");
        assert_eq!(outcome_item["output"], "contents");
        assert!(
            input.iter().all(|item| item["type"] != "additional_tools"),
            "api-key requests do not group tools"
        );
    }

    #[test]
    fn a_web_search_is_a_top_level_tool_and_its_citations_are_the_sources() {
        for kind in [ConnectionKind::ApiKey, ConnectionKind::ChatGptSubscription] {
            let mut searching = request();
            searching.web_search = true;
            let encoded = OpenAiDecoder::new()
                .encode(&resolved(kind), &searching)
                .expect("encode");
            let body: Value = serde_json::from_slice(&encoded.body).expect("body json");
            let tools = body["tools"].as_array().expect("tools");
            assert_eq!(tools.last(), Some(&json!({ "type": "web_search" })));
        }
        let cite = |url: &str| json!({ "type": "url_citation", "url": url, "title": "A page" });
        let output = json!([
            { "type": "web_search_call", "id": "ws_1", "status": "completed",
              "action": { "type": "search", "query": "x" } },
            { "type": "message", "status": "completed", "content": [{
                "type": "output_text", "text": "Yes.",
                "annotations": [cite("https://a"), cite("https://b"), cite("https://a")],
            }] },
        ]);
        let stream = format!(
            "event: response.completed\ndata: {}\n\n",
            json!({ "type": "response.completed", "response": {
                "id": "resp_1", "status": "completed", "model": "gpt-fake", "output": output,
            } })
        );
        let reply = completed(run_stream(&stream, ConnectionKind::ApiKey));
        assert_eq!(reply.text, "Yes.");
        let urls: Vec<&str> = reply.sources.iter().map(|page| page.url.as_str()).collect();
        assert_eq!(urls, ["https://a", "https://b"]);
        assert_eq!(reply.sources[0].title, "A page");
    }

    #[test]
    fn encode_subscription_groups_tools_in_additional_tools() {
        let decoder = OpenAiDecoder::new();
        let encoded = decoder
            .encode(&resolved(ConnectionKind::ChatGptSubscription), &request())
            .expect("encode");
        let body: Value = serde_json::from_slice(&encoded.body).expect("body json");
        assert_eq!(body["stream"], true);
        assert_eq!(body["store"], false);
        assert_eq!(body["instructions"], "be brief");
        assert!(
            body.get("tools").is_none(),
            "subscription requests carry no top-level tools: {body}"
        );
        let input = body["input"].as_array().expect("input array");
        assert_eq!(input[0]["type"], "additional_tools");
        let grouped = input[0]["tools"].as_array().expect("grouped tools");
        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0]["name"], "read");
        assert_eq!(grouped[0]["parameters"]["required"], json!(["path"]));
        // History still follows, call IDs preserved.
        assert!(
            input
                .iter()
                .any(|item| item["type"] == "function_call" && item["call_id"] == "call_prev")
        );
    }

    #[test]
    fn encode_rejects_invalid_and_duplicate_schemas_before_sending() {
        let decoder = OpenAiDecoder::new();
        let model = resolved(ConnectionKind::ApiKey);

        let mut bad = request();
        bad.tools = vec![Definition {
            description: String::new(),
            availability: crate::contracts::Availability::Everywhere,
            name: "read".to_string(),
            schema: "{nope".to_string(),
        }];
        let error = decoder.encode(&model, &bad).expect_err("invalid schema");
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("invalid_tool_schema"));

        let mut not_object = request();
        not_object.tools = vec![Definition {
            availability: crate::contracts::Availability::Everywhere,
            name: "read".to_string(),
            description: String::new(),
            schema: "[1,2]".to_string(),
        }];
        let error = decoder
            .encode(&model, &not_object)
            .expect_err("non-object schema");
        assert_eq!(error.code.as_deref(), Some("invalid_tool_schema"));

        let mut dup = request();
        dup.tools = vec![
            Definition {
                description: String::new(),
                availability: crate::contracts::Availability::Everywhere,
                name: "read".to_string(),
                schema: "{}".to_string(),
            },
            Definition {
                description: String::new(),
                availability: crate::contracts::Availability::Everywhere,
                name: "read".to_string(),
                schema: "{}".to_string(),
            },
        ];
        let error = decoder.encode(&model, &dup).expect_err("duplicate tool");
        assert_eq!(error.code.as_deref(), Some("duplicate_tool_name"));
    }

    #[test]
    fn completed_text_survives_one_byte_splits_with_cumulative_previews() {
        let bytes = fixture("completed_text.sse");
        let mut session = make_session(ConnectionKind::ApiKey);
        let (update, previews) = feed(&mut session, &bytes, 1);
        let reply = completed(update);
        assert_eq!(reply.text, "Hello");
        assert!(reply.calls.is_empty());
        let usage = reply.usage.expect("usage");
        assert_eq!(usage.input_tokens, Some(11));
        assert_eq!(usage.output_tokens, Some(7));
        assert_eq!(usage.total_tokens, Some(18));
        assert_eq!(usage.reasoning_tokens, Some(2));
        assert_eq!(usage.cached_tokens, Some(3));
        let metadata = reply.metadata.expect("metadata");
        assert_eq!(metadata.response_id.as_deref(), Some("resp_text_1"));
        assert_eq!(metadata.provider, "openai");
        assert_eq!(metadata.connection, "conn-1");
        assert_eq!(
            previews,
            vec![
                Preview::Text("Hel".to_string()),
                Preview::Text("Hello".to_string())
            ],
            "previews are cumulative per attempt"
        );
    }

    #[test]
    fn fragmented_interleaved_calls_assemble_by_identity() {
        let bytes = fixture("fragmented_calls.sse");
        let mut session = make_session(ConnectionKind::ChatGptSubscription);
        let (update, previews) = feed(&mut session, &bytes, 7);
        let reply = completed(update);
        assert_eq!(reply.text, "");
        assert_eq!(
            reply.calls,
            vec![
                Call {
                    id: "call_read_1".to_string(),
                    name: "read".to_string(),
                    args: "{\"path\":\"README.md\"}".to_string(),
                },
                Call {
                    id: "call_edit_1".to_string(),
                    name: "edit".to_string(),
                    args: "{\"path\":\"a.txt\",\"old\":\"x\",\"new\":\"y\"}".to_string(),
                },
            ],
            "exactly the completed calls, original call IDs"
        );
        assert_eq!(reply.usage.expect("usage").total_tokens, Some(35));
        assert!(
            previews
                .iter()
                .any(|preview| matches!(preview, Preview::Tool(tool) if tool.name == "read" && tool.args == "{\"path\":"))
        );
        assert!(previews.iter().any(
            |preview| matches!(preview, Preview::Tool(tool) if tool.name == "read" && tool.args == "{\"path\":\"README.md\"}")
        ));
    }

    /// The Responses API counts a cache hit inside `input_tokens`, so the
    /// cached part is not added again.
    #[test]
    fn input_tokens_include_cached() {
        let done = json!({"type": "response.completed", "response": {
            "id": "resp_1", "status": "completed", "model": "gpt-x",
            "output": [{"type": "message", "id": "msg_1", "role": "assistant",
                "content": [{"type": "output_text", "text": "hi"}]}],
            "usage": {
                "input_tokens": 12_000,
                "input_tokens_details": {"cached_tokens": 11_000},
                "output_tokens": 300,
                "output_tokens_details": {"reasoning_tokens": 200},
                "total_tokens": 12_300,
            },
        }});
        let stream = format!("event: response.completed\ndata: {done}\n\n");
        let mut session = make_session(ConnectionKind::ApiKey);
        let (update, _) = feed(&mut session, stream.as_bytes(), 1024);
        let usage = completed(update).usage.expect("usage");
        assert_eq!(usage.input_tokens, Some(12_000));
        assert_eq!(usage.cached_tokens, Some(11_000));
        assert_eq!(usage.context_tokens(), Some(12_300));
    }

    #[test]
    fn explicit_completion_only_eof_is_transient_never_success() {
        // Text deltas without response.completed, then EOF.
        let mut session = make_session(ConnectionKind::ApiKey);
        let stream = b"event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n";
        let (update, _) = feed(&mut session, stream, 1024);
        assert_eq!(update, SessionUpdate::Pending);
        let error = session.finish().unwrap_err();
        assert_eq!(error.stop, Stop::Transient);
        assert_eq!(error.code.as_deref(), Some("early_eof"));
        assert!(!format!("{error:?}").contains("hi"), "no reply text leaks");
    }

    #[test]
    fn incomplete_truncation_stops_without_dispatchable_calls() {
        let bytes = fixture("incomplete_truncation.sse");
        let mut session = make_session(ConnectionKind::ApiKey);
        let (update, _) = feed(&mut session, &bytes, 13);
        let error = stopped(update);
        assert_eq!(error.stop, Stop::Truncated);
        assert_eq!(error.code.as_deref(), Some("max_output_tokens"));
        assert!(!error.is_transient());
    }

    #[test]
    fn plan_limit_failure_preserves_exact_code_without_message_text() {
        let bytes = fixture("failed_limit.sse");
        let mut session = make_session(ConnectionKind::ChatGptSubscription);
        let (update, _) = feed(&mut session, &bytes, 4096);
        let error = stopped(update);
        assert_eq!(error.stop, Stop::Limit);
        assert_eq!(
            error.code.as_deref(),
            Some("subscription_sharing_usage_limit_exceeded")
        );
        assert!(!error.is_transient());
        assert!(
            !format!("{error:?}").contains("sk-fixture-secret"),
            "provider message text must never be copied: {error:?}"
        );
        // Terminal state is sticky: later bytes cannot resurrect a reply.
        let again = session.push(b"data: {}\n\n", &|_| {});
        assert!(matches!(again, SessionUpdate::Stopped(_)));
    }

    #[test]
    fn inconsistent_response_ids_fail() {
        let bytes = fixture("inconsistent_ids.sse");
        let mut session = make_session(ConnectionKind::ApiKey);
        let (update, _) = feed(&mut session, &bytes, 4096);
        let error = stopped(update);
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("inconsistent_response_id"));
    }

    #[test]
    fn inconsistent_completed_arguments_fail() {
        // Streamed delta says one path; the completed output says another.
        let stream = concat!(
            "event: response.output_item.added\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"read\",\"arguments\":\"\"}}\n\n",
            "event: response.function_call_arguments.delta\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_1\",\"output_index\":0,\"delta\":\"{\\\"path\\\":\\\"a\\\"}\"}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":[{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"b\\\"}\"}]}}\n\n",
        );
        let mut session = make_session(ConnectionKind::ApiKey);
        let (update, _) = feed(&mut session, stream.as_bytes(), 3);
        let error = stopped(update);
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("inconsistent_call_arguments"));
    }

    #[test]
    fn decisive_event_name_type_mismatch_is_malformed() {
        let stream = "event: response.completed\ndata: {\"type\":\"response.incomplete\",\"response\":{\"id\":\"r1\",\"status\":\"incomplete\",\"incomplete_details\":{\"reason\":\"max_output_tokens\"}}}\n\n";
        let mut session = make_session(ConnectionKind::ApiKey);
        let (update, _) = feed(&mut session, stream.as_bytes(), 1024);
        let error = stopped(update);
        assert_eq!(error.code.as_deref(), Some("malformed_event"));
    }

    #[test]
    fn malformed_json_frame_fails() {
        let mut session = make_session(ConnectionKind::ApiKey);
        let (update, _) = feed(&mut session, b"data: {not json}\n\n", 1024);
        let error = stopped(update);
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("malformed_event"));
    }

    fn run_stream(stream: &str, kind: ConnectionKind) -> SessionUpdate {
        let mut session = make_session(kind);
        let (update, _) = feed(&mut session, stream.as_bytes(), 5);
        update
    }

    #[test]
    fn missing_output_after_preview_is_malformed_not_promoted() {
        // A text preview was streamed, but the completed response
        // carries no output array: the preview must not be promoted
        // into a reply.
        let missing = concat!(
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-fake\"}}\n\n",
        );
        let error = stopped(run_stream(missing, ConnectionKind::ApiKey));
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("malformed_completion"));

        let not_array = concat!(
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":{}}}\n\n",
        );
        let error = stopped(run_stream(not_array, ConnectionKind::ApiKey));
        assert_eq!(error.code.as_deref(), Some("malformed_completion"));
    }

    #[test]
    fn earlier_valid_call_plus_malformed_second_rejects_whole_completion() {
        // The first call streams and completes validly; the second
        // completed item is malformed in each variant. The whole
        // completion stops — the valid first call is never dispatched.
        let prefix = concat!(
            "event: response.output_item.added\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"read\",\"arguments\":\"\"}}\n\n",
            "event: response.function_call_arguments.delta\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_1\",\"output_index\":0,\"delta\":\"{\\\"path\\\":\\\"a\\\"}\"}\n\n",
        );
        let valid_first = r#"{"type":"function_call","id":"fc_1","call_id":"call_1","name":"read","arguments":"{\"path\":\"a\"}"}"#;
        let malformed_seconds = [
            // Empty arguments: never synthesized into {}.
            r#"{"type":"function_call","id":"fc_2","call_id":"call_2","name":"edit","arguments":""}"#,
            // Arguments field missing entirely.
            r#"{"type":"function_call","id":"fc_2","call_id":"call_2","name":"edit"}"#,
            // Arguments present but not a string.
            r#"{"type":"function_call","id":"fc_2","call_id":"call_2","name":"edit","arguments":{"path":"b"}}"#,
            // Arguments that are not JSON.
            r#"{"type":"function_call","id":"fc_2","call_id":"call_2","name":"edit","arguments":"{oops"}"#,
        ];
        for second in malformed_seconds {
            let stream = format!(
                "{prefix}event: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":[{valid_first},{second}]}}}}\n\n"
            );
            let error = stopped(run_stream(&stream, ConnectionKind::ApiKey));
            assert_eq!(error.stop, Stop::Failed, "second: {second}");
            assert_eq!(
                error.code.as_deref(),
                Some("malformed_call_arguments"),
                "second: {second}"
            );
        }
    }

    #[test]
    fn non_completed_call_item_status_is_rejected() {
        for status in ["incomplete", "failed", "in_progress"] {
            let stream = format!(
                "event: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":[{{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"read\",\"status\":\"{status}\",\"arguments\":\"{{\\\"path\\\":\\\"a\\\"}}\"}}]}}}}\n\n"
            );
            let error = stopped(run_stream(&stream, ConnectionKind::ApiKey));
            assert_eq!(error.stop, Stop::Failed, "status: {status}");
            assert_eq!(
                error.code.as_deref(),
                Some("incomplete_call_item"),
                "status: {status}"
            );
        }
    }

    #[test]
    fn inconsistent_item_id_or_position_against_completion_is_rejected() {
        let prefix = concat!(
            "event: response.output_item.added\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"read\",\"arguments\":\"\"}}\n\n",
            "event: response.function_call_arguments.delta\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_1\",\"output_index\":0,\"delta\":\"{\\\"path\\\":\\\"a\\\"}\"}\n\n",
        );
        // Same call_id, different item id at completion.
        let wrong_id = format!(
            "{prefix}event: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":[{{\"type\":\"function_call\",\"id\":\"fc_other\",\"call_id\":\"call_1\",\"name\":\"read\",\"arguments\":\"{{\\\"path\\\":\\\"a\\\"}}\"}}]}}}}\n\n"
        );
        let error = stopped(run_stream(&wrong_id, ConnectionKind::ApiKey));
        assert_eq!(error.code.as_deref(), Some("inconsistent_call"));

        // Same item id, but completed at a different output position.
        let moved = format!(
            "{prefix}event: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":[{{\"type\":\"message\",\"id\":\"msg_1\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"\"}}]}},{{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"read\",\"arguments\":\"{{\\\"path\\\":\\\"a\\\"}}\"}}]}}}}\n\n"
        );
        let error = stopped(run_stream(&moved, ConnectionKind::ApiKey));
        assert_eq!(error.code.as_deref(), Some("inconsistent_call"));
    }

    #[test]
    fn well_formed_schema_invalid_arguments_are_preserved_for_tool_validation() {
        // The decoder validates only that arguments are a present,
        // nonempty, parseable JSON string. Schema-invalid arguments
        // complete verbatim; tool validation at dispatch rejects
        // them, and the decoder must not rewrite them.
        let stream = concat!(
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":[{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"read\",\"arguments\":\"{\\\"nope\\\":1}\"}]}}\n\n",
        );
        let reply = completed(run_stream(stream, ConnectionKind::ApiKey));
        assert_eq!(reply.calls.len(), 1);
        assert_eq!(reply.calls[0].args, "{\"nope\":1}");
    }

    #[test]
    fn stream_failure_classifies_by_identified_family_and_fails_closed() {
        // (error object JSON, expected stop, expected preserved code)
        let cases: [(&str, Stop, &str); 12] = [
            (
                "\"code\":\"context_length_exceeded\",\"message\":\"too long sk-leak-9\"",
                Stop::ContextOverflow,
                "context_length_exceeded",
            ),
            (
                "\"code\":null,\"type\":\"invalid_request_error\",\"message\":\"sk-leak-9\"",
                Stop::Failed,
                "invalid_request_error",
            ),
            (
                "\"code\":\"weird_param_code\",\"type\":\"invalid_request_error\"",
                Stop::Failed,
                "weird_param_code",
            ),
            (
                "\"code\":null,\"type\":\"authentication_error\"",
                Stop::AuthDenied,
                "authentication_error",
            ),
            (
                "\"code\":null,\"type\":\"permission_error\"",
                Stop::AuthDenied,
                "permission_error",
            ),
            (
                "\"code\":\"invalid_api_key\"",
                Stop::AuthDenied,
                "invalid_api_key",
            ),
            (
                "\"code\":null,\"type\":\"server_error\"",
                Stop::Transient,
                "server_error",
            ),
            ("\"code\":\"server_error\"", Stop::Transient, "server_error"),
            (
                "\"code\":\"rate_limit_exceeded\"",
                Stop::Transient,
                "rate_limit_exceeded",
            ),
            (
                "\"code\":\"upstream_42\",\"type\":\"server_error\"",
                Stop::Transient,
                "upstream_42",
            ),
            (
                "\"code\":\"totally_unknown_code\"",
                Stop::Failed,
                "totally_unknown_code",
            ),
            ("", Stop::Failed, "provider_failure"),
        ];
        for (error_fields, stop, expected_code) in cases {
            let stream = format!(
                "event: response.failed\ndata: {{\"type\":\"response.failed\",\"response\":{{\"id\":\"r1\",\"status\":\"failed\",\"error\":{{{error_fields}}}}}}}\n\n"
            );
            let error = stopped(run_stream(&stream, ConnectionKind::ApiKey));
            assert_eq!(error.stop, stop, "error fields: {error_fields}");
            assert_eq!(
                error.code.as_deref(),
                Some(expected_code),
                "error fields: {error_fields}"
            );
            assert_eq!(
                error.is_transient(),
                stop == Stop::Transient,
                "error fields: {error_fields}"
            );
            assert!(!format!("{error:?}").contains("sk-leak-9"));
        }

        // A bare `error` event with no code/type identification
        // fails closed rather than retrying.
        let bare = "event: error\ndata: {\"type\":\"error\",\"message\":\"sk-leak-9\"}\n\n";
        let error = stopped(run_stream(bare, ConnectionKind::ApiKey));
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("provider_failure"));
        assert!(!error.is_transient());
    }

    #[test]
    fn http_error_preserves_raw_code_across_status_fallback() {
        let mut api_key = make_session(ConnectionKind::ApiKey);
        let cases: [(u16, &str, Stop); 4] = [
            (400, "weird_client_code", Stop::Failed),
            (503, "weird_server_code", Stop::Transient),
            (401, "weird_auth_code", Stop::AuthDenied),
            (400, "invalid_api_key", Stop::AuthDenied),
        ];
        for (status, code, stop) in cases {
            let body = format!("{{\"error\":{{\"code\":\"{code}\",\"message\":\"sk-x\"}}}}");
            let error = api_key.http_error(status, body.as_bytes());
            assert_eq!(error.stop, stop, "code {code}");
            assert_eq!(error.code.as_deref(), Some(code), "code {code}");
            assert_eq!(error.http_status, Some(status));
            assert!(!format!("{error:?}").contains("sk-x"));
        }

        let mut plan = make_session(ConnectionKind::ChatGptSubscription);
        let body = br#"{"error":{"code":"weird_plan_code","message":"sk-x"}}"#;
        let error = plan.http_error(400, body);
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("weird_plan_code"));
        assert_eq!(error.http_status, Some(400));
    }

    #[test]
    fn completed_event_requires_affirmative_completed_status() {
        let call = r#"{"type":"function_call","id":"fc_1","call_id":"call_1","name":"read","arguments":"{\"path\":\"a\"}"}"#;
        for status_field in [
            "",
            ",\"status\":\"in_progress\"",
            ",\"status\":\"incomplete\"",
            ",\"status\":\"failed\"",
            ",\"status\":null",
            ",\"status\":42",
        ] {
            let stream = format!(
                "event: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_1\"{status_field},\"model\":\"gpt-fake\",\"output\":[{call}]}}}}\n\n"
            );
            let error = stopped(run_stream(&stream, ConnectionKind::ApiKey));
            assert_eq!(error.stop, Stop::Failed, "status field: {status_field}");
            assert_eq!(
                error.code.as_deref(),
                Some("malformed_completion"),
                "status field: {status_field}"
            );
        }
    }

    #[test]
    fn completed_calls_keep_output_order_and_refuse_a_repeated_call_id() {
        fn completed_with(output: &[String]) -> String {
            format!(
                "event: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":[{}]}}}}\n\n",
                output.join(",")
            )
        }
        // `args` is the JSON text inside the arguments string, already escaped.
        fn function_call(call_id: &str, args: &str) -> String {
            format!(
                r#"{{"type":"function_call","id":"fc_{call_id}","call_id":"{call_id}","name":"read","arguments":"{args}"}}"#
            )
        }
        let ok = r#"{\"path\":\"a\"}"#;

        let stream = completed_with(&[function_call("call_2", ok), function_call("call_1", ok)]);
        let reply = completed(run_stream(&stream, ConnectionKind::ApiKey));
        let ids: Vec<&str> = reply.calls.iter().map(|call| call.id.as_str()).collect();
        assert_eq!(ids, ["call_2", "call_1"]);

        let repeated = completed_with(&[function_call("call_1", ok), function_call("call_1", ok)]);
        let error = stopped(run_stream(&repeated, ConnectionKind::ApiKey));
        assert_eq!(error.code.as_deref(), Some("inconsistent_call"));

        // The repeat is reported before a later call's bad arguments...
        let repeat_then_bad = completed_with(&[
            function_call("call_1", ok),
            function_call("call_1", ok),
            function_call("call_3", "{nope"),
        ]);
        let error = stopped(run_stream(&repeat_then_bad, ConnectionKind::ApiKey));
        assert_eq!(error.code.as_deref(), Some("inconsistent_call"));

        // ...and a bad earlier call is reported before the later repeat.
        let bad_then_repeat = completed_with(&[
            function_call("call_1", "{nope"),
            function_call("call_1", ok),
        ]);
        let error = stopped(run_stream(&bad_then_repeat, ConnectionKind::ApiKey));
        assert_eq!(error.code.as_deref(), Some("malformed_call_arguments"));
    }

    #[test]
    fn streamed_call_omitted_from_completion_is_partial() {
        // Delta-only fragment (no call id ever learned) whose call the
        // completed output omits entirely.
        let delta_only = concat!(
            "event: response.function_call_arguments.delta\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_1\",\"output_index\":0,\"delta\":\"{\\\"path\\\":\"}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":[]}}\n\n",
        );
        let error = stopped(run_stream(delta_only, ConnectionKind::ApiKey));
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("inconsistent_call"));
    }

    #[test]
    fn streamed_call_renamed_at_completion_is_inconsistent() {
        // The added item streamed one name; the completed call says another.
        for completed_name in ["edit", "read_file"] {
            let stream = format!(
                concat!(
                    "event: response.output_item.added\n",
                    "data: {{\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"read\",\"arguments\":\"\"}}}}\n\n",
                    "event: response.function_call_arguments.delta\n",
                    "data: {{\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_1\",\"output_index\":0,\"delta\":\"{{\\\"path\\\":\\\"a\\\"}}\"}}\n\n",
                    "event: response.completed\n",
                    "data: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":[{{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"{}\",\"arguments\":\"{{\\\"path\\\":\\\"a\\\"}}\"}}]}}}}\n\n",
                ),
                completed_name
            );
            let error = stopped(run_stream(&stream, ConnectionKind::ApiKey));
            assert_eq!(error.stop, Stop::Failed, "completed name: {completed_name}");
            assert_eq!(
                error.code.as_deref(),
                Some("inconsistent_call"),
                "completed name: {completed_name}"
            );
            assert_eq!(
                error.message.as_deref(),
                Some("call name changed during streaming"),
                "completed name: {completed_name}"
            );
        }
    }

    #[test]
    fn sequential_text_items_complete_with_per_part_done() {
        // Two sequential text items: each done reports only its own
        // part, while previews and the completed text stay cumulative.
        let stream = concat!(
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"delta\":\"Hel\"}\n\n",
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"delta\":\"lo\"}\n\n",
            "event: response.output_text.done\n",
            "data: {\"type\":\"response.output_text.done\",\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"text\":\"Hello\"}\n\n",
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_2\",\"output_index\":1,\"content_index\":0,\"delta\":\"Wor\"}\n\n",
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_2\",\"output_index\":1,\"content_index\":0,\"delta\":\"ld\"}\n\n",
            "event: response.output_text.done\n",
            "data: {\"type\":\"response.output_text.done\",\"item_id\":\"msg_2\",\"output_index\":1,\"content_index\":0,\"text\":\"World\"}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":[{\"type\":\"message\",\"id\":\"msg_1\",\"content\":[{\"type\":\"output_text\",\"text\":\"Hello\"}]},{\"type\":\"message\",\"id\":\"msg_2\",\"content\":[{\"type\":\"output_text\",\"text\":\"World\"}]}]}}\n\n",
        );
        let mut session = make_session(ConnectionKind::ApiKey);
        let (update, previews) = feed(&mut session, stream.as_bytes(), 3);
        let reply = completed(update);
        assert_eq!(reply.text, "HelloWorld");
        assert_eq!(
            previews,
            vec![
                Preview::Text("Hel".to_string()),
                Preview::Text("Hello".to_string()),
                Preview::Text("HelloWor".to_string()),
                Preview::Text("HelloWorld".to_string()),
            ],
            "previews remain cumulative across text items"
        );

        // A single part whose done disagrees with its own streamed
        // deltas still fails closed.
        let inconsistent = concat!(
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"delta\":\"Hel\"}\n\n",
            "event: response.output_text.done\n",
            "data: {\"type\":\"response.output_text.done\",\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"text\":\"HelloX\"}\n\n",
        );
        let error = stopped(run_stream(inconsistent, ConnectionKind::ApiKey));
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("inconsistent_text"));
    }

    #[test]
    fn server_tool_output_items_complete_when_completed_output_is_empty() {
        let stream = concat!(
            "event: response.output_item.added\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"ws_1\",\"type\":\"web_search_call\",\"status\":\"in_progress\"}}\n\n",
            "event: response.output_item.done\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"id\":\"ws_1\",\"type\":\"web_search_call\",\"status\":\"completed\"}}\n\n",
            "event: response.output_item.added\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"id\":\"msg_1\",\"type\":\"message\",\"status\":\"in_progress\",\"content\":[]}}\n\n",
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"output_index\":1,\"content_index\":0,\"delta\":\"Yes.\"}\n\n",
            "event: response.output_text.done\n",
            "data: {\"type\":\"response.output_text.done\",\"item_id\":\"msg_1\",\"output_index\":1,\"content_index\":0,\"text\":\"Yes.\"}\n\n",
            "event: response.output_item.done\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":{\"id\":\"msg_1\",\"type\":\"message\",\"status\":\"completed\",\"content\":[{\"type\":\"output_text\",\"text\":\"Yes.\",\"annotations\":[{\"type\":\"url_citation\",\"url\":\"https://a\",\"title\":\"A page\"}]}]}}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":[]}}\n\n",
        );
        let reply = completed(run_stream(stream, ConnectionKind::ChatGptSubscription));
        assert_eq!(reply.text, "Yes.");
        assert_eq!(reply.sources.len(), 1);
        assert_eq!(reply.sources[0].url, "https://a");
        assert_eq!(reply.sources[0].title, "A page");

        // Without the complete message item, an empty completion cannot
        // promote streamed deltas into a reply.
        let partial = concat!(
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"output_index\":1,\"content_index\":0,\"delta\":\"Yes.\"}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":[]}}\n\n",
        );
        let error = stopped(run_stream(partial, ConnectionKind::ChatGptSubscription));
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("inconsistent_text"));
    }

    #[test]
    fn incomplete_message_or_error_envelope_rejects_whole_completion() {
        // The valid call comes first in every variant: a defective
        // later message (or a non-null envelope error) must stop the
        // whole completion, never dispatch the earlier call.
        let valid_call = r#"{"type":"function_call","id":"fc_1","call_id":"call_1","name":"read","arguments":"{\"path\":\"a\"}"}"#;
        let bad_messages = [
            // Explicitly incomplete / in-progress message items.
            r#"{"type":"message","id":"msg_1","status":"incomplete","content":[{"type":"output_text","text":"hi"}]}"#,
            r#"{"type":"message","id":"msg_1","status":"in_progress","content":[{"type":"output_text","text":"hi"}]}"#,
            r#"{"type":"message","id":"msg_1","status":null,"content":[{"type":"output_text","text":"hi"}]}"#,
            // Message item with no content at all.
            r#"{"type":"message","id":"msg_1","role":"assistant"}"#,
            // Malformed content parts.
            r#"{"type":"message","id":"msg_1","content":[{"type":"output_text"}]}"#,
            r#"{"type":"message","id":"msg_1","content":["oops"]}"#,
            r#"{"type":"message","id":"msg_1","content":[{}]}"#,
        ];
        for bad in bad_messages {
            let stream = format!(
                "event: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":[{valid_call},{bad}]}}}}\n\n"
            );
            let error = stopped(run_stream(&stream, ConnectionKind::ApiKey));
            assert_eq!(error.stop, Stop::Failed, "message: {bad}");
            assert_eq!(
                error.code.as_deref(),
                Some("malformed_completion"),
                "message: {bad}"
            );
        }

        // A non-null error on the completed envelope rejects it even
        // though the status says completed and the call is valid.
        for error_field in [
            ",\"error\":{\"code\":\"server_error\",\"message\":\"sk-leak-9\"}",
            ",\"error\":\"boom sk-leak-9\"",
        ] {
            let stream = format!(
                "event: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_1\",\"status\":\"completed\"{error_field},\"model\":\"gpt-fake\",\"output\":[{valid_call}]}}}}\n\n"
            );
            let error = stopped(run_stream(&stream, ConnectionKind::ApiKey));
            assert_eq!(error.stop, Stop::Failed, "error field: {error_field}");
            assert_eq!(
                error.code.as_deref(),
                Some("malformed_completion"),
                "error field: {error_field}"
            );
            assert!(!format!("{error:?}").contains("sk-leak-9"));
        }

        // Control: a null envelope error with a completed message
        // still completes and dispatches the call.
        let ok_message = r#"{"type":"message","id":"msg_1","status":"completed","content":[{"type":"output_text","text":""}]}"#;
        let stream = format!(
            "event: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_1\",\"status\":\"completed\",\"error\":null,\"model\":\"gpt-fake\",\"output\":[{valid_call},{ok_message}]}}}}\n\n"
        );
        let reply = completed(run_stream(&stream, ConnectionKind::ApiKey));
        assert_eq!(reply.calls.len(), 1);
        assert_eq!(reply.calls[0].id, "call_1");
    }

    #[test]
    fn malformed_tool_like_completion_items_are_rejected() {
        let outputs = [
            // Tool-shaped item with no type: never silently dropped.
            r#"[{"call_id":"call_1","name":"read","arguments":"{\"path\":\"a\"}"}]"#,
            // Non-object output item.
            r#"["oops"]"#,
            // Unsupported tool item type.
            r#"[{"type":"custom_tool_call","call_id":"call_1","name":"read","input":"{}"}]"#,
        ];
        for output in outputs {
            let stream = format!(
                "event: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":{output}}}}}\n\n"
            );
            let error = stopped(run_stream(&stream, ConnectionKind::ApiKey));
            assert_eq!(error.stop, Stop::Failed, "output: {output}");
            assert_eq!(
                error.code.as_deref(),
                Some("malformed_completion"),
                "output: {output}"
            );
        }
    }

    #[test]
    fn http_error_maps_exact_subscription_codes() {
        let cases: [(u16, &str, Stop, &str); 6] = [
            (
                429,
                "subscription_sharing_usage_limit_exceeded",
                Stop::Limit,
                "subscription_sharing_usage_limit_exceeded",
            ),
            (
                403,
                "subscription_sharing_user_not_eligible",
                Stop::AuthDenied,
                "subscription_sharing_user_not_eligible",
            ),
            (
                403,
                "chatpass_v2_scope_not_authorized",
                Stop::AuthDenied,
                "chatpass_v2_scope_not_authorized",
            ),
            (
                401,
                "subscription_sharing_invalid_user",
                Stop::AuthDenied,
                "subscription_sharing_invalid_user",
            ),
            (
                503,
                "subscription_sharing_usage_unavailable",
                Stop::Transient,
                "subscription_sharing_usage_unavailable",
            ),
            (
                404,
                "subscription_sharing_route_not_supported",
                Stop::Failed,
                "subscription_sharing_route_not_supported",
            ),
        ];
        for (status, code, stop, expected_code) in cases {
            let mut session = make_session(ConnectionKind::ChatGptSubscription);
            let body =
                format!("{{\"error\":{{\"code\":\"{code}\",\"message\":\"sk-body-secret\"}}}}");
            let error = session.http_error(status, body.as_bytes());
            assert_eq!(error.stop, stop, "code {code}");
            assert_eq!(error.code.as_deref(), Some(expected_code), "code {code}");
            assert_eq!(error.http_status, Some(status));
            assert!(
                !format!("{error:?}").contains("sk-body-secret"),
                "raw body text must never reach the error"
            );
        }
    }

    #[test]
    fn http_error_api_key_limits_overflow_and_status_fallback() {
        let mut session = make_session(ConnectionKind::ApiKey);

        let limit = session.http_error(
            429,
            br#"{"error":{"code":"insufficient_quota","message":"sk-x"}}"#,
        );
        assert_eq!(limit.stop, Stop::Limit);
        assert_eq!(limit.code.as_deref(), Some("insufficient_quota"));
        assert!(!format!("{limit:?}").contains("sk-x"));

        let overflow = session.http_error(
            400,
            br#"{"error":{"code":"context_length_exceeded","message":"sk-x"}}"#,
        );
        assert_eq!(overflow.stop, Stop::ContextOverflow);
        assert_eq!(overflow.code.as_deref(), Some("context_length_exceeded"));

        let denied = session.http_error(
            401,
            br#"{"error":{"code":"invalid_api_key","message":"sk-x"}}"#,
        );
        assert_eq!(denied.stop, Stop::AuthDenied);
        assert_eq!(denied.code.as_deref(), Some("invalid_api_key"));

        let ratelimit = session.http_error(
            429,
            br#"{"error":{"code":"rate_limit_exceeded","message":"sk-x"}}"#,
        );
        assert_eq!(ratelimit.stop, Stop::Transient);
        assert_eq!(ratelimit.code.as_deref(), Some("rate_limit_exceeded"));

        let plain = session.http_error(500, b"not json at all");
        assert!(plain.is_transient());
        assert_eq!(plain.code.as_deref(), Some("http_500"));
    }

    #[test]
    fn crlf_frames_and_done_marker_are_accepted() {
        let stream = "event: response.output_text.delta\r\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\r\n\r\ndata: [DONE]\r\n\r\n";
        let mut session = make_session(ConnectionKind::ApiKey);
        let (update, previews) = feed(&mut session, stream.as_bytes(), 2);
        assert_eq!(update, SessionUpdate::Pending, "[DONE] never completes");
        assert_eq!(previews, vec![Preview::Text("hi".to_string())]);
        let error = session.finish().unwrap_err();
        assert_eq!(error.code.as_deref(), Some("early_eof"));
    }

    // -----------------------------------------------------------------
    // Reasoning effort and continuation replay.
    // -----------------------------------------------------------------

    /// A completed reply whose output is one encrypted reasoning item
    /// followed by a function call (no visible text).
    const REASONING_TOOL_STREAM: &str = concat!(
        "event: response.completed\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_r1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":[{\"type\":\"reasoning\",\"id\":\"rs_1\",\"summary\":[],\"encrypted_content\":\"enc-abc\"},{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}]}}\n\n",
    );

    fn encode_body(model: &ResolvedModel, req: &Request) -> Value {
        let encoded = OpenAiDecoder::new().encode(model, req).expect("encode");
        serde_json::from_slice(&encoded.body).expect("body json")
    }

    /// The next turn after `reply`: the user prompt, the assistant turn
    /// as the agent loop saved it, and the result of its call.
    fn next_turn(reply: Reply, native: NativeEffort) -> Request {
        let mut req = request();
        req.effort = ResolvedEffort {
            native,
            ..ResolvedEffort::default()
        };
        req.input = vec![
            Message::Conversation(Entry::User("read a.txt".into())),
            Message::Conversation(Entry::Assistant(reply)),
            Message::Conversation(Entry::Tool(Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: "call_1".to_string(),
                status: Status::Succeeded,
                content: "contents".to_string(),
            })),
        ];
        req
    }

    fn position_of(input: &[Value], kind: &str) -> usize {
        input
            .iter()
            .position(|item| item["type"] == kind)
            .unwrap_or_else(|| panic!("no `{kind}` item in {input:?}"))
    }

    #[test]
    fn reasoning_summaries_do_not_set_default_effort_or_request_encrypted_replay() {
        for kind in [ConnectionKind::ApiKey, ConnectionKind::ChatGptSubscription] {
            let mut model = resolved(kind);
            model.model_id = "gpt-5.4".into();
            let body = encode_body(&model, &request());
            assert_eq!(body["reasoning"], json!({"summary":"auto"}));
            assert!(body.get("include").is_none());
        }
    }

    #[test]
    fn thinking_is_only_the_readable_responses_summary() {
        let events = [
            json!({"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":1,"delta":"second"}),
            json!({"type":"response.reasoning_text.delta","output_index":0,"delta":"raw reasoning"}),
            json!({"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":0,"delta":"first"}),
            json!({"type":"response.reasoning_summary_text.done","output_index":0,"summary_index":0,"text":"first final"}),
            json!({"type":"response.output_item.done","output_index":0,"item":{"type":"reasoning","summary":[
                {"type":"summary_text","text":"first final"},{"type":"summary_text","text":"second final"}],
                "encrypted_content":"encrypted"}}),
            json!({"type":"response.completed","response":{"status":"completed","output":[
                {"type":"reasoning","id":"rs_first","encrypted_content":"encrypted"},
                {"type":"reasoning","id":"rs_second","encrypted_content":"encrypted","summary":[
                    {"type":"summary_text","text":"completed only"}, {"type":"reasoning_text","text":"raw"}]},
                {"type":"message","content":[{"type":"output_text","text":"answer"}]}]}}),
        ];
        let stream: String = events
            .iter()
            .map(|event| format!("data: {event}\n\n"))
            .collect();
        let mut session = make_session(ConnectionKind::ChatGptSubscription);
        let (update, previews) = feed(&mut session, stream.as_bytes(), 5);
        let reply = completed(update);
        assert_eq!(
            previews,
            [
                "second",
                "first\n\nsecond",
                "first final\n\nsecond",
                "first final\n\nsecond final"
            ]
            .map(|part| Preview::Thinking(part.into()))
        );
        assert_eq!(reply.text, "answer");
        assert_eq!(
            reply.thinking,
            "first final\n\nsecond final\n\ncompleted only"
        );
        assert_eq!(
            reply.replay.unwrap().payload[0]["encrypted_content"],
            "encrypted"
        );
    }

    #[test]
    fn reasoning_effort_encodes_native_levels_on_both_connection_kinds() {
        let cases: [(NativeEffort, Option<&str>); 8] = [
            (NativeEffort::Omitted, None),
            (NativeEffort::Level(EffortLevel::Off), Some("none")),
            (NativeEffort::Level(EffortLevel::Minimal), Some("minimal")),
            (NativeEffort::Level(EffortLevel::Low), Some("low")),
            (NativeEffort::Level(EffortLevel::Medium), Some("medium")),
            (NativeEffort::Level(EffortLevel::High), Some("high")),
            (NativeEffort::Level(EffortLevel::XHigh), Some("xhigh")),
            (NativeEffort::Level(EffortLevel::Max), Some("max")),
        ];
        for kind in [ConnectionKind::ApiKey, ConnectionKind::ChatGptSubscription] {
            for (native, expected) in cases.clone() {
                let mut req = request();
                req.effort = ResolvedEffort {
                    native: native.clone(),
                    ..ResolvedEffort::default()
                };
                let body = encode_body(&resolved(kind.clone()), &req);
                assert_eq!(body["store"], false, "{kind:?} {native:?}");
                match expected {
                    None => {
                        assert!(body.get("reasoning").is_none(), "{kind:?} {native:?}");
                        assert!(body.get("include").is_none(), "{kind:?} {native:?}");
                    }
                    Some(level) => {
                        assert_eq!(body["reasoning"]["effort"], level, "{kind:?}");
                        assert_eq!(
                            body["reasoning"]["summary"],
                            if level == "none" {
                                Value::Null
                            } else {
                                json!("auto")
                            }
                        );
                        assert_eq!(
                            body["include"],
                            json!(["reasoning.encrypted_content"]),
                            "{kind:?}"
                        );
                    }
                }
            }
        }

        // Shapes this route cannot express fail before anything is sent.
        for native in [NativeEffort::Boolean(false), NativeEffort::Budget(1024)] {
            let mut req = request();
            req.effort = ResolvedEffort {
                native: native.clone(),
                ..ResolvedEffort::default()
            };
            let error = OpenAiDecoder::new()
                .encode(&resolved(ConnectionKind::ApiKey), &req)
                .expect_err("unexpressible effort");
            assert_eq!(error.stop, Stop::Failed, "{native:?}");
            assert_eq!(
                error.code.as_deref(),
                Some("unsupported_native_effort"),
                "{native:?}"
            );
        }
    }

    #[test]
    fn reasoning_reply_replays_before_its_function_call_on_the_next_request() {
        let mut session = make_session(ConnectionKind::ApiKey);
        let (update, _) = feed(&mut session, REASONING_TOOL_STREAM.as_bytes(), 9);
        let reply = completed(update);
        let replay = reply.replay.clone().expect("reasoning replay");
        assert_eq!(replay.version, 1);
        assert_eq!(replay.provider, "openai");
        assert_eq!(replay.connection, "conn-1");
        assert_eq!(replay.model, "gpt-fake");
        assert_eq!(replay.payload.len(), 1);
        assert_eq!(replay.payload[0]["encrypted_content"], "enc-abc");

        let req = next_turn(reply, NativeEffort::Level(EffortLevel::High));
        let body = encode_body(&resolved(ConnectionKind::ApiKey), &req);
        assert_eq!(body["store"], false);
        assert_eq!(body["reasoning"]["effort"], "high");
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        let input = body["input"].as_array().expect("input array");
        assert_eq!(input.len(), 4, "{input:?}");
        let reasoning_at = position_of(input, "reasoning");
        let call_at = position_of(input, "function_call");
        assert!(
            reasoning_at < call_at,
            "reasoning precedes its call: {input:?}"
        );
        assert_eq!(input[reasoning_at]["id"], "rs_1");
        assert_eq!(input[reasoning_at]["encrypted_content"], "enc-abc");
        assert_eq!(input[call_at]["call_id"], "call_1");
        assert_eq!(input[call_at + 1]["type"], "function_call_output");
    }

    #[test]
    fn foreign_origin_or_unusable_replay_is_omitted() {
        let mut session = make_session(ConnectionKind::ApiKey);
        let reply = completed(feed(&mut session, REASONING_TOOL_STREAM.as_bytes(), 9).0);
        let payload = reply.replay.clone().expect("replay").payload;
        let origin = |provider: &str, connection: &str, model: &str| ProviderReplay {
            version: 1,
            provider: provider.to_string(),
            connection: connection.to_string(),
            model: model.to_string(),
            payload: payload.clone(),
        };
        let mut cases = vec![
            ("other provider", origin("anthropic", "conn-1", "gpt-fake")),
            (
                "other connection",
                origin("openai", "conn-other", "gpt-fake"),
            ),
            ("other model", origin("openai", "conn-1", "gpt-other")),
            ("unsupported version", {
                let mut replay = origin("openai", "conn-1", "gpt-fake");
                replay.version = 2;
                replay
            }),
            ("empty payload", {
                let mut replay = origin("openai", "conn-1", "gpt-fake");
                replay.payload.clear();
                replay
            }),
            ("non-reasoning payload", {
                let mut replay = origin("openai", "conn-1", "gpt-fake");
                replay.payload = vec![json!({"type": "message", "content": []})];
                replay
            }),
        ];
        cases.push(("matching origin", origin("openai", "conn-1", "gpt-fake")));

        for (label, replay) in cases {
            let mut turn = reply.clone();
            turn.replay = Some(Box::new(replay));
            let req = next_turn(turn, NativeEffort::Level(EffortLevel::High));
            let body = encode_body(&resolved(ConnectionKind::ApiKey), &req);
            let input = body["input"].as_array().expect("input array");
            let replayed = input.iter().any(|item| item["type"] == "reasoning");
            assert_eq!(replayed, label == "matching origin", "{label}: {input:?}");
            assert!(
                input.iter().any(|item| item["type"] == "function_call"),
                "{label}: the call itself is always kept"
            );
        }
    }

    #[test]
    fn subscription_and_api_key_continuations_stay_on_their_own_route() {
        let subscription = resolved_on(ConnectionKind::ChatGptSubscription, "conn-sub");
        let mut session = OpenAiSession::new(&subscription);
        let reply = completed(feed(&mut session, REASONING_TOOL_STREAM.as_bytes(), 9).0);
        assert_eq!(
            reply.replay.as_ref().expect("replay").connection,
            "conn-sub"
        );

        // Same subscription route: replayed, tools grouped, no top-level tools.
        let body = encode_body(
            &subscription,
            &next_turn(reply.clone(), NativeEffort::Level(EffortLevel::High)),
        );
        assert!(body.get("tools").is_none(), "{body}");
        assert_eq!(body["store"], false);
        assert_eq!(body["reasoning"]["effort"], "high");
        let input = body["input"].as_array().expect("input array");
        assert_eq!(input[0]["type"], "additional_tools");
        assert!(position_of(input, "reasoning") < position_of(input, "function_call"));

        // The API-key connection never receives the subscription's replay.
        let api_key = resolved_on(ConnectionKind::ApiKey, "conn-1");
        let body = encode_body(
            &api_key,
            &next_turn(reply.clone(), NativeEffort::Level(EffortLevel::High)),
        );
        assert!(body.get("additional_tools").is_none());
        assert_eq!(body["tools"][0]["name"], "read");
        let input = body["input"].as_array().expect("input array");
        assert!(
            input.iter().all(|item| item["type"] != "reasoning"),
            "{input:?}"
        );

        // And the reverse: an API-key replay is not sent on the subscription route.
        let mut api_session = OpenAiSession::new(&api_key);
        let api_reply = completed(feed(&mut api_session, REASONING_TOOL_STREAM.as_bytes(), 9).0);
        let body = encode_body(
            &subscription,
            &next_turn(api_reply, NativeEffort::Level(EffortLevel::High)),
        );
        let input = body["input"].as_array().expect("input array");
        assert!(
            input.iter().all(|item| item["type"] != "reasoning"),
            "{input:?}"
        );
    }

    #[test]
    fn incomplete_or_misordered_reasoning_completes_without_replay() {
        // A reasoning item lacking its encrypted content cannot be replayed
        // faithfully; the reply still completes, without replay.
        let no_content = concat!(
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_r1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":[{\"type\":\"reasoning\",\"id\":\"rs_1\",\"summary\":[]},{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}]}}\n\n",
        );
        let reply = completed(run_stream(no_content, ConnectionKind::ApiKey));
        assert!(reply.replay.is_none());
        assert_eq!(reply.calls.len(), 1);

        // A reasoning item with a non-completed status is not complete.
        let in_progress = concat!(
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_r1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":[{\"type\":\"reasoning\",\"id\":\"rs_1\",\"status\":\"in_progress\",\"encrypted_content\":\"enc-abc\"},{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}]}}\n\n",
        );
        let reply = completed(run_stream(in_progress, ConnectionKind::ApiKey));
        assert!(reply.replay.is_none());

        // Reasoning that follows visible output cannot be placed faithfully
        // (replay puts reasoning first), so it is not replayed.
        let after_message = concat!(
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_r1\",\"status\":\"completed\",\"model\":\"gpt-fake\",\"output\":[{\"type\":\"message\",\"id\":\"msg_1\",\"status\":\"completed\",\"content\":[{\"type\":\"output_text\",\"text\":\"hi\"}]},{\"type\":\"reasoning\",\"id\":\"rs_1\",\"encrypted_content\":\"enc-abc\"},{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}]}}\n\n",
        );
        let reply = completed(run_stream(after_message, ConnectionKind::ApiKey));
        assert!(reply.replay.is_none());
        assert_eq!(reply.text, "hi");
    }

    fn image_result(id: &str) -> Message {
        let mut outcome = crate::contracts::Outcome::new(
            id,
            crate::contracts::Status::Succeeded,
            "Read image a.png: 1×1",
        );
        outcome.images = vec![crate::contracts::Image {
            sha256: "0".repeat(64),
            media_type: "image/png".to_string(),
            width: 1,
            height: 1,
            bytes: 3,
            data: Some(std::sync::Arc::from(&b"png"[..])),
        }];
        Message::Conversation(Entry::Tool(outcome))
    }

    #[test]
    fn an_image_travels_inside_its_tool_result() {
        let mut req = request();
        req.input = vec![image_result("call_1")];
        let body = encode_body(&resolved(ConnectionKind::ApiKey), &req);
        assert_eq!(
            body["input"],
            json!([{
                "type": "function_call_output",
                "call_id": "call_1",
                "output": [
                    { "type": "input_text", "text": "Read image a.png: 1×1" },
                    {
                        "type": "input_image",
                        "detail": "auto",
                        "image_url": "data:image/png;base64,cG5n",
                    },
                ],
            }])
        );
    }
}
