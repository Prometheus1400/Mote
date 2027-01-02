//! The Chat Completions wire format, shared by every adapter that speaks it.
//!
//! [`super::opencode_go`] adds one provider's rules on top.
//! [`ChatCompletionsDecoder`] serves [configured endpoints](super::endpoints),
//! where the server can be anything that calls itself OpenAI-compatible.
//!
//! The two read a stream differently, which [`Dialect`] selects:
//!
//! * [`Dialect::Strict`] is for a provider whose format is known. Anything
//!   unexpected fails the reply.
//! * [`Dialect::Compatible`] accepts the differences real servers have: a
//!   missing `[DONE]`, choice index, tool-call index or delta, `stop` as the
//!   finish reason of a tool call, running usage totals, per-chunk ids, and
//!   empty arguments for a tool that takes none.
//!
//! Both keep the rules that protect the user. A reply needs an explicit
//! `finish_reason`. A cut-off, filtered or failed reply releases no tool call,
//! and neither does one whose arguments are not JSON. Provider error text is
//! never copied into an error.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Map, Value, json};

use crate::contracts::{
    Call, Definition, Entry, Message, ModelError, Preview, ProviderMetadata, ProviderReplay, Reply,
    Request, Stop, ToolPreview, Usage,
};
use crate::images;
use crate::providers::openai::reasoning_effort_value;
use crate::providers::{
    DecodeSession, ResolvedModel, SessionUpdate, default_http_error, early_eof,
};

/// Upper bound on one SSE frame's accumulated `data:` payload.
const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// How closely a stream must follow the documented format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Strict,
    Compatible,
}

/// Body encoder for [configured endpoints](super::endpoints).
pub struct ChatCompletionsDecoder;

impl ChatCompletionsDecoder {
    /// Encode a request with only the widely supported fields. Reasoning goes
    /// back under the name the same server used for it, and nowhere else.
    pub fn encode_body(
        resolved: &ResolvedModel,
        req: &Request,
        max_output: Option<u32>,
    ) -> Result<Map<String, Value>, ModelError> {
        if resolved.model_id.trim().is_empty() {
            return Err(ModelError::with_code(
                Stop::Failed,
                "invalid_model",
                "resolved model id is empty",
            ));
        }
        // Set only for a model whose entry lists efforts.
        let effort = reasoning_effort_value(&req.effort.native)?;
        no_web_search(req)?;
        let tools = encode_tools(&req.tools)?;
        let history = encode_messages(&req.input, resolved, false);
        let mut body = Map::new();
        body.insert(
            "model".to_string(),
            Value::String(resolved.model_id.clone()),
        );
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
        if let Some(tokens) = max_output {
            body.insert("max_tokens".to_string(), tokens.into());
        }
        if let Some(effort) = effort {
            body.insert("reasoning_effort".to_string(), effort.into());
        }
        Ok(body)
    }
}

/// Names servers use for streamed reasoning.
const REASONING_FIELDS: [&str; 2] = ["reasoning_content", "reasoning"];

/// Chat Completions has no common way to let a server search the web.
pub(super) fn no_web_search(req: &Request) -> Result<(), ModelError> {
    if !req.web_search {
        return Ok(());
    }
    Err(ModelError::with_code(
        Stop::Failed,
        "web_search_unsupported",
        "this connection cannot search the web",
    ))
}

/// Encode tools as Chat Completions function tools, preserving schemas
/// verbatim and failing before send on empty/duplicate names or invalid
/// schemas.
pub(super) fn encode_tools(definitions: &[Definition]) -> Result<Vec<Value>, ModelError> {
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
        let mut function = json!({ "name": definition.name, "parameters": schema });
        if !definition.description.is_empty() {
            function["description"] = json!(definition.description);
        }
        tools.push(json!({ "type": "function", "function": function }));
    }
    Ok(tools)
}

/// Chat Completions messages. `replayed` counts emitted assistant turns that
/// carried a valid replay for the target; `complete` is false when any
/// emitted assistant turn lacked one (its `reasoning_content` was not
/// filled). Only `Omitted` consults these; explicit thinking fills gaps.
pub(super) struct EncodedHistory {
    pub(super) messages: Vec<Value>,
    pub(super) replayed: usize,
    pub(super) complete: bool,
}

/// Return the reasoning field and text carried by `replay` when it is valid
/// for this exact provider, connection and model. Anything else is treated as
/// absent continuation material.
fn target_reasoning(
    replay: &ProviderReplay,
    resolved: &ResolvedModel,
) -> Option<(&'static str, String)> {
    replay
        .validate_for(
            &resolved.provider,
            &resolved.connection_id,
            &resolved.model_id,
        )
        .ok()?;
    let [item] = replay.payload.as_slice() else {
        return None;
    };
    REASONING_FIELDS
        .into_iter()
        .find_map(|field| Some((field, item.get(field)?.as_str()?.to_string())))
}

fn flush_images(messages: &mut Vec<Value>, images: &mut Vec<Value>) {
    if !images.is_empty() {
        let mut content = vec![json!({ "type": "text", "text": "Images from the tool results:" })];
        content.append(images);
        messages.push(json!({ "role": "user", "content": content }));
    }
}

pub(super) fn encode_messages(
    input: &[Message],
    resolved: &ResolvedModel,
    fill_missing: bool,
) -> EncodedHistory {
    let mut instructions: Vec<&str> = Vec::new();
    let mut messages: Vec<Value> = Vec::new();
    let mut replayed = 0;
    let mut complete = true;
    // A tool message holds only text, so its images follow in a user message
    // once the results of that step are complete.
    let mut images: Vec<Value> = Vec::new();
    for message in input {
        if let Message::Conversation(Entry::User(_) | Entry::Assistant(_)) = message {
            flush_images(&mut messages, &mut images);
        }
        match message {
            Message::Instruction(text) => {
                if !text.is_empty() {
                    instructions.push(text);
                }
            }
            Message::Conversation(entry) => match entry {
                Entry::User(text) => {
                    messages.push(json!({ "role": "user", "content": text.text }));
                }
                Entry::Message(message) => {
                    messages.push(json!({ "role": "user", "content": message.for_model() }));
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
                            Some((field, reasoning)) => {
                                message.insert(field.to_string(), Value::String(reasoning));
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
                    let (text, sent) = images::to_send(outcome);
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": outcome.id,
                        "content": text,
                    }));
                    images.extend(sent.iter().map(
                        |image| json!({ "type": "image_url", "image_url": { "url": image.url() } }),
                    ));
                }
                // Bookkeeping, not conversation (see module docs).
                Entry::Extension(_) => {}
            },
        }
    }
    flush_images(&mut messages, &mut images);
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
    if let Some(code) = code
        && error
            .code
            .as_deref()
            .is_none_or(|existing| existing.starts_with("http_"))
    {
        error = error.with_raw_code(code);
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

/// Incremental decoder for one Chat Completions attempt.
pub struct ChatSession {
    resolved: ResolvedModel,
    dialect: Dialect,
    buf: Vec<u8>,
    event_name: Option<String>,
    data_lines: Vec<String>,
    data_bytes: usize,
    first_line: bool,
    response_id: Option<String>,
    model: Option<String>,
    text: String,
    reasoning: String,
    reasoning_field: &'static str,
    thinking: String,
    fragments: BTreeMap<u64, Fragment>,
    finish_reason: Option<String>,
    usage: Option<Usage>,
    terminal: Option<Result<Reply, ModelError>>,
}

impl ChatSession {
    pub fn new(resolved: &ResolvedModel, dialect: Dialect) -> ChatSession {
        ChatSession {
            resolved: resolved.clone(),
            dialect,
            buf: Vec::new(),
            event_name: None,
            data_lines: Vec::new(),
            data_bytes: 0,
            first_line: true,
            response_id: None,
            model: None,
            text: String::new(),
            reasoning: String::new(),
            reasoning_field: REASONING_FIELDS[0],
            thinking: String::new(),
            fragments: BTreeMap::new(),
            finish_reason: None,
            usage: None,
            terminal: None,
        }
    }

    fn compatible(&self) -> bool {
        self.dialect == Dialect::Compatible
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

    /// Drain every complete SSE line currently buffered.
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
            line.pop(); // '\n'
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
            _ => {}
        }
        None
    }

    fn dispatch_event(&mut self, emit: &dyn Fn(Preview)) -> Option<Result<Reply, ModelError>> {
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

    fn process_chunk(
        &mut self,
        value: &Value,
        emit: &dyn Fn(Preview),
    ) -> Option<Result<Reply, ModelError>> {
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

        if let Some(id) = object.get("id")
            && !id.is_null()
        {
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
                    Some(_) if self.compatible() => {}
                    Some(_) => {
                        return Some(self.stop(malformed(
                            "inconsistent_response_id",
                            "provider chunks name different responses",
                        )));
                    }
                }
            }
        }
        if let Some(model) = object.get("model")
            && !model.is_null()
        {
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
                    Some(_) if self.compatible() => {}
                    Some(_) => {
                        return Some(self.stop(malformed(
                            "inconsistent_model",
                            "provider chunks name different models",
                        )));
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
            None if object.get("usage").is_some() || self.compatible() => &[],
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
        if let Some(choice) = choices.first()
            && let Some(update) = self.process_choice(choice, emit)
        {
            return Some(update);
        }
        if let Some(usage) = object.get("usage")
            && !usage.is_null()
        {
            let parsed = match parse_usage(usage) {
                Ok(usage) => usage,
                Err(error) => return Some(self.stop(error)),
            };
            match &self.usage {
                // Some servers send a running total with every chunk.
                Some(_) if self.compatible() => self.usage = Some(parsed),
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
        None
    }

    fn process_choice(
        &mut self,
        choice: &Value,
        emit: &dyn Fn(Preview),
    ) -> Option<Result<Reply, ModelError>> {
        let Some(choice) = choice.as_object() else {
            return Some(self.stop(malformed(
                "malformed_event",
                "provider choice is not an object",
            )));
        };
        let index = choice.get("index").filter(|index| !index.is_null());
        if index.and_then(Value::as_u64) != Some(0) && !(index.is_none() && self.compatible()) {
            return Some(self.stop(malformed(
                "malformed_event",
                "provider choice index is missing or unsupported",
            )));
        }
        let empty = Map::new();
        let delta = match choice.get("delta") {
            None | Some(Value::Null) if self.compatible() => Some(&empty),
            delta => delta.and_then(Value::as_object),
        };
        let Some(delta) = delta else {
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
            let blank = role.is_null() || (self.compatible() && role.as_str() == Some(""));
            if !blank && role.as_str() != Some("assistant") {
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
        if let Some(content) = delta.get("content")
            && !content.is_null()
        {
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
        // A server that sends both names repeats the same text, so read one.
        let names = if self.compatible() {
            &REASONING_FIELDS[..]
        } else {
            &REASONING_FIELDS[..1]
        };
        let reasoning = names
            .iter()
            .find_map(|name| Some((*name, delta.get(*name).filter(|value| !value.is_null())?)));
        if let Some((field, reasoning)) = reasoning {
            // Only text can be sent back; a structured value is not needed.
            if reasoning.is_string() || !self.compatible() {
                let Some(reasoning) = reasoning.as_str() else {
                    return Some(self.stop(malformed(
                        "malformed_event",
                        "provider delta reasoning_content is not a string",
                    )));
                };
                if self.reasoning.is_empty() {
                    self.reasoning_field = field;
                }
                self.reasoning.push_str(reasoning);
            }
        }
        // Display either readable alias, even on routes with stricter replay
        // rules. When both are sent, prefer reasoning_content.
        if let Some(text) = REASONING_FIELDS
            .iter()
            .find_map(|field| delta.get(*field)?.as_str().filter(|text| !text.is_empty()))
        {
            self.thinking.push_str(text);
            emit(Preview::Thinking(self.thinking.clone()));
        }
        if let Some(tool_calls) = delta.get("tool_calls")
            && !tool_calls.is_null()
        {
            let Some(tool_calls) = tool_calls.as_array() else {
                return Some(self.stop(malformed(
                    "malformed_event",
                    "provider delta tool_calls is not an array",
                )));
            };
            for entry in tool_calls {
                match apply_tool_delta(&mut self.fragments, entry, self.dialect) {
                    Ok(Some(tool)) => emit(Preview::Tool(tool)),
                    Ok(None) => {}
                    Err(error) => return Some(self.stop(error)),
                }
            }
        }
        if let Some(finish_reason) = choice.get("finish_reason")
            && !finish_reason.is_null()
        {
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
        None
    }

    fn on_finish_reason(&mut self, reason: &str) -> Option<Result<Reply, ModelError>> {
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

    fn on_done(&mut self) -> Result<Reply, ModelError> {
        let Some(finish_reason) = self.finish_reason.clone() else {
            return self.stop(malformed(
                "missing_finish_reason",
                "provider stream completed without a finish_reason",
            ));
        };
        let calls = match validate_calls(&self.fragments, &finish_reason, self.dialect) {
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
                self.reasoning_field: std::mem::take(&mut self.reasoning),
            })],
        });
        let reply = Reply {
            thinking: std::mem::take(&mut self.thinking),
            sources: Vec::new(),
            effort: None,
            replay: replay.map(Box::new),
            text: std::mem::take(&mut self.text),
            calls,
            usage: self.usage.clone(),
            metadata: Some(Box::new(ProviderMetadata {
                provider: self.resolved.provider.clone(),
                model,
                connection: self.resolved.connection_id.clone(),
                response_id: self.response_id.clone(),
            })),
        };
        self.complete(reply)
    }
}

fn delta_has_payload(delta: &Map<String, Value>) -> bool {
    delta
        .get("content")
        .is_some_and(|value| !value.is_null() && value.as_str().is_none_or(|text| !text.is_empty()))
        || REASONING_FIELDS.iter().any(|field| {
            delta.get(*field).is_some_and(|value| {
                !value.is_null() && value.as_str().is_none_or(|text| !text.is_empty())
            })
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
    dialect: Dialect,
) -> Result<Option<ToolPreview>, ModelError> {
    let Some(entry) = entry.as_object() else {
        return Err(malformed(
            "malformed_tool_call",
            "streamed tool call is not an object",
        ));
    };
    let index = match entry.get("index") {
        None | Some(Value::Null) if dialect == Dialect::Compatible => {
            Some(unindexed_position(fragments, entry))
        }
        index => index.and_then(Value::as_u64),
    };
    let Some(index) = index else {
        return Err(malformed(
            "malformed_tool_call",
            "streamed tool call has no numeric index",
        ));
    };
    let fragment = fragments.entry(index).or_default();
    if let Some(id) = entry.get("id")
        && !id.is_null()
    {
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
    if let Some(kind) = entry.get("type")
        && !kind.is_null()
    {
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
    let mut changed = None;
    if let Some(function) = entry.get("function")
        && !function.is_null()
    {
        let Some(function) = function.as_object() else {
            return Err(malformed(
                "malformed_tool_call",
                "streamed tool call function is not an object",
            ));
        };
        if let Some(name) = function.get("name")
            && !name.is_null()
        {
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
        if let Some(args) = function.get("arguments")
            && !args.is_null()
        {
            let Some(args) = args.as_str() else {
                return Err(malformed(
                    "malformed_tool_call",
                    "streamed tool call arguments are not a string",
                ));
            };
            if !args.is_empty() {
                fragment.args.push_str(args);
                changed = fragment
                    .name
                    .as_ref()
                    .map(|name| ToolPreview::new(name, &fragment.args));
            }
        }
    }
    Ok(changed)
}

/// Where a tool-call delta without an index belongs. A new id starts a new
/// call. A known id continues its call, and no id continues the latest one.
fn unindexed_position(fragments: &BTreeMap<u64, Fragment>, entry: &Map<String, Value>) -> u64 {
    let last = fragments.keys().next_back().copied();
    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty());
    let Some(id) = id else {
        return last.unwrap_or(0);
    };
    fragments
        .iter()
        .find(|(_, fragment)| fragment.id.as_deref() == Some(id))
        .map(|(index, _)| *index)
        .unwrap_or_else(|| last.map_or(0, |last| last.saturating_add(1)))
}

fn validate_calls(
    fragments: &BTreeMap<u64, Fragment>,
    finish_reason: &str,
    dialect: Dialect,
) -> Result<Vec<Call>, ModelError> {
    if finish_reason == "tool_calls" && fragments.is_empty() {
        return Err(malformed(
            "missing_tool_calls",
            "provider finished with tool_calls but streamed none",
        ));
    }
    if finish_reason == "stop" && !fragments.is_empty() && dialect == Dialect::Strict {
        return Err(malformed(
            "inconsistent_finish_reason",
            "provider streamed tool calls but finished with stop",
        ));
    }
    let mut calls = Vec::with_capacity(fragments.len());
    let mut seen_ids: HashSet<&str> = HashSet::with_capacity(fragments.len());
    for fragment in fragments.values() {
        let Some(id) = fragment.id.as_deref().filter(|id| !id.is_empty()) else {
            return Err(malformed(
                "incomplete_tool_call",
                "streamed tool call is missing an id",
            ));
        };
        let Some(name) = fragment.name.as_deref().filter(|name| !name.is_empty()) else {
            return Err(malformed(
                "incomplete_tool_call",
                "streamed tool call is missing a name",
            ));
        };
        if !seen_ids.insert(id) {
            return Err(malformed(
                "inconsistent_call",
                "streamed response repeats a call id",
            ));
        }
        // Compatible servers send no arguments for a tool that takes none.
        let args = match dialect {
            Dialect::Compatible if fragment.args.trim().is_empty() => "{}",
            _ => fragment.args.as_str(),
        };
        if args.is_empty() {
            return Err(malformed(
                "malformed_call_arguments",
                "streamed tool call arguments are missing or empty",
            ));
        }
        if serde_json::from_str::<Value>(args).is_err() {
            return Err(malformed(
                "malformed_call_arguments",
                "streamed tool call arguments are not valid JSON",
            ));
        }
        calls.push(Call {
            id: id.to_string(),
            name: name.to_string(),
            args: args.to_string(),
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

impl DecodeSession for ChatSession {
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
        // The finish reason is the server's word that the reply is whole.
        // Compatible servers may close the stream without a `[DONE]` after it.
        if self.compatible() && self.finish_reason.is_some() {
            return self.on_done();
        }
        self.stop(early_eof())
    }

    fn http_error(&mut self, status: u16, body: &[u8]) -> ModelError {
        let error = classify_http_error(status, body);
        self.terminal = Some(Err(error.clone()));
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{Limits, Outcome, Status};
    use crate::providers::ConnectionKind;

    fn resolved() -> ResolvedModel {
        ResolvedModel {
            effort_support: Default::default(),
            alias: "m".to_string(),
            model_id: "m".to_string(),
            connection_id: "box".to_string(),
            kind: ConnectionKind::ApiKey,
            provider: "box".to_string(),
            limits: Limits {
                window: 32_000,
                reserve: 4_000,
                framing: 100,
            },
        }
    }

    fn run(dialect: Dialect, chunks: &[Value]) -> SessionUpdate {
        let mut session = ChatSession::new(&resolved(), dialect);
        for chunk in chunks {
            let frame = format!("data: {chunk}\n\n");
            match session.push(frame.as_bytes(), &|_| {}) {
                SessionUpdate::Pending => {}
                update => return update,
            }
        }
        session.finish().into()
    }

    fn reply(chunks: &[Value]) -> Reply {
        match run(Dialect::Compatible, chunks) {
            SessionUpdate::Completed(reply) => reply,
            other => panic!("expected a reply, got {other:?}"),
        }
    }

    fn error_code(update: SessionUpdate) -> String {
        match update {
            SessionUpdate::Stopped(error) => error.code.expect("a code"),
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    fn delta(delta: Value) -> Value {
        let mut event = json!({"id": "c", "choices": [{"index": 0, "delta": null}]});
        event["choices"][0]["delta"] = delta;
        event
    }

    fn finish(reason: &str) -> Value {
        json!({"id": "c", "choices": [{"index": 0, "delta": {}, "finish_reason": reason}]})
    }

    fn call(id: &str, name: &str, args: &str) -> Value {
        json!({"id": id, "type": "function", "function": {"name": name, "arguments": args}})
    }

    #[test]
    fn a_tool_is_sent_with_its_description_if_it_has_one() {
        let tools = [
            Definition::new("look", "{}").described("Look at it."),
            Definition::new("bare", "{}"),
        ];
        let sent = encode_tools(&tools).unwrap();
        assert_eq!(sent[0]["function"]["description"], "Look at it.");
        assert!(sent[1]["function"].get("description").is_none());
    }

    /// `prompt_tokens` is the whole prompt, cache hits included, whether
    /// the server says how many were cached in the usual field, its own, or
    /// not at all.
    #[test]
    fn input_tokens_include_cached() {
        let cases = [
            (
                json!({"prompt_tokens_details": {"cached_tokens": 11_000}}),
                Some(11_000),
            ),
            (
                json!({"prompt_cache_hit_tokens": 11_000, "prompt_cache_miss_tokens": 1_000}),
                None,
            ),
            (json!({}), None),
        ];
        for (extra, cached) in cases {
            let mut usage =
                json!({"prompt_tokens": 12_000, "completion_tokens": 300, "total_tokens": 12_300});
            usage
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            for dialect in [Dialect::Strict, Dialect::Compatible] {
                let chunks = [
                    json!({"id": "c", "choices": [{"index": 0, "delta": {"content": "hi"}}]}),
                    json!({"id": "c", "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
                    json!({"id": "c", "choices": [], "usage": usage}),
                ];
                let mut session = ChatSession::new(&resolved(), dialect);
                for chunk in &chunks {
                    session.push(format!("data: {chunk}\n\n").as_bytes(), &|_| {});
                }
                let SessionUpdate::Completed(reply) = session.push(b"data: [DONE]\n\n", &|_| {})
                else {
                    panic!("{dialect:?}: no reply");
                };
                let usage = reply.usage.expect("usage");
                assert_eq!(usage.input_tokens, Some(12_000), "{dialect:?}");
                assert_eq!(usage.cached_tokens, cached, "{dialect:?}");
                assert_eq!(usage.context_tokens(), Some(12_300), "{dialect:?}");
            }
        }
    }

    #[test]
    fn whole_calls_without_an_index_stay_separate() {
        let reply = reply(&[
            delta(json!({"tool_calls": [call("a", "read", "{\"path\":"), call("b", "list", "")]})),
            delta(json!({"tool_calls": [call("a", "", "\"x\"}")]})),
            finish("stop"),
        ]);
        let calls: Vec<_> = reply
            .calls
            .iter()
            .map(|call| (call.id.as_str(), call.name.as_str(), call.args.as_str()))
            .collect();
        assert_eq!(
            calls,
            [("a", "read", "{\"path\":\"x\"}"), ("b", "list", "{}")]
        );
    }

    #[test]
    fn a_fragment_without_an_id_continues_the_latest_call() {
        let reply = reply(&[
            delta(json!({"tool_calls": [call("a", "read", "{\"n\":")]})),
            delta(json!({"tool_calls": [{"function": {"arguments": "1}"}}]})),
            finish("tool_calls"),
        ]);
        assert_eq!(reply.calls.len(), 1);
        assert_eq!(reply.calls[0].args, "{\"n\":1}");
    }

    #[test]
    fn a_tool_name_defined_twice_is_refused_before_sending() {
        let tools = [Definition::new("read", "{}"), Definition::new("read", "{}")];
        let error = encode_tools(&tools).expect_err("duplicate tool");
        assert_eq!(error.code.as_deref(), Some("duplicate_tool_name"));

        // The duplicate is reported before the second definition's bad schema.
        let tools = [
            Definition::new("read", "{}"),
            Definition::new("read", "{nope"),
        ];
        let error = encode_tools(&tools).expect_err("duplicate tool");
        assert_eq!(error.code.as_deref(), Some("duplicate_tool_name"));
    }

    #[test]
    fn a_call_id_streamed_twice_releases_nothing() {
        let indexed = |index: u64, args: &str| json!({"index": index, "id": "a", "type": "function", "function": {"name": "read", "arguments": args}});
        let twice = delta(json!({"tool_calls": [indexed(0, "{}"), indexed(1, "{}")]}));
        assert_eq!(
            error_code(run(Dialect::Compatible, &[twice, finish("tool_calls")])),
            "inconsistent_call"
        );

        // The repeated id is reported before the later call's bad arguments.
        // A later call's missing name is reported before the repeated id.
        let duplicate_with_bad_args =
            delta(json!({"tool_calls": [indexed(0, "{}"), indexed(1, "{nope")]}));
        assert_eq!(
            error_code(run(
                Dialect::Compatible,
                &[duplicate_with_bad_args, finish("tool_calls")]
            )),
            "inconsistent_call"
        );
        let nameless =
            json!({"index": 1, "id": "a", "type": "function", "function": {"arguments": "{}"}});
        let duplicate_without_name = delta(json!({"tool_calls": [indexed(0, "{}"), nameless]}));
        assert_eq!(
            error_code(run(
                Dialect::Compatible,
                &[duplicate_without_name, finish("tool_calls")]
            )),
            "incomplete_tool_call"
        );
    }

    #[test]
    fn running_usage_keeps_the_last_total() {
        let usage = |tokens: u64| json!({"prompt_tokens": 7, "completion_tokens": tokens});
        let reply = reply(&[
            json!({"choices": [{"delta": {"content": "a"}}], "usage": usage(1)}),
            json!({"choices": [{"delta": {"content": "b"}}], "usage": usage(2)}),
            json!({"choices": [{"finish_reason": "stop"}], "usage": usage(2)}),
        ]);
        assert_eq!(reply.text, "ab");
        assert_eq!(reply.usage.unwrap().output_tokens, Some(2));
    }

    #[test]
    fn cut_off_or_broken_replies_never_release_calls() {
        let opened = delta(json!({"tool_calls": [call("a", "run", "{\"cmd\":")]}));
        for (chunks, code) in [
            (vec![opened.clone()], "early_eof"),
            (vec![opened.clone(), finish("length")], "length"),
            (
                vec![opened.clone(), finish("tool_calls")],
                "malformed_call_arguments",
            ),
            (
                vec![opened, json!({"error": {"message": "secret detail"}})],
                "provider_failure",
            ),
        ] {
            assert_eq!(error_code(run(Dialect::Compatible, &chunks)), code);
        }
    }

    #[test]
    fn the_strict_dialect_still_refuses_what_compatible_accepts() {
        for chunks in [
            vec![json!({"choices": [{"delta": {"content": "a"}}]})],
            vec![delta(json!({"content": "a"})), finish("stop")],
            vec![delta(json!({"tool_calls": [call("a", "list", "{}")]}))],
        ] {
            assert!(matches!(
                run(Dialect::Strict, &chunks),
                SessionUpdate::Stopped(_)
            ));
        }
    }

    #[test]
    fn reasoning_goes_back_under_the_name_it_came_with() {
        for field in REASONING_FIELDS {
            let first = reply(&[
                delta(json!({field: "thin"})),
                delta(json!({field: "king"})),
                delta(json!({"tool_calls": [call("a", "list", "{}")]})),
                finish("tool_calls"),
            ]);
            assert_eq!(first.text, "");
            assert_eq!(first.thinking, "thinking");
            let request = Request {
                web_search: false,
                effort: Default::default(),
                model: "m".to_string(),
                connection: "box".to_string(),
                input: vec![
                    Message::Conversation(Entry::User("go".into())),
                    Message::Conversation(Entry::Assistant(first)),
                    Message::Conversation(Entry::Tool(Outcome::new(
                        "a",
                        Status::Succeeded,
                        "done",
                    ))),
                ],
                tools: vec![],
            };
            let same =
                ChatCompletionsDecoder::encode_body(&resolved(), &request, Some(50)).unwrap();
            assert_eq!(same["messages"][1][field], "thinking");
            assert_eq!(same["max_tokens"], 50);

            let mut elsewhere = resolved();
            elsewhere.connection_id = "other".to_string();
            elsewhere.provider = "other".to_string();
            let other = ChatCompletionsDecoder::encode_body(&elsewhere, &request, None).unwrap();
            assert!(other["messages"][1].get(field).is_none());
            assert!(!other.contains_key("max_tokens"));
        }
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
    fn images_follow_the_tool_results_they_came_with() {
        let plain =
            crate::contracts::Outcome::new("call_2", crate::contracts::Status::Succeeded, "text");
        let input = [
            image_result("call_1"),
            Message::Conversation(Entry::Tool(plain)),
            Message::Conversation(Entry::User("next".into())),
        ];
        let history = encode_messages(&input, &resolved(), false);
        assert_eq!(
            json!(history.messages),
            json!([
                { "role": "tool", "tool_call_id": "call_1", "content": "Read image a.png: 1×1" },
                { "role": "tool", "tool_call_id": "call_2", "content": "text" },
                {
                    "role": "user",
                    "content": [
                        { "type": "text", "text": "Images from the tool results:" },
                        {
                            "type": "image_url",
                            "image_url": { "url": "data:image/png;base64,cG5n" },
                        },
                    ],
                },
                { "role": "user", "content": "next" },
            ])
        );
        let last = encode_messages(&input[..1], &resolved(), false);
        assert_eq!(last.messages.len(), 2, "also at the end of the history");
    }
}
