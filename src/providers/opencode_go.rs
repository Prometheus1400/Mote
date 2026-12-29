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
//!   `docs/design/providers.md#opencode-go` for the evidence and
//!   the gateway-forwarding caveat.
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
//! `docs/design/providers.md#opencode-go`).
//!
//! Phase 7E wiring supplies the stable conversation session ID to
//! [`OpenCodeGoDecoder::new`], uses an API-key connection for the Go
//! subscription, and must allow this exact absolute route through the
//! production transport. Production credentials are never read by this
//! module.

use serde_json::{Map, Value, json};

use crate::contracts::{ModelError, Request, Stop};
use crate::effort::{EffortLevel, NativeEffort};
use crate::providers::{
    ConnectionKind, DecodeSession, EncodedRequest, ProviderDecoder, RequestAuth, ResolvedModel,
    catalog::{OPENCODE_GO_CONNECTION_ID, OPENCODE_GO_PROVIDER},
    chat_completions::{ChatSession, Dialect, EncodedHistory, encode_messages, encode_tools},
    encode_json,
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
        Box::new(ChatSession::new(resolved, Dialect::Strict))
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
    super::chat_completions::no_web_search(req)?;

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

    Ok(EncodedRequest {
        route: CHAT_COMPLETIONS_ENDPOINT.to_string(),
        headers: vec![
            ("content-type".to_string(), "application/json".to_string()),
            ("accept".to_string(), "text/event-stream".to_string()),
            (SESSION_HEADER.to_string(), decoder.session_id.clone()),
            ("user-agent".to_string(), decoder.user_agent.clone()),
        ],
        auth: RequestAuth::Bearer,
        body: encode_json(body)?,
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

/// The `thinking` body value and optional `reasoning_effort` for one request.
struct Thinking {
    body: Value,
    reasoning_effort: Option<&'static str>,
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
        Availability, Call, CancelToken, Definition, Entry, ExtensionEntry, Limits, Message, Model,
        Outcome, Preview, ProviderReplay, Reply, Status, ToolPreview, Usage,
    };
    use crate::effort::{EffortChoice, ResolveMode, ResolvedEffort};
    use crate::providers::{
        Credential, ExpectedRequest, FixtureTransport, ProviderClient, SessionUpdate,
        StaticCatalog, StaticCredentialSource,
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
            web_search: false,
            effort: Default::default(),
            model: MODEL_ID.to_string(),
            connection: CONNECTION_ID.to_string(),
            input: vec![
                Message::Instruction("sys one".to_string()),
                Message::Instruction(String::new()),
                Message::Instruction("sys two".to_string()),
                Message::Conversation(Entry::User("hi".to_string())),
                Message::Conversation(Entry::Assistant(Reply {
                    thinking: String::new(),
                    sources: Vec::new(),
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
                    thinking: String::new(),
                    sources: Vec::new(),
                    effort: None,
                    replay: None,
                    text: "done".to_string(),
                    calls: vec![],
                    usage: None,
                    metadata: None,
                })),
            ],
            tools: vec![Definition {
                description: String::new(),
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
    fn a_web_search_is_refused_before_sending() {
        let mut searching = request();
        searching.web_search = true;
        let error = OpenCodeGoDecoder::new("ses_stable_123")
            .encode(&resolved(ConnectionKind::ApiKey), &searching)
            .expect_err("no search here");
        assert_eq!(error.code.as_deref(), Some("web_search_unsupported"));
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
            web_search: false,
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
                Preview::Tool(ToolPreview::new("write", "{\"path\":")),
                Preview::Tool(ToolPreview::new("read", "{\"path\":\"a.txt\"}")),
                Preview::Tool(ToolPreview::new(
                    "write",
                    "{\"path\":\"b.txt\",\"content\":\"hi\"}"
                )),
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
        assert!(previews.contains(&Preview::Tool(ToolPreview::new("read", "{\"path\":\"a\""))));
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
            web_search: false,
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
    async fn provider_client_maps_go_http_entitlement_error_without_leaking_text() {
        let decoder = OpenCodeGoDecoder::new("ses_stable_123");
        let resolved = resolved(ConnectionKind::ApiKey);
        let req = Request {
            web_search: false,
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
            thinking: String::new(),
            sources: Vec::new(),
            text: text.to_string(),
            effort: None,
            replay: replay.map(Box::new),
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
            web_search: false,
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
            Some(Box::new(reasoning_replay(
                "Need to read. Use the read tool."
            )))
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
        assert_eq!(reply.replay, Some(Box::new(reasoning_replay("Plain."))));

        let plain_bytes = sse_chunks(&[
            json!({"model":MODEL_ID,"choices":[{"index":0,"delta":{"content":"Hi."},"finish_reason":"stop"}]}),
        ]);
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let reply = completed(feed(&mut session, &plain_bytes, 64).0);
        assert_eq!(reply.replay, None, "no reasoning means no replay");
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
            web_search: false,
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
        assert_eq!(reply.thinking, "Need to read. Use the read tool.");
        assert_eq!(reply.calls.len(), 1);
        assert_eq!(
            reply.replay,
            Some(Box::new(reasoning_replay(
                "Need to read. Use the read tool."
            )))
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
            web_search: false,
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
