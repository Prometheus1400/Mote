//! Anthropic provider support through the shared `genai` crate (0.7.7).
//!
//! Phase 6C. The dedicated OpenAI Responses adapter
//! ([`super::openai`]) stays the path for OpenAI models; this module
//! adds Anthropic as the second provider without touching it. Soup-to-
//! nuts the pieces are:
//!
//! * [`to_genai_chat_request`] — pure conversion of a core
//!   [`Request`] into a genai [`ChatRequest`] plus the [`ChatOptions`]
//!   the live adapter runs with. Validates exactly what the OpenAI
//!   encoder validates (empty model, tool names/schemas, duplicate
//!   tools) and fails before anything is sent.
//! * [`AnthropicStreamTranslator`] — the strict stream translator:
//!   genai [`ChatStreamEvent`]s in, core [`Reply`] (or a typed
//!   [`ModelError`]) out. Tool-call chunks from genai are cumulative
//!   snapshots, so they replace rather than append. A reply is only
//!   produced on affirmative terminal evidence: an `End` event whose
//!   stop reason is a completed/tool_use end, cross-checked against
//!   the captured final content. A truncated `End` (genai does emit
//!   one for `max_tokens`, partial tool input included), a missing
//!   stop reason, an inconsistent capture, or EOF without `End`
//!   never dispatch calls.
//! * [`AnthropicGenaiModel`] — the live adapter implementing the core
//!   [`Model`] and [`DirectModel`] contracts over a real genai
//!   `Client` bound to the Anthropic adapter kind. Strict by
//!   construction: provider string, API-key connection kind, exact
//!   connection/model address, and credential connection/kind are
//!   all checked before any request is built, and the credential
//!   comes only from the injected [`CredentialSource`] — never from
//!   the environment or a provider default. Cancellation is raced
//!   against credential fetch, request start, and every stream item.
//!
//! Why the live adapter sits beside the shared `ProviderClient`
//! instead of inside it: genai's `AdapterDispatcher` (the thing that
//! turns a [`ChatRequest`] into wire bytes) is crate-private, and
//! genai's client owns its HTTP transport (a reqwest client), so
//! there is no injectable transport to plug into the fixture-driven
//! `ProviderClient` path. Per the 6C plan allowance, conversion and
//! stream translation are therefore tested offline with synthetic
//! genai events (see `tests/data/anthropic/`), and the live adapter
//! is a separate `Model`. Nothing here contacts a real model,
//! credential store, or service during tests, and there is no live
//! fallback: a misconfigured route fails typed, before sending.
//!
//! Serving-limit classification mirrors the OpenAI decoder's
//! fail-closed rules: only provider codes that positively identify
//! a transient failure classify [`Stop::Transient`]; plan limits
//! classify [`Stop::Limit`], context overflow
//! [`Stop::ContextOverflow`], rejected credentials
//! [`Stop::AuthDenied`], and everything unidentified fails as
//! [`Stop::Failed`]. Provider message text never enters a
//! [`ModelError`]; raw codes are preserved through the sanitizing
//! constructor.

use std::sync::{Arc, Mutex};

use futures_util::StreamExt;
use genai::adapter::AdapterKind;
use genai::chat::{
    CacheControl, ChatMessage, ChatOptions, ChatRequest, ChatRole, ChatStreamEvent, ContentPart,
    CustomPart, MessageContent, ReasoningEffort, StopReason, StreamEnd, Tool, ToolCall, ToolChunk,
    ToolConfig, ToolResponse, WebSearchConfig,
};
use genai::resolver::{AuthData, ProviderConfig};
use genai::{Client, ModelIden};
use serde_json::{Value, json};
use tracing::Instrument;

use crate::contracts::{
    Call, CancelToken, Definition, DirectModel, DirectRequest, Entry, Fault, Message, Model,
    ModelError, Outcome, Pending, Preview, ProviderMetadata, ProviderReplay, READ_TIMEOUT_CODE,
    Reply, Request, ResultOf, Source, Stop, ToolPreview, Usage,
};
use crate::effort::{EffortLevel, NativeEffort, ResolvedEffort};
use crate::images;

use super::endpoints::Endpoint;
use super::transport::is_silence;
use super::{
    ConnectionKind, CredentialSource, RequestTrace, ResolvedModel, SessionUpdate,
    default_http_error, stamp,
};

/// Catalog `provider` value an Anthropic route must resolve to.
/// [`AnthropicGenaiModel::new`] refuses any other provider string:
/// silently serving an OpenAI-routed model through Anthropic (or
/// vice versa) would bill the wrong account.
pub const ANTHROPIC_PROVIDER: &str = "anthropic";

/// Messages API version sent to configured endpoints. genai sends the same
/// one to Anthropic itself.
const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Lets a request say what to do with thinking that no longer fits the
/// conversation.
const THINKING_BINDING_BETA: &str = "thinking-binding-controls-2026-08-01";

// ---------------------------------------------------------------------------
// Request conversion.
// ---------------------------------------------------------------------------

/// Convert a core request into the genai chat request and options
/// the Anthropic live adapter sends.
///
/// Mirrors the OpenAI encoder's validation and shaping so the same
/// neutral request means the same thing on both adapters:
///
/// * an empty resolved model id fails [`Stop::Failed`]
///   (`invalid_model`);
/// * tool definitions are validated before conversion (trimmed-empty
///   or duplicate names, unparseable or non-object schemas fail);
/// * [`Message::Instruction`]s join with `"\n\n"` into the genai
///   system prompt, empty ones skipped. A request with tools is marked
///   for the prompt cache (see `mark_for_cache`);
/// * user entries become user messages (even when empty), assistant
///   entries become an assistant message with its text part followed
///   by its tool-call parts (recorded argument strings must parse as
///   JSON, since genai tool calls carry a JSON value; an empty
///   argument string means no arguments), and consecutive tool
///   outcomes group into one tool-response message;
/// * [`Entry::Extension`] bookkeeping is not conversation and is
///   skipped, exactly as the OpenAI encoder skips it.
///
/// Capture flags are pinned on: the stream translator's terminal
/// cross-checks need captured usage and captured final content.
/// `max_tokens` is left unset so genai's Anthropic adapter resolves
/// its per-model default (the Anthropic API requires the field).
pub fn to_genai_chat_request(
    resolved: &ResolvedModel,
    req: &Request,
) -> Result<(ChatRequest, ChatOptions), ModelError> {
    let effort = anthropic_effort(&resolved.model_id, &req.effort)?;
    genai_request(resolved, req, effort)
}

fn genai_request(
    resolved: &ResolvedModel,
    req: &Request,
    effort: AnthropicEffort,
) -> Result<(ChatRequest, ChatOptions), ModelError> {
    if resolved.model_id.trim().is_empty() {
        return Err(ModelError::with_code(
            Stop::Failed,
            "invalid_model",
            "resolved model id is empty",
        ));
    }
    let mut tools = convert_tools(&req.tools)?;
    if req.web_search {
        let config = WebSearchConfig::default().with_max_uses(MAX_WEB_SEARCHES);
        tools.push(Tool::new_web_search().with_config(ToolConfig::WebSearch(config)));
    }
    let (mut system, mut messages) = convert_messages(resolved, &req.input)?;
    if !req.tools.is_empty() {
        mark_for_cache(&mut system, &mut messages);
    }

    let mut chat_req = ChatRequest::new(messages);
    if let Some(system) = system {
        chat_req = chat_req.with_system(system);
    }
    if !tools.is_empty() {
        chat_req = chat_req.with_tools(tools);
    }
    let mut options = ChatOptions::default()
        .with_capture_usage(true)
        .with_capture_content(true)
        .with_capture_tool_calls(true)
        // Thinking signatures are only captured under this opt-in;
        // without it a signed block cannot be replayed.
        .with_capture_reasoning_content(true);
    if let Some(level) = effort.reasoning {
        options = options.with_reasoning_effort(level);
    }
    if let Some(max_tokens) = effort.max_tokens {
        options = options.with_max_tokens(max_tokens);
    }
    if let Some(body) = effort.extra_body {
        options = options.with_extra_body(body);
    }
    if let Some(beta) = effort.beta_header {
        options = options.with_extra_headers(("anthropic-beta", beta));
    }
    Ok((chat_req, options))
}

/// Exact Anthropic models whose requests use adaptive thinking with
/// `output_config.effort`. Mirrors the effort table in `crate::effort`.
const ADAPTIVE_EFFORT_MODELS: [&str; 2] = ["claude-opus-4-6", "claude-sonnet-4-6"];

/// Exact models that take a legacy explicit `budget_tokens` thinking
/// block. Mirrors the budget rows in `crate::effort`.
const LEGACY_BUDGET_MODELS: [&str; 4] = [
    "claude-opus-4-5",
    "claude-opus-4-5-20251101",
    "claude-sonnet-4-5",
    "claude-sonnet-4-5-20250929",
];

/// Exact Anthropic models that check each thinking block against what was sent
/// before it, and refuse a conversation whose system prompt, tools or history
/// changed since. See [`drop_mismatched_thinking`].
const PRESERVED_THINKING_MODELS: [&str; 9] = [
    "claude-fable-5-1",
    "claude-fable-5-2",
    "claude-haiku-5-5",
    "claude-mythos-5-1",
    "claude-mythos-5-2",
    "claude-opus-5-5",
    "claude-opus-5-6",
    "claude-sonnet-5-5",
    "claude-sonnet-5-6",
];

/// Searches one request may do.
const MAX_WEB_SEARCHES: u32 = 10;

/// Anthropic's minimum `budget_tokens` for extended thinking.
const MIN_THINKING_BUDGET: u32 = 1024;

/// Genai-facing effort for one request: the reasoning setting handed
/// to genai (`None` means genai emits no thinking configuration at
/// all) and the output ceiling it must enforce on the wire.
#[derive(Debug)]
struct AnthropicEffort {
    reasoning: Option<ReasoningEffort>,
    max_tokens: Option<u32>,
    /// Fields put into the request body as they are.
    extra_body: Option<serde_json::Value>,
    /// The `anthropic-beta` value those fields need, when it goes in a header.
    beta_header: Option<&'static str>,
}

/// Ask the API to leave out thinking that no longer fits the conversation
/// instead of refusing the request. The stored history keeps it. Thinking that
/// is off takes no such field, and neither does a model without the check.
///
/// `block_binding` sits in `thinking`, so a request that had none asks for
/// adaptive thinking, which these models do anyway.
fn drop_mismatched_thinking(sent: &mut AnthropicEffort, beta_in_body: bool) {
    let body = sent.extra_body.get_or_insert_with(|| json!({}));
    if body["thinking"]["type"] == "disabled" {
        return;
    }
    if body["thinking"].is_null() {
        body["thinking"] = json!({"type": "adaptive"});
    }
    body["thinking"]["block_binding"] = json!({"prefix_mismatch_behavior": "drop_block"});
    if beta_in_body {
        body["anthropic_beta"] = json!([THINKING_BINDING_BETA]);
    } else {
        sent.beta_header = Some(THINKING_BINDING_BETA);
    }
}

/// Effort for a configured endpoint. genai picks the thinking fields by model
/// name, which says nothing about another server's models, so they are set
/// here: adaptive thinking with the listed level.
fn endpoint_effort(effort: &ResolvedEffort) -> Result<AnthropicEffort, ModelError> {
    let extra_body = match &effort.native {
        NativeEffort::Omitted => None,
        NativeEffort::Level(EffortLevel::Off) => Some(json!({"thinking": {"type": "disabled"}})),
        NativeEffort::Level(level) if *level != EffortLevel::Minimal => Some(json!({
            "thinking": {"type": "adaptive", "display": "summarized"},
            "output_config": {"effort": level},
        })),
        _ => {
            return Err(unsupported_effort(
                "effort has no mapping for an Anthropic-compatible server",
            ));
        }
    };
    Ok(AnthropicEffort {
        reasoning: None,
        max_tokens: None,
        extra_body,
        beta_header: None,
    })
}

/// Map a resolved effort onto genai's Anthropic reasoning settings.
///
/// * `Omitted` leaves the request exactly as it was before effort
///   existed: no reasoning setting, genai's default `max_tokens`.
/// * `Boolean(false)` and `Level(Off)` send `Zero`, which genai
///   turns into no thinking field on these models.
/// * `Level(x)` requires an adaptive model and sends
///   `thinking: adaptive` plus `output_config.effort`. A legacy model
///   refuses it rather than silently sending no thinking.
/// * `Budget(n)` requires a legacy model, `n >= 1024`, and an output
///   ceiling above `n` so the answer keeps room. genai sends
///   `thinking: {type: enabled, budget_tokens: n}`.
///
/// Anything else fails before dispatch.
///
/// A model with preserved thinking also gets [`drop_mismatched_thinking`].
/// None of them lists effort levels here yet, so only `Omitted` needs it.
fn anthropic_effort(model: &str, effort: &ResolvedEffort) -> Result<AnthropicEffort, ModelError> {
    let output_ceiling = if effort.output_reserve > 0 {
        Some(
            u32::try_from(effort.output_reserve)
                .map_err(|_| unsupported_effort("output reserve exceeds the Anthropic limit"))?,
        )
    } else {
        None
    };
    let reasoning = match &effort.native {
        NativeEffort::Omitted => None,
        NativeEffort::Boolean(false) => Some(ReasoningEffort::Zero),
        NativeEffort::Boolean(true) => {
            return Err(unsupported_effort(
                "boolean true effort has no Anthropic mapping",
            ));
        }
        NativeEffort::Level(level) => {
            if !ADAPTIVE_EFFORT_MODELS.contains(&model) {
                return Err(unsupported_effort(
                    "effort level requires an adaptive-thinking Anthropic model",
                ));
            }
            Some(match level {
                EffortLevel::Off => ReasoningEffort::Zero,
                EffortLevel::Low => ReasoningEffort::Low,
                EffortLevel::Medium => ReasoningEffort::Medium,
                EffortLevel::High => ReasoningEffort::High,
                EffortLevel::Max => ReasoningEffort::Max,
                EffortLevel::Minimal | EffortLevel::XHigh => {
                    return Err(unsupported_effort(
                        "effort level is not offered by this Anthropic model",
                    ));
                }
            })
        }
        NativeEffort::Budget(budget) => {
            if !LEGACY_BUDGET_MODELS.contains(&model) {
                return Err(unsupported_effort(
                    "explicit thinking budget requires a legacy-budget Anthropic model",
                ));
            }
            let budget = u32::try_from(*budget)
                .map_err(|_| unsupported_effort("thinking budget exceeds the Anthropic limit"))?;
            if budget < MIN_THINKING_BUDGET {
                return Err(unsupported_effort(
                    "thinking budget is below Anthropic's minimum",
                ));
            }
            match output_ceiling {
                Some(ceiling) if ceiling > budget => {}
                _ => {
                    return Err(unsupported_effort(
                        "thinking budget leaves no answer room under the output ceiling",
                    ));
                }
            }
            Some(ReasoningEffort::Budget(budget))
        }
    };
    let max_tokens = if reasoning.is_some() {
        output_ceiling
    } else {
        None
    };
    let mut sent = AnthropicEffort {
        reasoning,
        max_tokens,
        extra_body: None,
        beta_header: None,
    };
    if sent.reasoning.is_none() && PRESERVED_THINKING_MODELS.contains(&model) {
        drop_mismatched_thinking(&mut sent, false);
    }
    Ok(sent)
}

fn unsupported_effort(message: &str) -> ModelError {
    ModelError::with_code(Stop::Failed, "unsupported_effort", message)
}

/// Convert tool definitions to genai tools, exactly as resolved.
/// Fails before sending on an unparseable or non-object schema, an
/// empty name, or a duplicate name (same codes as the OpenAI
/// encoder).
fn convert_tools(definitions: &[Definition]) -> Result<Vec<Tool>, ModelError> {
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
        let mut tool = Tool::new(definition.name.clone()).with_schema(schema);
        if !definition.description.is_empty() {
            tool = tool.with_description(definition.description.clone());
        }
        tools.push(tool);
    }
    Ok(tools)
}

/// Encode the selected input. [`Message::Instruction`]s are joined
/// in order into the system string; conversation entries become
/// genai messages. Returns `(system, messages)`.
fn convert_messages(
    resolved: &ResolvedModel,
    input: &[Message],
) -> Result<(Option<String>, Vec<ChatMessage>), ModelError> {
    let mut instructions: Vec<&str> = Vec::new();
    let mut messages: Vec<ChatMessage> = Vec::new();
    let mut pending_tools: Vec<ContentPart> = Vec::new();
    for message in input {
        match message {
            Message::Instruction(text) => {
                if !text.is_empty() {
                    instructions.push(text);
                }
            }
            Message::Conversation(entry) => match entry {
                Entry::User(text) => {
                    flush_tool_responses(&mut messages, &mut pending_tools);
                    messages.push(ChatMessage::user(text.text.clone()));
                }
                Entry::Message(message) => {
                    flush_tool_responses(&mut messages, &mut pending_tools);
                    messages.push(ChatMessage::user(message.for_model()));
                }
                Entry::Assistant(reply) => {
                    flush_tool_responses(&mut messages, &mut pending_tools);
                    // Thinking blocks lead the message, in the order received.
                    let mut parts: Vec<ContentPart> = replay_parts(resolved, reply)?;
                    if !reply.text.is_empty() {
                        parts.push(ContentPart::Text(reply.text.clone()));
                    }
                    for call in &reply.calls {
                        parts.push(ContentPart::ToolCall(convert_recorded_call(call)?));
                    }
                    if !parts.is_empty() {
                        messages.push(ChatMessage::assistant(MessageContent::from_parts(parts)));
                    }
                }
                Entry::Tool(outcome) => {
                    pending_tools.push(tool_result(outcome));
                }
                // Bookkeeping, not conversation (see module docs).
                Entry::Extension(_) => {}
            },
        }
    }
    flush_tool_responses(&mut messages, &mut pending_tools);
    let system = if instructions.is_empty() {
        None
    } else {
        Some(instructions.join("\n\n"))
    };
    Ok((system, messages))
}

/// Ask Anthropic to cache the request: only marked blocks are. The mark after
/// the instructions, which come after the tools, is still good when the
/// conversation was folded or is another one. The mark on the last message
/// covers all before it, and the next step finds it there.
///
/// Marks on blocks work on every server that speaks this protocol, unlike the
/// single field for the whole request. Writing to the cache costs extra, so the
/// caller leaves out a request without tools: a summary or a title is asked for
/// once.
fn mark_for_cache(system: &mut Option<String>, messages: &mut Vec<ChatMessage>) {
    if let Some(last) = messages.last_mut() {
        // Anthropic refuses a mark on a text block that is empty.
        let has_content = match last.role {
            ChatRole::Tool => true,
            ChatRole::User => last.content.texts().iter().any(|text| !text.is_empty()),
            _ => false,
        };
        if has_content {
            last.options = Some(CacheControl::Ephemeral.into());
        }
    }
    // genai marks a system prompt only when it is a message.
    if let Some(system) = system.take() {
        messages.insert(
            0,
            ChatMessage::system(system).with_options(CacheControl::Ephemeral),
        );
    }
}

fn flush_tool_responses(messages: &mut Vec<ChatMessage>, pending: &mut Vec<ContentPart>) {
    if !pending.is_empty() {
        messages.push(ChatMessage::new(
            ChatRole::Tool,
            MessageContent::from_parts(std::mem::take(pending)),
        ));
    }
}

/// genai's own tool response holds only text, so one with images is written
/// as the block Anthropic documents.
fn tool_result(outcome: &Outcome) -> ContentPart {
    let (text, images) = images::to_send(outcome);
    if images.is_empty() {
        return ContentPart::ToolResponse(ToolResponse::new(outcome.id.clone(), text));
    }
    let mut content = vec![json!({ "type": "text", "text": text })];
    content.extend(images.iter().map(|image| {
        json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": image.media_type,
                "data": image.base64,
            },
        })
    }));
    ContentPart::Custom(CustomPart {
        model_iden: None,
        data: json!({
            "type": "tool_result",
            "tool_use_id": outcome.id,
            "content": content,
        }),
    })
}

/// Anthropic thinking blocks retained on a prior reply, as content
/// parts to lead its assistant message.
///
/// Replay is sent only when the stored origin (provider, connection,
/// model, version) matches this route. A mismatch or an unrecognized
/// version drops the material rather than sending foreign signatures.
/// A matching block that is not a well-formed `thinking` or
/// `redacted_thinking` block fails before dispatch.
fn replay_parts(resolved: &ResolvedModel, reply: &Reply) -> Result<Vec<ContentPart>, ModelError> {
    let Some(replay) = &reply.replay else {
        return Ok(Vec::new());
    };
    if replay
        .validate_for(
            &resolved.provider,
            &resolved.connection_id,
            &resolved.model_id,
        )
        .is_err()
    {
        return Ok(Vec::new());
    }
    replay
        .payload
        .iter()
        .map(|block| {
            if !is_well_formed_thinking_block(block) {
                return Err(ModelError::with_code(
                    Stop::Failed,
                    "malformed_replay",
                    "retained reasoning block is not a valid Anthropic thinking block",
                ));
            }
            Ok(ContentPart::Custom(CustomPart {
                model_iden: None,
                data: block.clone(),
            }))
        })
        .collect()
}

/// Whether a retained block can be sent back as-is: a `thinking`
/// block with reasoning text and a signature, or a non-empty
/// `redacted_thinking` block.
fn is_well_formed_thinking_block(block: &Value) -> bool {
    match block.get("type").and_then(Value::as_str) {
        Some("thinking") => {
            block.get("thinking").is_some_and(Value::is_string)
                && block
                    .get("signature")
                    .and_then(Value::as_str)
                    .is_some_and(|signature| !signature.is_empty())
        }
        Some("redacted_thinking") => block
            .get("data")
            .and_then(Value::as_str)
            .is_some_and(|data| !data.is_empty()),
        _ => false,
    }
}

/// Thinking blocks from a completed stream's captured final content,
/// in order, as the replay payload of the reply.
///
/// genai reports a signed block as `ThoughtSignature` followed by its
/// `ReasoningContent`, and a redacted block as a `Custom` part holding
/// the whole block. Any signature without its reasoning text, or
/// reasoning text without its signature, fails closed: such a reply
/// cannot be replayed faithfully.
fn captured_replay(
    resolved: &ResolvedModel,
    content: Option<&MessageContent>,
) -> Result<Option<ProviderReplay>, ModelError> {
    let Some(content) = content else {
        return Ok(None);
    };
    let mut payload: Vec<Value> = Vec::new();
    let mut parts = content.parts().iter();
    while let Some(part) = parts.next() {
        match part {
            ContentPart::ThoughtSignature(signature) => {
                let Some(ContentPart::ReasoningContent(thinking)) = parts.next() else {
                    return Err(malformed_thinking(
                        "signed thinking block arrived without its reasoning text",
                    ));
                };
                payload.push(json!({
                    "type": "thinking",
                    "thinking": thinking,
                    "signature": signature,
                }));
            }
            ContentPart::ReasoningContent(_) if resolved.provider != ANTHROPIC_PROVIDER => {}
            ContentPart::ReasoningContent(_) => {
                return Err(malformed_thinking(
                    "reasoning text arrived without its signature",
                ));
            }
            ContentPart::Custom(custom)
                if matches!(
                    custom.data().get("type").and_then(Value::as_str),
                    Some("thinking" | "redacted_thinking")
                ) =>
            {
                payload.push(custom.data().clone());
            }
            _ => {}
        }
    }
    if resolved.provider != ANTHROPIC_PROVIDER {
        // A compatible server may not sign its thinking. Such a block cannot
        // be sent back, but the answer that came with it is still good.
        payload.retain(is_well_formed_thinking_block);
    }
    if payload.is_empty() {
        return Ok(None);
    }
    Ok(Some(ProviderReplay {
        version: 1,
        provider: resolved.provider.clone(),
        connection: resolved.connection_id.clone(),
        model: resolved.model_id.clone(),
        payload,
    }))
}

fn malformed_thinking(message: &str) -> ModelError {
    ModelError::with_code(Stop::Failed, "malformed_thinking", message)
}

/// Record the effort this request was sent with on its completed
/// reply, so history shows the effective setting that produced it.
fn stamp_effort(mut reply: Reply, req: &Request) -> Reply {
    reply.effort = Some(Box::new(req.effort.clone()));
    reply
}

/// One recorded core call as a genai tool call. Recorded argument
/// text must be valid JSON (an empty string means no arguments);
/// a call without its id or name cannot be replayed faithfully and
/// fails conversion before anything is sent.
fn convert_recorded_call(call: &Call) -> Result<ToolCall, ModelError> {
    if call.id.trim().is_empty() || call.name.trim().is_empty() {
        return Err(ModelError::with_code(
            Stop::Failed,
            "malformed_tool_call",
            "recorded tool call is missing its id or name",
        ));
    }
    let fn_arguments: Value = if call.args.trim().is_empty() {
        Value::Object(serde_json::Map::new())
    } else {
        serde_json::from_str(call.args.as_str()).map_err(|_| {
            ModelError::with_code(
                Stop::Failed,
                "malformed_call_arguments",
                format!(
                    "recorded arguments of tool call `{}` are not valid JSON",
                    call.id
                ),
            )
        })?
    };
    Ok(ToolCall {
        call_id: call.id.clone(),
        fn_name: call.name.clone(),
        fn_arguments,
        thought_signatures: None,
    })
}

// ---------------------------------------------------------------------------
// Stream translation.
// ---------------------------------------------------------------------------

/// One in-flight tool call fragment: the latest cumulative argument
/// snapshot genai reported for the call.
struct CallFragment {
    call_id: String,
    fn_name: String,
    args: String,
}

/// Strict translator from genai [`ChatStreamEvent`]s to a core
/// [`Reply`].
///
/// Text and readable thinking chunks append to their own previews.
/// Tool-call chunks carry the full argument text so far and replace the
/// fragment's arguments. Signature and heartbeat events are not displayed.
///
/// Only an `End` event produces a reply, and only when it carries
/// affirmative evidence of a complete response:
///
/// * the stop reason must be present and be a completing one
///   (`Completed`/`StopSequence`, or `ToolCall` with actual calls).
///   `MaxTokens` is [`Stop::Truncated`] even though genai emits a
///   tidy `End` for it (its captured tool input may be a partial
///   string); `ContentFilter` and unrecognized reasons fail closed;
///   a missing stop reason is malformed, never success;
/// * when genai captured the final content (the live adapter always
///   asks it to), the capture is authoritative and cross-checked:
///   captured text must equal the streamed text, every captured
///   call must match a streamed fragment by id, name and arguments,
///   every fragment must be captured, and duplicate captured ids
///   fail. Any mismatch is [`Stop::Failed`] and releases no calls;
/// * without a capture, fragments are final authority and their
///   arguments must parse as JSON (empty means `{}`).
///
/// EOF before `End` ([`Self::finish`]) is the identified transient
/// `early_eof` interruption — the same code the OpenAI path uses.
/// Once a terminal update is reached it is cached and returned for
/// every later event, like the OpenAI session.
pub struct AnthropicStreamTranslator {
    resolved: ResolvedModel,
    text: String,
    thinking: String,
    calls: Vec<CallFragment>,
    terminal: Option<SessionUpdate>,
}

impl AnthropicStreamTranslator {
    pub fn new(resolved: ResolvedModel) -> AnthropicStreamTranslator {
        AnthropicStreamTranslator {
            resolved,
            text: String::new(),
            thinking: String::new(),
            calls: Vec::new(),
            terminal: None,
        }
    }

    /// Feed one genai event. `emit` receives cumulative previews as
    /// text and tool argument snapshots become whole.
    pub fn push(&mut self, event: ChatStreamEvent, emit: &dyn Fn(Preview)) -> SessionUpdate {
        if let Some(terminal) = &self.terminal {
            return terminal.clone();
        }
        let update = match event {
            ChatStreamEvent::Start | ChatStreamEvent::Heartbeat => SessionUpdate::Pending,
            ChatStreamEvent::ThoughtSignatureChunk(_) => SessionUpdate::Pending,
            ChatStreamEvent::ReasoningChunk(chunk) => {
                if !chunk.content.is_empty() {
                    self.thinking.push_str(&chunk.content);
                    emit(Preview::Thinking(self.thinking.clone()));
                }
                SessionUpdate::Pending
            }
            ChatStreamEvent::Chunk(chunk) => {
                self.text.push_str(&chunk.content);
                emit(Preview::Text(self.text.clone()));
                SessionUpdate::Pending
            }
            ChatStreamEvent::ToolCallChunk(ToolChunk { tool_call }) => {
                self.push_tool_chunk(tool_call, emit)
            }
            ChatStreamEvent::End(end) => self.on_end(&end),
        };
        if !matches!(update, SessionUpdate::Pending) {
            self.terminal = Some(update.clone());
        }
        update
    }

    /// The event stream ended. Without a terminal `End` this is the
    /// identified transient interruption; a cached terminal update
    /// is returned unchanged.
    pub fn finish(&mut self) -> SessionUpdate {
        if let Some(terminal) = &self.terminal {
            return terminal.clone();
        }
        let update = SessionUpdate::Stopped(ModelError::with_code(
            Stop::Transient,
            "early_eof",
            "provider stream ended before a complete response",
        ));
        self.terminal = Some(update.clone());
        update
    }

    fn push_tool_chunk(&mut self, tool_call: ToolCall, emit: &dyn Fn(Preview)) -> SessionUpdate {
        if tool_call.call_id.trim().is_empty() || tool_call.fn_name.trim().is_empty() {
            return stopped(ModelError::with_code(
                Stop::Failed,
                "malformed_tool_call",
                "tool call chunk is missing its id or name",
            ));
        }
        // Genai tool chunks are cumulative: the newest snapshot
        // replaces the fragment's arguments wholesale.
        let snapshot = match &tool_call.fn_arguments {
            Value::String(text) => text.clone(),
            value => serde_json::to_string(value).unwrap_or_default(),
        };
        let index = match self
            .calls
            .iter()
            .position(|fragment| fragment.call_id == tool_call.call_id)
        {
            Some(index) => {
                if self.calls[index].fn_name != tool_call.fn_name {
                    return stopped(ModelError::with_code(
                        Stop::Failed,
                        "inconsistent_call",
                        "tool call chunk changed the name for a call id",
                    ));
                }
                index
            }
            None => {
                self.calls.push(CallFragment {
                    call_id: tool_call.call_id.clone(),
                    fn_name: tool_call.fn_name.clone(),
                    args: String::new(),
                });
                self.calls.len() - 1
            }
        };
        self.calls[index].args = snapshot;
        let call = &self.calls[index];
        emit(Preview::Tool(ToolPreview::new(&call.fn_name, &call.args)));
        SessionUpdate::Pending
    }

    /// Judge an `End` event: completing stop evidence plus the
    /// captured-content cross-checks decide between a dispatchable
    /// reply and a typed stop that releases no calls.
    fn on_end(&self, end: &StreamEnd) -> SessionUpdate {
        let Some(stop_reason) = &end.captured_stop_reason else {
            return stopped(ModelError::with_code(
                Stop::Failed,
                "malformed_completion",
                "stream end carries no stop reason",
            ));
        };
        let expects_calls = match stop_reason {
            StopReason::Completed(_) | StopReason::StopSequence(_) => false,
            StopReason::ToolCall(_) => true,
            StopReason::MaxTokens(raw) => {
                // Genai folds Anthropic's input-window failure into
                // MaxTokens; per the model contract it is a context
                // overflow, not an output truncation.
                if raw == "model_context_window_exceeded" {
                    return stopped(ModelError::with_code(
                        Stop::ContextOverflow,
                        raw,
                        "input exceeds the model context window",
                    ));
                }
                return stopped(ModelError::with_code(
                    Stop::Truncated,
                    nonempty_or(raw, "max_tokens"),
                    "response was truncated at the provider token limit",
                ));
            }
            StopReason::ContentFilter(raw) => {
                return stopped(ModelError::with_code(
                    Stop::Failed,
                    nonempty_or(raw, "content_filter"),
                    "provider refused the response content",
                ));
            }
            StopReason::Other(raw) => {
                return stopped(ModelError::with_code(
                    Stop::Failed,
                    nonempty_or(raw, "unknown_stop_reason"),
                    "provider reported an unrecognized stop reason",
                ));
            }
        };

        let final_calls = match self.final_calls(end) {
            Ok(calls) => calls,
            Err(error) => return stopped(error),
        };
        if !expects_calls && !final_calls.is_empty() {
            // end_turn/stop_sequence evidence with tool calls in
            // the completion: the calls are not dispatchable
            // success, whatever the content cross-checks say.
            return stopped(ModelError::with_code(
                Stop::Failed,
                "inconsistent_stop",
                "stream carries tool calls but the stop reason is not tool_use",
            ));
        }
        if expects_calls && final_calls.is_empty() {
            return stopped(ModelError::with_code(
                Stop::Failed,
                "malformed_completion",
                "tool_use stop reason without any tool calls",
            ));
        }

        let replay = match captured_replay(&self.resolved, end.captured_content.as_ref()) {
            Ok(replay) => replay,
            Err(error) => return stopped(error),
        };
        SessionUpdate::Completed(Reply {
            thinking: self.thinking.clone(),
            // Added by `attempt`, which sees the citations.
            sources: Vec::new(),
            effort: None,
            replay: replay.map(Box::new),
            text: self.text.clone(),
            calls: final_calls,
            usage: end.captured_usage.as_ref().map(core_usage),
            metadata: Some(Box::new(ProviderMetadata {
                provider: self.resolved.provider.clone(),
                model: self.resolved.model_id.clone(),
                connection: self.resolved.connection_id.clone(),
                response_id: end.captured_response_id.clone(),
            })),
        })
    }

    /// The dispatchable calls for an `End`, cross-checking the
    /// captured final content against the streamed fragments when
    /// genai captured it.
    fn final_calls(&self, end: &StreamEnd) -> Result<Vec<Call>, ModelError> {
        let Some(content) = &end.captured_content else {
            // No capture: fragments are final authority; their
            // arguments must be whole JSON (empty means `{}`).
            let mut calls = Vec::with_capacity(self.calls.len());
            for fragment in &self.calls {
                let args = if fragment.args.trim().is_empty() {
                    "{}".to_string()
                } else {
                    fragment.args.clone()
                };
                if serde_json::from_str::<Value>(&args).is_err() {
                    return Err(ModelError::with_code(
                        Stop::Failed,
                        "malformed_call_arguments",
                        "streamed tool call arguments are not valid JSON",
                    ));
                }
                calls.push(Call {
                    id: fragment.call_id.clone(),
                    name: fragment.fn_name.clone(),
                    args,
                });
            }
            return Ok(calls);
        };

        let captured_text: String = content.texts().join("");
        if captured_text != self.text {
            return Err(ModelError::with_code(
                Stop::Failed,
                "inconsistent_text",
                "captured final text disagrees with the streamed text",
            ));
        }
        let captured = content.tool_calls();
        let mut seen: Vec<&str> = Vec::with_capacity(captured.len());
        for call in &captured {
            if call.call_id.trim().is_empty() || call.fn_name.trim().is_empty() {
                return Err(ModelError::with_code(
                    Stop::Failed,
                    "malformed_tool_call",
                    "captured tool call is missing its id or name",
                ));
            }
            if seen.contains(&call.call_id.as_str()) {
                return Err(ModelError::with_code(
                    Stop::Failed,
                    "inconsistent_call",
                    "captured final content repeats a tool call id",
                ));
            }
            seen.push(&call.call_id);
        }
        for call in &captured {
            let Some(fragment) = self
                .calls
                .iter()
                .find(|fragment| fragment.call_id == call.call_id)
            else {
                return Err(ModelError::with_code(
                    Stop::Failed,
                    "inconsistent_call",
                    "captured tool call was never streamed",
                ));
            };
            if fragment.fn_name != call.fn_name {
                return Err(ModelError::with_code(
                    Stop::Failed,
                    "inconsistent_call",
                    "captured tool call changed the streamed name",
                ));
            }
            if !args_snapshot_equal(&call.fn_arguments, &fragment.args) {
                return Err(ModelError::with_code(
                    Stop::Failed,
                    "inconsistent_call_arguments",
                    "captured tool call arguments disagree with the streamed arguments",
                ));
            }
        }
        for fragment in &self.calls {
            if !captured.iter().any(|call| call.call_id == fragment.call_id) {
                return Err(ModelError::with_code(
                    Stop::Failed,
                    "inconsistent_call",
                    "streamed tool call is missing from the captured final content",
                ));
            }
        }
        let mut calls = Vec::with_capacity(captured.len());
        for call in captured {
            let args = captured_args_string(&call.fn_arguments).ok_or_else(|| {
                ModelError::with_code(
                    Stop::Failed,
                    "malformed_call_arguments",
                    "captured tool call arguments are not valid JSON",
                )
            })?;
            calls.push(Call {
                id: call.call_id.clone(),
                name: call.fn_name.clone(),
                args,
            });
        }
        Ok(calls)
    }
}

fn stopped(error: ModelError) -> SessionUpdate {
    SessionUpdate::Stopped(error)
}

fn nonempty_or<'a>(raw: &'a str, fallback: &'a str) -> &'a str {
    if raw.trim().is_empty() { fallback } else { raw }
}

/// Whether a captured final argument value equals the latest
/// streamed snapshot. Captured values are parsed JSON (or, when
/// genai captured a cut-off call, the raw partial string); streamed
/// snapshots are the cumulative raw text. Compare by value so key
/// order and whitespace cannot manufacture a mismatch.
fn args_snapshot_equal(captured: &Value, fragment_args: &str) -> bool {
    match captured {
        Value::String(text) => text == fragment_args,
        value => {
            let fragment_value: Value = if fragment_args.trim().is_empty() {
                Value::Object(serde_json::Map::new())
            } else {
                match serde_json::from_str(fragment_args) {
                    Ok(parsed) => parsed,
                    Err(_) => return false,
                }
            };
            fragment_value == *value
        }
    }
}

/// The dispatchable argument string for a captured call: the raw
/// string when genai captured one (validated as JSON here), else
/// the compact serialization of the captured value. An empty raw
/// string means no arguments were ever streamed for a complete
/// call, i.e. `{}`.
fn captured_args_string(arguments: &Value) -> Option<String> {
    match arguments {
        Value::String(text) => {
            if text.trim().is_empty() {
                Some("{}".to_string())
            } else if serde_json::from_str::<Value>(text).is_ok() {
                Some(text.clone())
            } else {
                None
            }
        }
        value => serde_json::to_string(value).ok(),
    }
}

/// Genai usage into core token accounting. Negative counters (never
/// expected from Anthropic) drop to absent rather than wrapping; a
/// missing total is derived from input + output when both are known.
fn core_usage(usage: &genai::chat::Usage) -> Usage {
    fn tokens(value: Option<i32>) -> Option<u64> {
        value.filter(|count| *count >= 0).map(|count| count as u64)
    }
    let input_tokens = tokens(usage.prompt_tokens);
    let output_tokens = tokens(usage.completion_tokens);
    let total_tokens = tokens(usage.total_tokens).or(match (input_tokens, output_tokens) {
        (Some(input), Some(output)) => input.checked_add(output),
        _ => None,
    });
    Usage {
        input_tokens,
        output_tokens,
        total_tokens,
        reasoning_tokens: usage
            .completion_tokens_details
            .as_ref()
            .and_then(|details| tokens(details.reasoning_tokens)),
        cached_tokens: usage
            .prompt_tokens_details
            .as_ref()
            .and_then(|details| tokens(details.cached_tokens)),
    }
}

// ---------------------------------------------------------------------------
// Genai error classification.
// ---------------------------------------------------------------------------

/// Raw codes (or code substrings where noted) that mean the serving
/// plan/quota is exhausted: [`Stop::Limit`], never retried, never
/// rerouted to another connection or credential.
const LIMIT_SUBSTRINGS: [&str; 8] = [
    "insufficient_quota",
    "usage_limit",
    "plan_limit",
    "limit_reached",
    "credit_balance_exhausted",
    "subscription_sharing_usage_limit_exceeded",
    "billing_error",
    "credit_balance",
];

/// Codes meaning the input does not fit the model's context window.
const OVERFLOW_CODES: [&str; 7] = [
    "context_length_exceeded",
    "context_window_exceeded",
    "model_context_window_exceeded",
    "max_input_tokens",
    "input_too_large",
    "prompt_too_long",
    "request_too_large",
];

/// Codes identifying a rejected credential, independent of any HTTP
/// status: [`Stop::AuthDenied`], never retried.
const AUTH_CODES: [&str; 7] = [
    "invalid_api_key",
    "invalid_authentication",
    "invalid_credential",
    "invalid_credentials",
    "authentication_error",
    "permission_error",
    "invalid_x_api_key",
];

/// Codes identifying a request the provider rejected as invalid:
/// [`Stop::Failed`], never retried (the same request would fail
/// identically).
const INVALID_REQUEST_CODES: [&str; 4] = [
    "invalid_request",
    "invalid_request_error",
    "bad_request",
    "not_found_error",
];

/// Codes identifying a server-side failure that may succeed on a
/// retry: the only codes classified [`Stop::Transient`].
const TRANSIENT_CODES: [&str; 9] = [
    "server_error",
    "internal_server_error",
    "api_error",
    "overloaded_error",
    "service_unavailable",
    "temporarily_unavailable",
    "rate_limit_error",
    "rate_limit_exceeded",
    "timeout_error",
];

/// Classify one provider error code (from an HTTP error body or a
/// mid-stream error event) into a typed stop, preserving the raw
/// code. `status` is the HTTP status when there is one. Provider
/// message text never enters the error. Unidentified failures fail
/// closed as [`Stop::Failed`] (or follow the shared HTTP status
/// mapping when a status exists).
fn classify_provider_code(code: Option<&str>, status: Option<u16>) -> ModelError {
    let code_value: Option<String> = code.map(str::to_string);
    if let Some(error) = recognized_code_error(code_value.as_deref(), status) {
        return error;
    }
    match status {
        Some(413) => {
            let mut error = ModelError::with_code(
                Stop::ContextOverflow,
                code_value.unwrap_or_else(|| "request_too_large".to_string()),
                "input exceeds the model context window",
            );
            error = error.with_http_status(413);
            error
        }
        Some(status) => {
            let mut error = default_http_error(status, b"");
            if let Some(code) = code_value
                && error
                    .code
                    .as_deref()
                    .is_none_or(|existing| existing.starts_with("http_"))
            {
                error = error.with_raw_code(code);
            }
            error.with_http_status(status)
        }
        None => ModelError::with_code(
            Stop::Failed,
            code_value.unwrap_or_else(|| "provider_error".to_string()),
            "provider reported an unrecognized failure",
        ),
    }
}

/// Status-independent classification for codes that positively
/// identify the failure family. Returns `None` when the code
/// identifies nothing, leaving the caller to apply the HTTP status
/// mapping or fail closed.
fn recognized_code_error(code: Option<&str>, status: Option<u16>) -> Option<ModelError> {
    let code = code?;
    let stamped = |error: ModelError| match status {
        Some(status) => error.with_http_status(status),
        None => error,
    };
    if OVERFLOW_CODES.contains(&code) {
        return Some(stamped(ModelError::with_code(
            Stop::ContextOverflow,
            code,
            "input exceeds the model context window",
        )));
    }
    if LIMIT_SUBSTRINGS.iter().any(|limit| code.contains(limit)) {
        return Some(stamped(ModelError::with_code(
            Stop::Limit,
            code,
            "provider usage limit reached",
        )));
    }
    if AUTH_CODES.contains(&code) {
        return Some(stamped(ModelError::with_code(
            Stop::AuthDenied,
            code,
            "provider rejected the credential",
        )));
    }
    if INVALID_REQUEST_CODES.contains(&code) {
        return Some(stamped(ModelError::with_code(
            Stop::Failed,
            code,
            "provider rejected the request as invalid",
        )));
    }
    if TRANSIENT_CODES.contains(&code) {
        return Some(stamped(ModelError::with_code(
            Stop::Transient,
            code,
            "provider reported a transient failure",
        )));
    }
    None
}

/// Extract the provider's raw error code from an error body:
/// `error.type` / `error.code` in a JSON body (Anthropic and
/// OpenAI shapes both), falling back to a substring search over the
/// known code sets so a non-JSON body still classifies. Only the
/// code is read; provider message text is never propagated.
fn extract_provider_code(text: &str) -> Option<String> {
    if let Ok(value) = serde_json::from_str::<Value>(text)
        && let Some(code) = code_from_json_value(&value)
    {
        return Some(code);
    }
    let known: [&str; 31] = [
        "insufficient_quota",
        "usage_limit",
        "plan_limit",
        "limit_reached",
        "credit_balance_exhausted",
        "subscription_sharing_usage_limit_exceeded",
        "billing_error",
        "credit_balance",
        "context_length_exceeded",
        "context_window_exceeded",
        "max_input_tokens",
        "input_too_large",
        "prompt_too_long",
        "request_too_large",
        "model_context_window_exceeded",
        "invalid_api_key",
        "invalid_authentication",
        "invalid_credential",
        "invalid_credentials",
        "authentication_error",
        "permission_error",
        "invalid_x_api_key",
        "invalid_request_error",
        "invalid_request",
        "bad_request",
        "not_found_error",
        "server_error",
        "internal_server_error",
        "api_error",
        "overloaded_error",
        "rate_limit_error",
    ];
    known
        .iter()
        .find(|candidate| text.contains(**candidate))
        .map(|candidate| candidate.to_string())
}

fn code_from_json_value(value: &Value) -> Option<String> {
    value
        .pointer("/error/type")
        .or_else(|| value.pointer("/error/code"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn failed_code(code: &str, message: &str) -> ModelError {
    ModelError::with_code(Stop::Failed, code, message)
}

/// Map a genai failure into the core typed error. No provider
/// payload text is ever copied into the result: codes are preserved
/// (sanitized by construction) and messages are ours. Variants
/// whose `Display` embeds request/response payloads are matched
/// without being formatted.
pub fn classify_genai_error(error: &genai::Error) -> ModelError {
    // Silence, before the headers or between chunks, arrives the same way.
    if let genai::Error::WebStream { error: cause, .. } = error
        && cause
            .downcast_ref::<reqwest::Error>()
            .is_some_and(is_silence)
    {
        return ModelError::with_code(
            Stop::Transient,
            READ_TIMEOUT_CODE,
            "the server stopped responding",
        );
    }
    // A streamed request reports a failed status as a stream error around the
    // HTTP one, so the status, code and delay are inside.
    if let genai::Error::WebStream { error: cause, .. } = error
        && let Some(cause) = cause.downcast_ref::<genai::Error>()
    {
        return classify_genai_error(cause);
    }
    let mut classified = classify_genai_kind(error);
    if let Some(headers) = error.headers() {
        let header = |name| headers.get(name).and_then(|value| value.to_str().ok());
        classified.retry_after = crate::retry::server_delay(
            header("retry-after-ms"),
            header("retry-after"),
            std::time::SystemTime::now(),
        );
    }
    classified
}

fn classify_genai_kind(error: &genai::Error) -> ModelError {
    match error {
        genai::Error::HttpError { status, body, .. } => classify_provider_code(
            extract_provider_code(body).as_deref(),
            Some(status.as_u16()),
        ),
        genai::Error::StreamResponseNotSse { status, body, .. } => classify_provider_code(
            extract_provider_code(body).as_deref(),
            Some(status.as_u16()),
        ),
        genai::Error::ChatResponse { body, .. } => {
            classify_provider_code(extract_provider_code(&body.to_string()).as_deref(), None)
        }
        genai::Error::WebModelCall { .. } | genai::Error::WebAdapterCall { .. } => {
            match error.status() {
                Some(status) => classify_provider_code(None, Some(status.as_u16())),
                // A connection-level failure (DNS, refused, reset) with
                // no HTTP response: identified, so transient — the loop
                // retries the same address exactly once.
                None => ModelError::with_code(
                    Stop::Transient,
                    "transport_error",
                    "provider connection failed without an HTTP response",
                ),
            }
        }
        genai::Error::NoAuthData { .. } => ModelError::with_code(
            Stop::AuthDenied,
            "no_auth_data",
            "no authentication data is available for this model",
        ),
        genai::Error::RequiresApiKey { .. } => ModelError::with_code(
            Stop::AuthDenied,
            "requires_api_key",
            "this model requires an API key",
        ),
        genai::Error::NoAuthResolver { .. } => ModelError::with_code(
            Stop::AuthDenied,
            "no_auth_resolver",
            "no authentication resolver is configured",
        ),
        genai::Error::StreamParse { .. } => {
            failed_code("stream_parse_error", "provider stream could not be parsed")
        }
        genai::Error::WebStream { .. } => ModelError::with_code(
            Stop::Transient,
            "web_stream_error",
            "provider stream was interrupted",
        ),
        // Display for this variant embeds the request and response
        // payloads; the payloads themselves are never read here.
        genai::Error::ChatResponseGeneration { .. } => failed_code(
            "genai_response_error",
            "provider response generation failed",
        ),
        genai::Error::ChatReqHasNoMessages { .. } => {
            failed_code("empty_request", "chat request has no messages")
        }
        genai::Error::LastChatMessageIsNotUser { .. } => {
            failed_code("invalid_request", "last chat message is not a user message")
        }
        genai::Error::MessageRoleNotSupported { .. } => failed_code(
            "unsupported_message_role",
            "message role is not supported by this provider",
        ),
        genai::Error::MessageContentTypeNotSupported { .. } => failed_code(
            "unsupported_content_type",
            "message content is not supported by this provider",
        ),
        genai::Error::AdapterKindMismatch { .. } => failed_code(
            "adapter_kind_mismatch",
            "model resolves to a different provider adapter",
        ),
        genai::Error::AdapterNotSupported { .. } => failed_code(
            "adapter_not_supported",
            "adapter does not support this operation",
        ),
        genai::Error::CacheBreakpointNoEligibleContent { .. } => failed_code(
            "unsupported_cache_breakpoint",
            "cache breakpoint has no eligible content block",
        ),
        genai::Error::ClientBuildFail { .. } => {
            failed_code("client_build_failed", "provider client could not be built")
        }
        genai::Error::Resolver { .. } | genai::Error::ModelMapperFailed { .. } => failed_code(
            "resolver_error",
            "provider routing or authentication resolution failed",
        ),
        genai::Error::JsonModeWithoutInstruction
        | genai::Error::VerbosityParsing { .. }
        | genai::Error::ReasoningParsingError { .. }
        | genai::Error::ServiceTierParsing { .. }
        | genai::Error::PromptCacheRetentionParsing { .. } => failed_code(
            "invalid_chat_options",
            "chat options are not supported by this provider",
        ),
        genai::Error::NoChatResponse { .. } => {
            failed_code("no_chat_response", "provider returned no chat response")
        }
        genai::Error::Internal(_) => {
            failed_code("internal_error", "provider client internal error")
        }
        genai::Error::SerdeJson(_) | genai::Error::JsonValueExt(_) => {
            failed_code("malformed_stream", "provider stream data was malformed")
        }
        _ => failed_code("genai_error", "provider call failed"),
    }
}

// ---------------------------------------------------------------------------
// Live adapter.
// ---------------------------------------------------------------------------

type HeaderSource = Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>;

/// Live Anthropic [`Model`] (and [`DirectModel`]) over a genai
/// client bound to the Anthropic adapter.
///
/// Strict by construction and per attempt — no fallback anywhere:
///
/// * construction refuses a resolved model whose provider is not
///   [`ANTHROPIC_PROVIDER`], whose connection kind is not API key,
///   or whose model id is empty;
/// * each attempt must address exactly this adapter's
///   connection/model pair (`unknown_address` otherwise, mirroring
///   the shared client's strict by-address resolution);
/// * the credential is fetched per attempt from the injected
///   [`CredentialSource`] and must belong to this connection, match
///   the API-key kind, and be non-empty — the checks (and codes) of
///   `ProviderClient::run`, before any request is built;
/// * the genai client is bound with `with_adapter_kind(Anthropic)`
///   and given the fetched secret as provider-config auth, so the
///   adapter-default environment credential is never consulted and
///   no other provider's endpoint or auth can be reached. The
///   endpoint is genai's Anthropic default
///   (`https://api.anthropic.com/v1/`, `messages` appended for chat),
///   or the one [`Endpoint`] given to [`AnthropicGenaiModel::for_endpoint`].
///
/// Cancellation is raced (biased) against the credential fetch, the
/// request start, and every stream item, exactly as in
/// `ProviderClient::run`; dropping the stream aborts the download.
pub struct AnthropicGenaiModel {
    resolved: ResolvedModel,
    credentials: Arc<dyn CredentialSource>,
    http: reqwest::Client,
    preview: Arc<dyn Fn(Preview) + Send + Sync>,
    /// A configured Anthropic-compatible server, instead of Anthropic.
    custom: Option<Arc<Endpoint>>,
    headers: Option<HeaderSource>,
    /// Test-only base URL (`.../v1/`) so a local fixture server can
    /// receive the exact wire body. Never set in production.
    #[cfg(test)]
    endpoint: Option<String>,
}

impl std::fmt::Debug for AnthropicGenaiModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The resolved route only: credentials and transport state
        // are never formatted.
        f.debug_struct("AnthropicGenaiModel")
            .field("resolved", &self.resolved)
            .finish_non_exhaustive()
    }
}

impl AnthropicGenaiModel {
    /// Build with a fresh reqwest client (rustls, as configured for
    /// the crate). Fails typed on a provider/kind/model mismatch or
    /// if the HTTP client cannot be built.
    pub fn new(
        resolved: ResolvedModel,
        credentials: Arc<dyn CredentialSource>,
    ) -> Result<AnthropicGenaiModel, ModelError> {
        Self::validate(&resolved, ANTHROPIC_PROVIDER)?;
        let http = reqwest::Client::builder().build().map_err(|_| {
            stamp(
                ModelError::with_code(
                    Stop::Failed,
                    "client_build_failed",
                    "HTTP client could not be built",
                ),
                &resolved,
            )
        })?;
        Ok(AnthropicGenaiModel {
            resolved,
            credentials,
            http,
            preview: Arc::new(|_| {}),
            custom: None,
            headers: None,
            #[cfg(test)]
            endpoint: None,
        })
    }

    /// Build over a caller-owned reqwest client (e.g. one shared
    /// with the OpenAI transport so connection pooling is unified).
    pub fn with_http_client(
        resolved: ResolvedModel,
        credentials: Arc<dyn CredentialSource>,
        http: reqwest::Client,
    ) -> Result<AnthropicGenaiModel, ModelError> {
        Self::validate(&resolved, ANTHROPIC_PROVIDER)?;
        Ok(AnthropicGenaiModel {
            resolved,
            credentials,
            http,
            preview: Arc::new(|_| {}),
            custom: None,
            headers: None,
            #[cfg(test)]
            endpoint: None,
        })
    }

    /// Serve a configured Anthropic-compatible endpoint. Its URL, auth and
    /// headers replace Anthropic's. The resolved provider must be the
    /// endpoint's own name, so neither can stand in for the other.
    pub fn for_endpoint(
        resolved: ResolvedModel,
        credentials: Arc<dyn CredentialSource>,
        http: reqwest::Client,
        endpoint: Arc<Endpoint>,
    ) -> Result<AnthropicGenaiModel, ModelError> {
        Self::validate(&resolved, endpoint.name())?;
        Ok(AnthropicGenaiModel {
            resolved,
            credentials,
            http,
            preview: Arc::new(|_| {}),
            custom: Some(endpoint),
            headers: None,
            #[cfg(test)]
            endpoint: None,
        })
    }

    /// Refresh conversation-owned headers when an attempt starts.
    pub fn with_header_source(mut self, source: HeaderSource) -> Self {
        self.headers = Some(source);
        self
    }

    /// Where and how this attempt authenticates.
    fn auth(&self, secret: String, beta: Option<&str>) -> AuthData {
        let Some(endpoint) = &self.custom else {
            return AuthData::from_single(secret);
        };
        // A request override replaces every header genai would send.
        let mut headers = vec![(
            "anthropic-version".to_string(),
            ANTHROPIC_VERSION.to_string(),
        )];
        headers.retain(|(name, _)| !endpoint.headers().iter().any(|(own, _)| own == name));
        headers.extend(endpoint.headers().iter().cloned());
        if let Some(source) = &self.headers {
            let current = source();
            headers.retain(|(name, _)| {
                !current
                    .iter()
                    .any(|(own, _)| own.eq_ignore_ascii_case(name))
            });
            headers.extend(current);
        }
        // genai's own extra headers are lost to the override. The user may
        // list other betas, which stay.
        if let Some(beta) = beta {
            match headers
                .iter_mut()
                .find(|(name, _)| name == "anthropic-beta")
            {
                Some((_, listed)) if listed.split(',').any(|known| known.trim() == beta) => {}
                Some((_, listed)) => *listed = format!("{listed},{beta}"),
                None => headers.push(("anthropic-beta".to_string(), beta.to_string())),
            }
        }
        headers.extend(endpoint.auth().header(&secret));
        AuthData::RequestOverride {
            url: endpoint.url().to_string(),
            headers: headers.into(),
        }
    }

    /// Preview sink for direct requests (turn steps receive previews
    /// through [`Model::attempt`]). Builder-style; call before sharing.
    pub fn with_preview_sink(
        mut self,
        preview: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> AnthropicGenaiModel {
        self.preview = preview;
        self
    }

    /// The single route this adapter serves.
    pub fn resolved(&self) -> &ResolvedModel {
        &self.resolved
    }

    fn validate(resolved: &ResolvedModel, provider: &str) -> Result<(), ModelError> {
        if resolved.provider != provider {
            return Err(stamp(
                ModelError::with_code(
                    Stop::Failed,
                    "provider_mismatch",
                    format!(
                        "model `{}` does not belong to provider `{provider}`",
                        resolved.model_id
                    ),
                ),
                resolved,
            ));
        }
        if resolved.kind != ConnectionKind::ApiKey {
            return Err(stamp(
                ModelError::with_code(
                    Stop::Failed,
                    "unsupported_connection_kind",
                    "Anthropic connections require an API key credential",
                ),
                resolved,
            ));
        }
        if resolved.model_id.trim().is_empty() {
            return Err(stamp(
                ModelError::with_code(Stop::Failed, "invalid_model", "resolved model id is empty"),
                resolved,
            ));
        }
        Ok(())
    }
}

/// One validated Anthropic attempt, ready to send. Holding one
/// implies no network use has happened yet.
struct PreparedAttempt {
    secret: String,
    chat_request: ChatRequest,
    options: ChatOptions,
    beta_header: Option<&'static str>,
}

impl std::fmt::Debug for PreparedAttempt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The secret is never formatted.
        f.debug_struct("PreparedAttempt")
            .field("secret", &"<redacted>")
            .field("chat_request", &self.chat_request)
            .field("options", &self.options)
            .finish()
    }
}

impl AnthropicGenaiModel {
    /// Validate one attempt end to end and convert it, without
    /// sending: strict address, credential fetch raced with
    /// cancellation, strict credential ownership, then conversion
    /// through [`to_genai_chat_request`]. `attempt` sends exactly
    /// what this returns. Tests exercise this method — never
    /// `attempt` — for pre-send failures, so a validation
    /// regression cannot fall back to a live send.
    async fn prepare_attempt(
        &self,
        req: &Request,
        cancel: CancelToken,
    ) -> Result<PreparedAttempt, ModelError> {
        let resolved = &self.resolved;
        if cancel.is_cancelled() {
            return Err(ModelError::new(Stop::Cancelled));
        }
        // Strict address: this adapter serves one connection/
        // model pair and never substitutes another.
        if req.connection != resolved.connection_id || req.model != resolved.model_id {
            return Err(stamp(
                ModelError::with_code(
                    Stop::Failed,
                    "unknown_address",
                    format!(
                        "no model `{}` on connection `{}` in this Anthropic adapter",
                        req.model, req.connection
                    ),
                ),
                resolved,
            ));
        }

        // Credential fetch, raced with cancellation, then the
        // same strict ownership checks as ProviderClient::run.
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
        let needs_key = self.custom.as_ref().is_none_or(|own| own.needs_key());
        if needs_key && credential.secret().trim().is_empty() {
            return Err(stamp(
                ModelError::with_code(
                    Stop::AuthDenied,
                    "empty_credential",
                    "credential for this connection is empty",
                ),
                resolved,
            ));
        }

        let effort = match &self.custom {
            Some(endpoint) => endpoint_effort(&req.effort).map(|mut sent| {
                if endpoint.preserved_thinking(&resolved.model_id) {
                    drop_mismatched_thinking(&mut sent, endpoint.betas_in_body());
                }
                sent
            }),
            None => anthropic_effort(&resolved.model_id, &req.effort),
        }
        .map_err(|e| stamp(e, resolved))?;
        let beta_header = effort.beta_header;
        let (chat_request, mut options) =
            genai_request(resolved, req, effort).map_err(|e| stamp(e, resolved))?;
        if let Some(tokens) = self
            .custom
            .as_ref()
            .and_then(|endpoint| endpoint.max_output_tokens(&resolved.model_id))
        {
            options = options.with_max_tokens(tokens);
        }
        Ok(PreparedAttempt {
            secret: credential.secret().to_string(),
            chat_request,
            options,
            beta_header,
        })
    }
}

impl AnthropicGenaiModel {
    async fn attempt_inner(
        &self,
        req: Arc<Request>,
        cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Result<Reply, ModelError> {
        let mut prepared = self.prepare_attempt(&req, cancel.clone()).await?;
        let resolved = &self.resolved;
        // genai's own events leave out what a search cites.
        let sources = Arc::new(Mutex::new(Vec::new()));
        if req.web_search {
            let sources = Arc::clone(&sources);
            prepared.options = prepared.options.with_raw_frame_fn(move |_, frame| {
                if frame.event == Some("content_block_delta")
                    && let Some(data) = frame.json()
                    && let Some(citation) = data.pointer("/delta/citation")
                {
                    Source::collect(&mut sources.lock().unwrap(), citation);
                }
            });
        }
        let finished = |mut reply: Reply| {
            reply.sources = std::mem::take(&mut *sources.lock().unwrap());
            stamp_effort(reply, &req)
        };

        // One genai client per attempt, bound to Anthropic only,
        // authenticated solely with the fetched secret. The
        // adapter's environment-key default is never consulted:
        // the provider-config auth below takes precedence.
        let builder = Client::builder()
            .with_reqwest(self.http.clone())
            .with_adapter_kind(AdapterKind::Anthropic)
            .append_provider_config(
                AdapterKind::Anthropic,
                ProviderConfig::from_auth(self.auth(prepared.secret, prepared.beta_header)),
            );
        #[cfg(test)]
        let builder = match self.endpoint.clone() {
            Some(url) => {
                builder.with_service_target_resolver_fn(move |mut target: genai::ServiceTarget| {
                    target.endpoint = genai::resolver::Endpoint::from_owned(url.clone());
                    Ok(target)
                })
            }
            None => builder,
        };
        let client = builder
            .build()
            .map_err(|e| stamp(classify_genai_error(&e), resolved))?;

        let iden = ModelIden::new(AdapterKind::Anthropic, resolved.model_id.clone());
        // One wait serves the send and every event: each arm that takes it
        // returns.
        let cancelled = cancel.cancelled();
        tokio::pin!(cancelled);
        let response = tokio::select! {
            biased;
            _ = &mut cancelled => return Err(ModelError::new(Stop::Cancelled)),
            result =
                client.exec_chat_stream(iden, prepared.chat_request, Some(&prepared.options)) =>
            {
                result.map_err(|e| stamp(classify_genai_error(&e), resolved))?
            }
        };

        let stream = response.stream;
        futures_util::pin_mut!(stream);
        let mut translator = AnthropicStreamTranslator::new(resolved.clone());
        loop {
            tokio::select! {
                biased;
                _ = &mut cancelled => {
                    // Dropping `stream` aborts the download.
                    return Err(ModelError::new(Stop::Cancelled));
                }
                item = stream.next() => match item {
                    Some(Ok(event)) => match translator.push(event, &*emit) {
                        SessionUpdate::Pending => {}
                        SessionUpdate::Completed(reply) => return Ok(finished(reply)),
                        SessionUpdate::Stopped(error) => return Err(stamp(error, resolved)),
                    },
                    Some(Err(error)) => return Err(stamp(classify_genai_error(&error), resolved)),
                    None => match translator.finish() {
                        SessionUpdate::Completed(reply) => return Ok(finished(reply)),
                        SessionUpdate::Stopped(error) => return Err(stamp(error, resolved)),
                        SessionUpdate::Pending => {
                            return Err(stamp(
                                ModelError::with_code(
                                    Stop::Transient,
                                    "early_eof",
                                    "provider stream ended before a complete response",
                                ),
                                resolved,
                            ));
                        }
                    },
                },
            }
        }
    }
}

impl Model for AnthropicGenaiModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let mut trace = RequestTrace::begin(
            &self.resolved.provider,
            &self.resolved.connection_id,
            &self.resolved.model_id,
            "loop",
        );
        Box::pin(async move {
            let span = trace.span.clone();
            let result = self.attempt_inner(req, cancel, emit).instrument(span).await;
            match &result {
                Ok(reply) => trace.succeed(reply),
                Err(error) => trace.fail(error),
            }
            result
        })
    }
}

impl DirectModel for AnthropicGenaiModel {
    fn request(&self, req: DirectRequest, cancel: CancelToken) -> Pending<'_, ResultOf<Reply>> {
        let mut trace = RequestTrace::begin(
            &self.resolved.provider,
            &self.resolved.connection_id,
            &self.resolved.model_id,
            "direct",
        );
        Box::pin(async move {
            let span = trace.span.clone();
            let traced: Result<Reply, ModelError> = async {
                // Direct requests name this adapter's single alias
                // exactly; anything else is unknown here, never rerouted.
                let alias = req.model.as_deref().unwrap_or("");
                if alias != self.resolved.alias {
                    return Err(ModelError::with_code(
                        Stop::Failed,
                        "unknown_alias",
                        format!("no model alias `{alias}` in the catalog"),
                    ));
                }
                let request = Request {
                    effort: Default::default(),
                    model: self.resolved.model_id.clone(),
                    connection: self.resolved.connection_id.clone(),
                    input: req.input,
                    tools: req.tools,
                    web_search: req.web_search,
                };
                self.attempt_inner(Arc::new(request), cancel, Arc::clone(&self.preview))
                    .await
            }
            .instrument(span)
            .await;
            match &traced {
                Ok(reply) => trace.succeed(reply),
                Err(error) => trace.fail(error),
            }
            match traced {
                Ok(reply) => Ok(reply),
                Err(error) if error.is_cancelled() => Err(Fault::Cancelled),
                Err(error) => Err(Fault::Model(error)),
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Offline tests. Synthetic genai events only: nothing here builds a
// live client against a service, reads a real credential, or touches
// the network. Live-path tests exercise only pre-send strict checks.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::openai::OpenAiDecoder;
    use crate::providers::{Credential, ProviderDecoder, StaticCredentialSource};
    use std::sync::Mutex;

    // Single shared fixture source: the JSON event sequences in
    // tests/data/anthropic/ and the one parser for them live in
    // tests/support/anthropic.rs. Included here test-only (never
    // in production code); 6D integration tests include the same
    // file via #[path]. include! (not #[path] mod) because this
    // inline module's would-be directory does not exist on disk.
    #[expect(dead_code, reason = "the integration suites use the other fixtures")]
    mod fixtures {
        extern crate self as mote;
        include!("../../tests/support/anthropic.rs");
    }
    use crate::contracts::{Limits, Status};
    use fixtures::*;
    use genai::chat::StreamChunk;

    const FRAGMENTED_CALLS_SSE: &str =
        include_str!("../../tests/data/responses/fragmented_calls.sse");

    fn resolved() -> ResolvedModel {
        anthropic_resolved()
    }

    /// The neutral request both adapters must mean identically:
    /// instruction, user turn, assistant text + tool call, tool
    /// outcome, user follow-up.
    fn collect() -> (Arc<Mutex<Vec<Preview>>>, Arc<dyn Fn(Preview) + Send + Sync>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = {
            let seen = Arc::clone(&seen);
            Arc::new(move |preview| seen.lock().unwrap().push(preview))
                as Arc<dyn Fn(Preview) + Send + Sync>
        };
        (seen, sink)
    }

    fn run_events(events: Vec<ChatStreamEvent>) -> (SessionUpdate, Vec<Preview>) {
        let (seen, emit) = collect();
        let mut translator = AnthropicStreamTranslator::new(resolved());
        let mut update = SessionUpdate::Pending;
        for event in events {
            update = translator.push(event, &*emit);
            if !matches!(update, SessionUpdate::Pending) {
                break;
            }
        }
        let previews = seen.lock().unwrap().clone();
        (update, previews)
    }

    fn tool_chunk(call_id: &str, fn_name: &str, arguments: Value) -> ChatStreamEvent {
        ChatStreamEvent::ToolCallChunk(ToolChunk {
            tool_call: ToolCall {
                call_id: call_id.to_string(),
                fn_name: fn_name.to_string(),
                fn_arguments: arguments,
                thought_signatures: None,
            },
        })
    }

    fn end_event(
        stop: Option<StopReason>,
        text: &str,
        calls: Vec<ToolCall>,
        usage: Option<genai::chat::Usage>,
    ) -> ChatStreamEvent {
        let mut parts = vec![ContentPart::Text(text.to_string())];
        parts.extend(calls.into_iter().map(ContentPart::ToolCall));
        ChatStreamEvent::End(StreamEnd {
            captured_usage: usage,
            captured_stop_reason: stop,
            captured_content: Some(MessageContent::from_parts(parts)),
            captured_reasoning_content: None,
            captured_response_id: Some("msg_synth".to_string()),
        })
    }

    fn stopped_parts(update: &SessionUpdate) -> (Stop, Option<String>) {
        match update {
            SessionUpdate::Stopped(error) => (error.stop.clone(), error.code.clone()),
            other => panic!("expected Stopped, got {other:?}"),
        }
    }

    // -- Conversion.

    #[test]
    fn conversion_preserves_tool_exchange_and_matches_openai_encode() {
        let resolved = resolved();
        let req = neutral_request();
        let (mut chat_req, options) =
            to_genai_chat_request(&resolved, &req).expect("conversion succeeds");
        assert!(options.capture_usage.unwrap_or(false));
        assert!(options.capture_content.unwrap_or(false));
        assert!(options.capture_tool_calls.unwrap_or(false));

        // A marked system prompt travels as a message; see `mark_for_cache`.
        let system = chat_req.messages.remove(0);
        assert_eq!(system.role, ChatRole::System);
        assert_eq!(system.content.texts(), vec!["Be terse."]);
        assert_eq!(chat_req.messages.len(), 4);
        assert!(matches!(
            chat_req.messages[0].role,
            genai::chat::ChatRole::User
        ));
        assert_eq!(
            chat_req.messages[0].content.texts(),
            vec!["Weather in Paris?"]
        );
        // Assistant: text part followed by the tool call, ids and
        // JSON arguments preserved as a value.
        let assistant_parts = chat_req.messages[1].content.parts();
        assert_eq!(assistant_parts.len(), 2);
        assert_eq!(
            assistant_parts[0].as_text(),
            Some("Let me look that up. One moment.")
        );
        let recorded = chat_req.messages[1].content.tool_calls();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].call_id, "toolu_01");
        assert_eq!(recorded[0].fn_name, "lookup");
        assert_eq!(
            recorded[0].fn_arguments,
            serde_json::json!({"city": "Paris", "units": "metric"})
        );
        // Tool outcome: one grouped tool-response message carrying
        // the outcome id and content.
        let tool_parts = chat_req.messages[2].content.parts();
        assert_eq!(tool_parts.len(), 1);
        match &tool_parts[0] {
            ContentPart::ToolResponse(response) => {
                assert_eq!(response.call_id, "toolu_01");
                assert_eq!(response.content, "sunny, 21C");
            }
            other => panic!("expected tool response part, got {other:?}"),
        }
        assert_eq!(chat_req.messages[3].content.texts(), vec!["Thanks."]);
        let tools = chat_req.tools.expect("tools converted");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name.to_string(), "lookup");
        let description = "Look up the weather in a city.";
        assert_eq!(tools[0].description.as_deref(), Some(description));
        assert_eq!(
            tools[0].schema,
            Some(
                serde_json::json!({"type":"object","properties":{"city":{"type":"string"},"units":{"type":"string"}},"required":["city"]})
            )
        );

        // The same neutral request through the OpenAI encoder must
        // mean the same thing: same instructions, same tool
        // definition, same call id/name/arguments and tool output.
        let openai_resolved = ResolvedModel {
            model_id: "gpt-fake".to_string(),
            connection_id: "conn-1".to_string(),
            provider: "openai".to_string(),
            ..resolved.clone()
        };
        let encoded = OpenAiDecoder
            .encode(&openai_resolved, &req)
            .expect("openai encode");
        let body: Value = serde_json::from_slice(&encoded.body).expect("openai body");
        assert_eq!(body["instructions"], Value::String("Be terse.".to_string()));
        assert_eq!(
            body["tools"][0]["name"],
            Value::String("lookup".to_string())
        );
        assert_eq!(body["tools"][0]["description"], description);
        assert_eq!(
            body["tools"][0]["parameters"]["properties"]["city"]["type"],
            Value::String("string".to_string())
        );
        let input = body["input"].as_array().expect("openai input");
        let fn_call = input
            .iter()
            .find(|item| item["type"] == "function_call")
            .expect("function_call item");
        assert_eq!(fn_call["call_id"], Value::String("toolu_01".to_string()));
        assert_eq!(fn_call["name"], Value::String("lookup".to_string()));
        let openai_args: Value =
            serde_json::from_str(fn_call["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(openai_args, recorded[0].fn_arguments);
        let fn_output = input
            .iter()
            .find(|item| item["type"] == "function_call_output")
            .expect("function_call_output item");
        assert_eq!(fn_output["call_id"], Value::String("toolu_01".to_string()));
        assert_eq!(fn_output["output"], Value::String("sunny, 21C".to_string()));
    }

    #[test]
    fn conversion_rejects_invalid_definitions_and_recorded_calls() {
        let resolved = resolved();
        let cases: Vec<(Request, &str)> = vec![
            (
                Request {
                    tools: vec![lookup_tool(), lookup_tool()],
                    ..neutral_request()
                },
                "duplicate_tool_name",
            ),
            (
                Request {
                    tools: vec![Definition::new("bad", "not json")],
                    ..neutral_request()
                },
                "invalid_tool_schema",
            ),
            (
                Request {
                    tools: vec![Definition::new("bad", "[1,2]")],
                    ..neutral_request()
                },
                "invalid_tool_schema",
            ),
            (
                Request {
                    tools: vec![Definition::new("  ", "{}")],
                    ..neutral_request()
                },
                "invalid_tool_name",
            ),
        ];
        for (req, code) in cases {
            let error = to_genai_chat_request(&resolved, &req).expect_err("conversion must fail");
            assert_eq!(error.stop, Stop::Failed);
            assert_eq!(error.code.as_deref(), Some(code));
        }

        // Empty resolved model id.
        let mut empty_model = resolved.clone();
        empty_model.model_id = "  ".to_string();
        let error =
            to_genai_chat_request(&empty_model, &neutral_request()).expect_err("empty model fails");
        assert_eq!(error.code.as_deref(), Some("invalid_model"));

        // Recorded call with unparseable arguments.
        let mut req = neutral_request();
        if let Message::Conversation(Entry::Assistant(reply)) = &mut req.input[2] {
            reply.calls[0].args = "{oops".to_string();
        }
        let error = to_genai_chat_request(&resolved, &req).expect_err("bad recorded args fail");
        assert_eq!(error.code.as_deref(), Some("malformed_call_arguments"));

        // Recorded call without an id.
        let mut req = neutral_request();
        if let Message::Conversation(Entry::Assistant(reply)) = &mut req.input[2] {
            reply.calls[0].id = String::new();
        }
        let error =
            to_genai_chat_request(&resolved, &req).expect_err("id-less recorded call fails");
        assert_eq!(error.code.as_deref(), Some("malformed_tool_call"));
    }

    // -- Stream translation against fixtures.

    #[test]
    fn translator_tool_exchange_fixture() {
        let (update, previews) = run_events(load_fixture_events("tool_exchange"));
        assert_eq!(
            previews,
            vec![
                Preview::Text("Let me look that up. ".to_string()),
                Preview::Text("Let me look that up. One moment.".to_string()),
                Preview::Tool(ToolPreview::new("lookup", "{\"ci")),
                Preview::Tool(ToolPreview::new("lookup", "{\"city\": \"Par")),
                Preview::Tool(ToolPreview::new(
                    "lookup",
                    "{\"city\": \"Paris\", \"units\": \"metric\"}"
                )),
            ]
        );
        let SessionUpdate::Completed(reply) = update else {
            panic!("expected Completed, got {update:?}");
        };
        assert_eq!(reply.text, "Let me look that up. One moment.");
        assert_eq!(reply.calls.len(), 1);
        assert_eq!(reply.calls[0].id, "toolu_01");
        assert_eq!(reply.calls[0].name, "lookup");
        assert_eq!(reply.calls[0].args, r#"{"city":"Paris","units":"metric"}"#);
        let usage = reply.usage.expect("usage preserved");
        assert_eq!(usage.input_tokens, Some(42));
        assert_eq!(usage.output_tokens, Some(17));
        assert_eq!(usage.total_tokens, Some(59));
        assert_eq!(usage.cached_tokens, Some(10));
        assert_eq!(usage.reasoning_tokens, None);
        let metadata = reply.metadata.expect("metadata stamped");
        assert_eq!(metadata.provider, ANTHROPIC_PROVIDER);
        assert_eq!(metadata.model, "claude-fake");
        assert_eq!(metadata.connection, "anthropic-1");
        assert_eq!(metadata.response_id.as_deref(), Some("msg_ant_1"));
    }

    #[test]
    fn translator_text_complete_fixture() {
        let (update, previews) = run_events(load_fixture_events("text_complete"));
        assert_eq!(
            previews,
            vec![
                Preview::Text("Hel".to_string()),
                Preview::Text("Hello".to_string()),
            ]
        );
        let SessionUpdate::Completed(reply) = update else {
            panic!("expected Completed, got {update:?}");
        };
        assert_eq!(reply.text, "Hello");
        assert!(reply.calls.is_empty());
        let usage = reply.usage.expect("usage preserved");
        assert_eq!(usage.input_tokens, Some(11));
        assert_eq!(usage.output_tokens, Some(7));
        assert_eq!(usage.total_tokens, Some(18));
        assert_eq!(usage.cached_tokens, Some(3));
        assert_eq!(usage.reasoning_tokens, Some(2));
    }

    #[test]
    fn translator_truncated_fixture_refuses_dispatch() {
        // Genai emits a well-formed End for max_tokens, partial
        // tool input included. The stop reason alone must refuse
        // dispatch: no Completed, no calls released.
        let (update, _) = run_events(load_fixture_events("truncated_max_tokens"));
        let (stop, code) = stopped_parts(&update);
        assert_eq!(stop, Stop::Truncated);
        assert_eq!(code.as_deref(), Some("max_tokens"));
        assert!(
            !matches!(stop, Stop::Transient),
            "truncation is never retried as transient"
        );
    }

    #[test]
    fn translator_completed_stop_with_tool_calls_refuses_dispatch() {
        let chunk = || {
            ChatStreamEvent::Chunk(StreamChunk {
                content: "Hi".to_string(),
            })
        };
        let captured = ToolCall {
            call_id: "toolu_01".to_string(),
            fn_name: "lookup".to_string(),
            fn_arguments: serde_json::json!({"city": "Paris"}),
            thought_signatures: None,
        };

        // end_turn with a captured call that agrees with the
        // streamed fragment: content cross-checks pass, but the
        // stop evidence is not tool_use, so nothing dispatches.
        let (update, _) = run_events(vec![
            chunk(),
            tool_chunk(
                "toolu_01",
                "lookup",
                Value::String("{\"city\":\"Paris\"}".to_string()),
            ),
            end_event(
                Some(StopReason::from("end_turn".to_string())),
                "Hi",
                vec![captured],
                None,
            ),
        ]);
        let (stop, code) = stopped_parts(&update);
        assert_eq!(stop, Stop::Failed);
        assert_eq!(code.as_deref(), Some("inconsistent_stop"));

        // stop_sequence with no capture: the streamed fragment
        // alone must not dispatch either.
        let bare_end = match end_event(
            Some(StopReason::StopSequence("stop_sequence".to_string())),
            "Hi",
            vec![],
            None,
        ) {
            ChatStreamEvent::End(mut end) => {
                end.captured_content = None;
                ChatStreamEvent::End(end)
            }
            other => panic!("expected End, got {other:?}"),
        };
        let (update, _) = run_events(vec![
            chunk(),
            tool_chunk(
                "toolu_01",
                "lookup",
                Value::String("{\"city\":\"Paris\"}".to_string()),
            ),
            bare_end,
        ]);
        let (stop, code) = stopped_parts(&update);
        assert_eq!(stop, Stop::Failed);
        assert_eq!(code.as_deref(), Some("inconsistent_stop"));
    }

    #[test]
    fn translator_model_context_window_exceeded_is_overflow() {
        // Genai maps Anthropic's model_context_window_exceeded to
        // StopReason::MaxTokens; it is an input-window overflow,
        // not an output truncation (max_tokens), and must not be
        // retried unchanged.
        let (update, _) = run_events(vec![end_event(
            Some(StopReason::from(
                "model_context_window_exceeded".to_string(),
            )),
            "Hi",
            vec![],
            None,
        )]);
        let (stop, code) = stopped_parts(&update);
        assert_eq!(stop, Stop::ContextOverflow);
        assert_eq!(code.as_deref(), Some("model_context_window_exceeded"));

        // Classifier parity for the same provider code over HTTP.
        let error = classify_genai_error(&http_error(
            413,
            r#"{"error":{"code":"model_context_window_exceeded"}}"#,
        ));
        assert_eq!(error.stop, Stop::ContextOverflow);
        assert_eq!(error.code.as_deref(), Some("model_context_window_exceeded"));
    }

    #[test]
    fn translator_interrupted_stream_is_transient_early_eof() {
        // Stream vanishes with neither End nor error: identified
        // interruption (retryable against the same address).
        let (seen, emit) = collect();
        let mut translator = AnthropicStreamTranslator::new(resolved());
        for event in load_fixture_events("tool_exchange")
            .into_iter()
            .filter(|event| !matches!(event, ChatStreamEvent::End(_)))
        {
            assert!(matches!(
                translator.push(event, &*emit),
                SessionUpdate::Pending
            ));
        }
        let update = translator.finish();
        let (stop, code) = stopped_parts(&update);
        assert_eq!(stop, Stop::Transient);
        assert!(matches!(stop, Stop::Transient));
        assert_eq!(code.as_deref(), Some("early_eof"));
        assert_eq!(
            seen.lock().unwrap().len(),
            5,
            "previews were emitted before the interruption"
        );

        // Empty stream: same identified interruption.
        let mut translator = AnthropicStreamTranslator::new(resolved());
        let (stop, code) = stopped_parts(&translator.finish());
        assert_eq!(stop, Stop::Transient);
        assert_eq!(code.as_deref(), Some("early_eof"));
    }

    #[test]
    fn translator_end_without_stop_reason_fails_closed() {
        let events = vec![
            ChatStreamEvent::Chunk(StreamChunk {
                content: "Hi".to_string(),
            }),
            end_event(None, "Hi", vec![], None),
        ];
        let (update, _) = run_events(events);
        let (stop, code) = stopped_parts(&update);
        assert_eq!(stop, Stop::Failed);
        assert_eq!(code.as_deref(), Some("malformed_completion"));
    }

    #[test]
    fn translator_tool_use_end_without_calls_fails() {
        let events = vec![end_event(
            Some(StopReason::from("tool_use".to_string())),
            "",
            vec![],
            None,
        )];
        let (update, _) = run_events(events);
        let (stop, code) = stopped_parts(&update);
        assert_eq!(stop, Stop::Failed);
        assert_eq!(code.as_deref(), Some("malformed_completion"));
    }

    #[test]
    fn translator_unknown_and_refused_stop_reasons_fail_closed() {
        let (update, _) = run_events(vec![end_event(
            Some(StopReason::Other("mystery_stop".to_string())),
            "",
            vec![],
            None,
        )]);
        let (stop, code) = stopped_parts(&update);
        assert_eq!(stop, Stop::Failed);
        assert_eq!(code.as_deref(), Some("mystery_stop"));

        let (update, _) = run_events(vec![end_event(
            Some(StopReason::ContentFilter("refusal".to_string())),
            "",
            vec![],
            None,
        )]);
        let (stop, code) = stopped_parts(&update);
        assert_eq!(stop, Stop::Failed);
        assert_eq!(code.as_deref(), Some("refusal"));
    }

    #[test]
    fn translator_cross_checks_captured_content() {
        let lookup = |args: Value| ToolCall {
            call_id: "toolu_01".to_string(),
            fn_name: "lookup".to_string(),
            fn_arguments: args,
            thought_signatures: None,
        };
        let streamed = || {
            vec![
                ChatStreamEvent::Chunk(StreamChunk {
                    content: "Hi".to_string(),
                }),
                tool_chunk(
                    "toolu_01",
                    "lookup",
                    Value::String("{\"city\":\"Paris\"}".to_string()),
                ),
            ]
        };

        // Captured text disagrees with streamed text.
        let mut events = streamed();
        events.push(end_event(
            Some(StopReason::ToolCall("tool_use".to_string())),
            "Changed",
            vec![lookup(serde_json::json!({"city": "Paris"}))],
            None,
        ));
        let (update, _) = run_events(events);
        let (stop, code) = stopped_parts(&update);
        assert_eq!(stop, Stop::Failed);
        assert_eq!(code.as_deref(), Some("inconsistent_text"));

        // Captured arguments disagree with the streamed snapshot.
        let mut events = streamed();
        events.push(end_event(
            Some(StopReason::ToolCall("tool_use".to_string())),
            "Hi",
            vec![lookup(serde_json::json!({"city": "Berlin"}))],
            None,
        ));
        let (update, _) = run_events(events);
        let (_stop, code) = stopped_parts(&update);
        assert_eq!(code.as_deref(), Some("inconsistent_call_arguments"));

        // Streamed fragment missing from the capture.
        let mut events = streamed();
        events.push(end_event(
            Some(StopReason::ToolCall("tool_use".to_string())),
            "Hi",
            vec![],
            None,
        ));
        let (update, _) = run_events(events);
        let (_stop, code) = stopped_parts(&update);
        assert_eq!(code.as_deref(), Some("inconsistent_call"));

        // Captured name changed.
        let renamed = ToolCall {
            fn_name: "other".to_string(),
            ..lookup(serde_json::json!({"city": "Paris"}))
        };
        let mut events = streamed();
        events.push(end_event(
            Some(StopReason::ToolCall("tool_use".to_string())),
            "Hi",
            vec![renamed],
            None,
        ));
        let (update, _) = run_events(events);
        let (_stop, code) = stopped_parts(&update);
        assert_eq!(code.as_deref(), Some("inconsistent_call"));

        // Duplicate captured ids.
        let mut events = streamed();
        events.push(end_event(
            Some(StopReason::ToolCall("tool_use".to_string())),
            "Hi",
            vec![
                lookup(serde_json::json!({"city": "Paris"})),
                lookup(serde_json::json!({"city": "Paris"})),
            ],
            None,
        ));
        let (update, _) = run_events(events);
        let (_stop, code) = stopped_parts(&update);
        assert_eq!(code.as_deref(), Some("inconsistent_call"));

        // Name change mid-stream for one call id.
        let mut events = streamed();
        events.push(tool_chunk(
            "toolu_01",
            "renamed",
            Value::String("{}".to_string()),
        ));
        let (update, _) = run_events(events);
        let (_stop, code) = stopped_parts(&update);
        assert_eq!(code.as_deref(), Some("inconsistent_call"));
    }

    #[test]
    fn translator_cumulative_tool_chunks_replace_not_append() {
        let (update, previews) = run_events(vec![
            tool_chunk("toolu_09", "lookup", Value::String("{\"a\"".to_string())),
            tool_chunk("toolu_09", "lookup", Value::String("{\"a\":1}".to_string())),
            end_event(
                Some(StopReason::ToolCall("tool_use".to_string())),
                "",
                vec![ToolCall {
                    call_id: "toolu_09".to_string(),
                    fn_name: "lookup".to_string(),
                    fn_arguments: serde_json::json!({"a": 1}),
                    thought_signatures: None,
                }],
                None,
            ),
        ]);
        assert_eq!(
            previews,
            vec![
                Preview::Tool(ToolPreview::new("lookup", "{\"a\"")),
                Preview::Tool(ToolPreview::new("lookup", "{\"a\":1}")),
            ],
            "second preview is the cumulative snapshot, not a concatenation"
        );
        let SessionUpdate::Completed(reply) = update else {
            panic!("expected Completed, got {update:?}");
        };
        assert_eq!(reply.calls[0].args, "{\"a\":1}");
    }

    #[test]
    fn translator_terminal_is_cached() {
        let (seen, emit) = collect();
        let mut translator = AnthropicStreamTranslator::new(resolved());
        let first = translator.push(
            end_event(
                Some(StopReason::Completed("end_turn".to_string())),
                "",
                vec![],
                None,
            ),
            &*emit,
        );
        let SessionUpdate::Completed(reply) = &first else {
            panic!("expected Completed, got {first:?}");
        };
        assert_eq!(reply.text, "");
        // Late events after the terminal End return the same update
        // and emit nothing.
        let second = translator.push(
            ChatStreamEvent::Chunk(StreamChunk {
                content: "late".to_string(),
            }),
            &*emit,
        );
        assert_eq!(second, first);
        assert!(seen.lock().unwrap().is_empty());
    }

    // -- Error classification.

    fn http_error(status: u16, body: &str) -> genai::Error {
        genai::Error::HttpError {
            status: reqwest::StatusCode::from_u16(status).expect("status"),
            canonical_reason: "synthetic".to_string(),
            body: body.to_string(),
            headers: Box::new(reqwest::header::HeaderMap::new()),
        }
    }

    #[test]
    fn classify_http_and_stream_errors() {
        let cases: Vec<(genai::Error, Stop, &str, Option<u16>)> = vec![
            (
                http_error(
                    401,
                    r#"{"type":"error","error":{"type":"authentication_error","message":"bad key sk-secret"}}"#,
                ),
                Stop::AuthDenied,
                "authentication_error",
                Some(401),
            ),
            (
                http_error(
                    403,
                    r#"{"error":{"type":"permission_error","message":"no"}}"#,
                ),
                Stop::AuthDenied,
                "permission_error",
                Some(403),
            ),
            (
                http_error(
                    429,
                    r#"{"error":{"type":"rate_limit_error","message":"slow down"}}"#,
                ),
                Stop::Transient,
                "rate_limit_error",
                Some(429),
            ),
            (
                http_error(
                    429,
                    r#"{"error":{"type":"insufficient_quota","message":"pay up"}}"#,
                ),
                Stop::Limit,
                "insufficient_quota",
                Some(429),
            ),
            (
                http_error(
                    400,
                    r#"{"error":{"type":"prompt_too_long","message":"too big"}}"#,
                ),
                Stop::ContextOverflow,
                "prompt_too_long",
                Some(400),
            ),
            (
                http_error(
                    413,
                    r#"{"error":{"type":"request_too_large","message":"too big"}}"#,
                ),
                Stop::ContextOverflow,
                "request_too_large",
                Some(413),
            ),
            (
                http_error(
                    400,
                    r#"{"error":{"type":"invalid_request_error","message":"bad"}}"#,
                ),
                Stop::Failed,
                "invalid_request_error",
                Some(400),
            ),
            (
                http_error(500, r#"{"error":{"type":"api_error","message":"boom"}}"#),
                Stop::Transient,
                "api_error",
                Some(500),
            ),
            (
                http_error(
                    529,
                    r#"{"error":{"type":"overloaded_error","message":"busy"}}"#,
                ),
                Stop::Transient,
                "overloaded_error",
                Some(529),
            ),
            (
                http_error(400, r#"{"error":{"type":"mystery_code","message":"?"}}"#),
                Stop::Failed,
                "mystery_code",
                Some(400),
            ),
            (
                genai::Error::ChatResponse {
                    model_iden: ModelIden::new(AdapterKind::Anthropic, "claude-fake"),
                    body: serde_json::json!({"type":"error","error":{"type":"overloaded_error","message":"busy sk-secret"}}),
                },
                Stop::Transient,
                "overloaded_error",
                None,
            ),
            (
                genai::Error::ChatResponse {
                    model_iden: ModelIden::new(AdapterKind::Anthropic, "claude-fake"),
                    body: serde_json::json!({"type":"error","error":{"type":"weird_error","message":"?"}}),
                },
                Stop::Failed,
                "weird_error",
                None,
            ),
            (
                genai::Error::NoAuthData {
                    model_iden: ModelIden::new(AdapterKind::Anthropic, "claude-fake"),
                },
                Stop::AuthDenied,
                "no_auth_data",
                None,
            ),
            (
                genai::Error::StreamParse {
                    model_iden: ModelIden::new(AdapterKind::Anthropic, "claude-fake"),
                    serde_error: serde_json::from_str::<Value>("{").expect_err("parse fails"),
                },
                Stop::Failed,
                "stream_parse_error",
                None,
            ),
        ];
        for (error, stop, code, status) in cases {
            let classified = classify_genai_error(&error);
            assert_eq!(classified.stop, stop, "code {code}");
            assert_eq!(classified.code.as_deref(), Some(code));
            assert_eq!(classified.http_status, status, "code {code}");
            assert!(
                !format!("{:?}", classified).contains("sk-secret"),
                "provider payload must never leak into the typed error: {classified:?}"
            );
            assert!(
                !classified
                    .message
                    .as_deref()
                    .unwrap_or_default()
                    .contains("sk-secret")
            );
        }
        // Transient is identified-only: unknown shapes fail closed.
        let classified =
            classify_genai_error(&genai::Error::Internal("sk-secret guts".to_string()));
        assert_eq!(classified.stop, Stop::Failed);
        assert!(!classified.is_transient());
        assert!(!format!("{:?}", classified).contains("sk-secret"));
    }

    // -- Live adapter strictness (pre-send paths only; by construction
    //    none of these tests can reach a network or a real credential).

    fn credentials() -> StaticCredentialSource {
        StaticCredentialSource::new().with_credential(
            "anthropic-1",
            Credential::api_key("anthropic-1", "sk-test-secret"),
        )
    }

    #[test]
    fn live_model_rejects_wrong_provider_and_kind_at_construction() {
        let mut openai = resolved();
        openai.provider = "openai".to_string();
        let error = AnthropicGenaiModel::new(openai, Arc::new(credentials()))
            .expect_err("openai route refused");
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("provider_mismatch"));

        let mut subscription = resolved();
        subscription.kind = ConnectionKind::ChatGptSubscription;
        let error = AnthropicGenaiModel::new(subscription, Arc::new(credentials()))
            .expect_err("subscription refused");
        assert_eq!(error.code.as_deref(), Some("unsupported_connection_kind"));
    }

    #[tokio::test]
    async fn prepare_attempt_strict_pre_send_failures() {
        // Every case goes through prepare_attempt only: no genai
        // client is built and nothing is sent, whatever the
        // validation outcome — a regression in the strict checks
        // cannot fall back to a live attempt from tests.
        let model =
            AnthropicGenaiModel::new(resolved(), Arc::new(credentials())).expect("model builds");

        // Wrong address: refused before credential fetch or send.
        let mut wrong = neutral_request();
        wrong.model = "gpt-fake".to_string();
        wrong.connection = "conn-1".to_string();
        let error = model
            .prepare_attempt(&wrong, CancelToken::new())
            .await
            .expect_err("wrong address refused");
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("unknown_address"));
        assert_eq!(error.provider.as_deref(), Some(ANTHROPIC_PROVIDER));
        assert_eq!(error.connection.as_deref(), Some("anthropic-1"));

        // Cancelled before anything.
        let token = CancelToken::new();
        token.cancel();
        let error = model
            .prepare_attempt(&neutral_request(), token)
            .await
            .expect_err("cancelled attempt");
        assert_eq!(error.stop, Stop::Cancelled);

        // Missing credential: no entry for this connection.
        let missing = AnthropicGenaiModel::new(resolved(), Arc::new(StaticCredentialSource::new()))
            .expect("model builds");
        let error = missing
            .prepare_attempt(&neutral_request(), CancelToken::new())
            .await
            .expect_err("missing credential refused");
        assert_eq!(error.stop, Stop::AuthDenied);
        assert_eq!(error.code.as_deref(), Some("credential_unavailable"));
        assert_eq!(error.provider.as_deref(), Some(ANTHROPIC_PROVIDER));
        assert_eq!(error.connection.as_deref(), Some("anthropic-1"));

        // Credential belonging to another connection: refused.
        let foreign = StaticCredentialSource::new().with_credential(
            "anthropic-1",
            Credential::api_key("someone-else", "sk-test-secret"),
        );
        let model = AnthropicGenaiModel::new(resolved(), Arc::new(foreign)).expect("model builds");
        let error = model
            .prepare_attempt(&neutral_request(), CancelToken::new())
            .await
            .expect_err("foreign credential refused");
        assert_eq!(error.stop, Stop::AuthDenied);
        assert_eq!(
            error.code.as_deref(),
            Some("credential_connection_mismatch")
        );

        // Empty credential: refused.
        let empty = StaticCredentialSource::new()
            .with_credential("anthropic-1", Credential::api_key("anthropic-1", "  "));
        let model = AnthropicGenaiModel::new(resolved(), Arc::new(empty)).expect("model builds");
        let error = model
            .prepare_attempt(&neutral_request(), CancelToken::new())
            .await
            .expect_err("empty credential refused");
        assert_eq!(error.stop, Stop::AuthDenied);
        assert_eq!(error.code.as_deref(), Some("empty_credential"));

        // Conversion failure (duplicate tools) after a valid
        // credential: typed, stamped, and still no send.
        let model =
            AnthropicGenaiModel::new(resolved(), Arc::new(credentials())).expect("model builds");
        let mut dup = neutral_request();
        dup.tools = vec![lookup_tool(), lookup_tool()];
        let error = model
            .prepare_attempt(&dup, CancelToken::new())
            .await
            .expect_err("duplicate tools refused");
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("duplicate_tool_name"));
        assert_eq!(error.provider.as_deref(), Some(ANTHROPIC_PROVIDER));
    }

    #[tokio::test]
    async fn prepare_attempt_valid_converts_without_sending() {
        let model =
            AnthropicGenaiModel::new(resolved(), Arc::new(credentials())).expect("model builds");
        let prepared = model
            .prepare_attempt(&neutral_request(), CancelToken::new())
            .await
            .expect("valid attempt prepares");
        assert_eq!(prepared.secret, "sk-test-secret");
        assert_eq!(prepared.chat_request.messages.len(), 5);
        let tools = prepared.chat_request.tools.expect("tools converted");
        assert_eq!(tools.len(), 1);
    }

    #[test]
    fn same_fragmented_calls_agree_across_adapters() {
        // OpenAI side: the recorded Responses SSE fixture through
        // the real OpenAiDecoder session.
        let openai_resolved = ResolvedModel {
            effort_support: Default::default(),
            alias: "fast".to_string(),
            model_id: "gpt-fake".to_string(),
            connection_id: "conn-1".to_string(),
            kind: ConnectionKind::ApiKey,
            provider: "openai".to_string(),
            limits: Limits {
                window: 1000,
                reserve: 100,
                framing: 10,
            },
        };
        let decoder = OpenAiDecoder;
        let mut session = decoder.session(&openai_resolved);
        let mut openai_update = SessionUpdate::Pending;
        for chunk in FRAGMENTED_CALLS_SSE.as_bytes().chunks(7) {
            openai_update = session.push(chunk, &|_| {});
            if !matches!(openai_update, SessionUpdate::Pending) {
                break;
            }
        }
        let SessionUpdate::Completed(openai_reply) = openai_update else {
            panic!("openai session must complete");
        };

        // Anthropic side: the equivalent genai cumulative-chunk
        // sequence through the translator.
        let captured_args = |path: &str, extra: Value| {
            let mut object = serde_json::Map::new();
            object.insert("path".to_string(), Value::String(path.to_string()));
            if let Value::Object(extra) = extra {
                object.extend(extra);
            }
            Value::Object(object)
        };
        let events = vec![
            ChatStreamEvent::Start,
            tool_chunk(
                "call_read_1",
                "read",
                Value::String("{\"path\":".to_string()),
            ),
            tool_chunk(
                "call_edit_1",
                "edit",
                Value::String("{\"path\":\"a.txt\",".to_string()),
            ),
            tool_chunk(
                "call_read_1",
                "read",
                Value::String("{\"path\":\"README.md\"}".to_string()),
            ),
            tool_chunk(
                "call_edit_1",
                "edit",
                Value::String("{\"path\":\"a.txt\",\"old\":\"x\",\"new\":\"y\"}".to_string()),
            ),
            end_event(
                Some(StopReason::ToolCall("tool_use".to_string())),
                "",
                vec![
                    ToolCall {
                        call_id: "call_read_1".to_string(),
                        fn_name: "read".to_string(),
                        fn_arguments: captured_args("README.md", Value::Null),
                        thought_signatures: None,
                    },
                    ToolCall {
                        call_id: "call_edit_1".to_string(),
                        fn_name: "edit".to_string(),
                        fn_arguments: captured_args(
                            "a.txt",
                            serde_json::json!({"old": "x", "new": "y"}),
                        ),
                        thought_signatures: None,
                    },
                ],
                Some(genai::chat::Usage {
                    prompt_tokens: Some(20),
                    prompt_tokens_details: Some(genai::chat::PromptTokensDetails {
                        cache_creation_tokens: None,
                        cache_creation_details: None,
                        cached_tokens: Some(0),
                        audio_tokens: None,
                    }),
                    completion_tokens: Some(15),
                    completion_tokens_details: Some(genai::chat::CompletionTokensDetails {
                        accepted_prediction_tokens: None,
                        rejected_prediction_tokens: None,
                        reasoning_tokens: Some(4),
                        audio_tokens: None,
                    }),
                    total_tokens: Some(35),
                }),
            ),
        ];
        let (anthropic_update, _) = run_events(events);
        let SessionUpdate::Completed(anthropic_reply) = anthropic_update else {
            panic!("anthropic translator must complete, got {anthropic_update:?}");
        };

        assert_eq!(anthropic_reply.text, openai_reply.text);
        assert_eq!(anthropic_reply.calls.len(), openai_reply.calls.len());
        for (anthropic_call, openai_call) in anthropic_reply.calls.iter().zip(&openai_reply.calls) {
            assert_eq!(anthropic_call.id, openai_call.id);
            assert_eq!(anthropic_call.name, openai_call.name);
            let anthropic_args: Value = serde_json::from_str(&anthropic_call.args).unwrap();
            let openai_args: Value = serde_json::from_str(&openai_call.args).unwrap();
            assert_eq!(anthropic_args, openai_args);
        }
        assert_eq!(anthropic_reply.usage, openai_reply.usage);
    }

    // -- Anthropic effort mapping, reasoning replay and wire bodies.
    //
    // Live-path tests point the genai client at a local std TcpListener
    // that replays scripted SSE bodies and records each request body. No
    // real service, credential or network route is involved.

    use crate::effort::{ANTHROPIC_GENAI_MESSAGES, EffortChoice, ResolveMode, resolve_for_route};
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    const SONNET: &str = "claude-sonnet-4-6";
    const OPUS_4_5: &str = "claude-opus-4-5";

    fn route(model: &str) -> ResolvedModel {
        let mut resolved = anthropic_resolved();
        resolved.model_id = model.to_string();
        resolved
    }

    #[test]
    fn go_messages_keeps_native_auth_and_live_conversation_headers() {
        use crate::providers::opencode_go::{CONNECTION_ID, GoCatalog, SESSION_HEADER};
        let spec = GoCatalog::bundled().lookup("claude-haiku-5-5").unwrap();
        let mut resolved = route(&spec.id);
        resolved.connection_id = CONNECTION_ID.to_string();
        resolved.provider = CONNECTION_ID.to_string();
        let endpoint = Endpoint::for_go(&spec, "initial").unwrap();
        let current = Arc::new(Mutex::new("initial".to_string()));
        let read = current.clone();
        let model = AnthropicGenaiModel::for_endpoint(
            resolved,
            Arc::new(credentials()),
            reqwest::Client::new(),
            endpoint,
        )
        .unwrap()
        .with_header_source(Arc::new(move || {
            vec![(SESSION_HEADER.to_string(), read.lock().unwrap().clone())]
        }));
        for session in ["first-session", "resumed-session"] {
            *current.lock().unwrap() = session.to_string();
            let AuthData::RequestOverride { url, headers } =
                model.auth("fixture-key".to_string(), None)
            else {
                panic!("Go Messages must override the Anthropic endpoint");
            };
            assert_eq!(
                url,
                "https://opencode.ai/inference/go/anthropic/v1/messages"
            );
            let headers: Vec<_> = headers.into_iter().collect();
            assert_eq!(
                headers
                    .iter()
                    .filter(|(name, _)| name == SESSION_HEADER)
                    .count(),
                1
            );
            assert!(
                headers
                    .iter()
                    .any(|(name, value)| name == SESSION_HEADER && value == session)
            );
            assert!(
                headers
                    .iter()
                    .any(|(name, value)| name == "x-api-key" && value == "fixture-key")
            );
            assert!(headers.iter().all(|(name, _)| name != "authorization"));
        }
    }

    fn effort_for(model: &str, level: EffortLevel) -> ResolvedEffort {
        resolve_for_route(
            ANTHROPIC_PROVIDER,
            ANTHROPIC_GENAI_MESSAGES,
            model,
            EffortChoice::Level(level),
            ResolveMode::Explicit,
        )
        .expect("route resolves")
    }

    fn user(text: &str) -> Message {
        Message::Conversation(Entry::User(text.into()))
    }

    fn turn_request(model: &str, effort: ResolvedEffort, input: Vec<Message>) -> Request {
        Request {
            web_search: false,
            model: model.to_string(),
            connection: "anthropic-1".to_string(),
            effort,
            input,
            tools: vec![lookup_tool()],
        }
    }

    fn sse(events: &[(&str, Value)]) -> String {
        events
            .iter()
            .map(|(name, data)| format!("event: {name}\ndata: {data}\n\n"))
            .collect()
    }

    fn message_start() -> (&'static str, Value) {
        (
            "message_start",
            json!({"type":"message_start","message":{"id":"msg_fx","type":"message","role":"assistant","model":"claude-sonnet-4-6","content":[],"stop_reason":null,"usage":{"input_tokens":12,"output_tokens":1}}}),
        )
    }

    /// Thinking (signature split across two deltas), a redacted block,
    /// text, and a tool call, in the order Anthropic streams them.
    #[rustfmt::skip]
    fn tool_turn_sse() -> String {
        sse(&[
            message_start(),
            ("content_block_start", json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}})),
            ("content_block_delta", json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Weighing the lookup."}})),
            ("content_block_delta", json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig-A"}})),
            ("content_block_delta", json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig-B"}})),
            ("content_block_stop", json!({"type":"content_block_stop","index":0})),
            ("content_block_start", json!({"type":"content_block_start","index":1,"content_block":{"type":"redacted_thinking","data":"enc-redacted-1"}})),
            ("content_block_stop", json!({"type":"content_block_stop","index":1})),
            ("content_block_start", json!({"type":"content_block_start","index":2,"content_block":{"type":"text","text":""}})),
            ("content_block_delta", json!({"type":"content_block_delta","index":2,"delta":{"type":"text_delta","text":"Let me look."}})),
            ("content_block_stop", json!({"type":"content_block_stop","index":2})),
            ("content_block_start", json!({"type":"content_block_start","index":3,"content_block":{"type":"tool_use","id":"toolu_fx_1","name":"lookup","input":{}}})),
            ("content_block_delta", json!({"type":"content_block_delta","index":3,"delta":{"type":"input_json_delta","partial_json":"{\"city\":"}})),
            ("content_block_delta", json!({"type":"content_block_delta","index":3,"delta":{"type":"input_json_delta","partial_json":"\"Paris\"}"}})),
            ("content_block_stop", json!({"type":"content_block_stop","index":3})),
            ("message_delta", json!({"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":42}})),
            ("message_stop", json!({"type":"message_stop"})),
        ])
    }

    #[rustfmt::skip]
    fn answer_sse(text: &str) -> String {
        sse(&[
            message_start(),
            ("content_block_start", json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}})),
            ("content_block_delta", json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}})),
            ("content_block_stop", json!({"type":"content_block_stop","index":0})),
            ("message_delta", json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":5}})),
            ("message_stop", json!({"type":"message_stop"})),
        ])
    }

    /// Anthropic's `input_tokens` leaves out what was read from or written
    /// to the cache. The adapter counts the whole prompt, whether or not
    /// `message_delta` repeats the input counts.
    #[tokio::test]
    async fn input_tokens_include_cached() {
        let cache = json!({
            "input_tokens": 200,
            "cache_creation_input_tokens": 1_000,
            "cache_read_input_tokens": 10_800,
        });
        let delta_usages = [
            json!({"output_tokens": 300}),
            json!({
                "input_tokens": 200,
                "cache_creation_input_tokens": 1_000,
                "cache_read_input_tokens": 10_800,
                "output_tokens": 300,
            }),
        ];
        for delta_usage in delta_usages {
            let mut start = cache.clone();
            start["output_tokens"] = json!(1);
            #[rustfmt::skip]
            let stream = sse(&[
                ("message_start", json!({"type":"message_start","message":{"id":"msg_fx","type":"message","role":"assistant","model":"claude-sonnet-4-6","content":[],"stop_reason":null,"usage":start}})),
                ("content_block_start", json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}})),
                ("content_block_delta", json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}})),
                ("content_block_stop", json!({"type":"content_block_stop","index":0})),
                ("message_delta", json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":delta_usage.clone()})),
                ("message_stop", json!({"type":"message_stop"})),
            ]);
            let server = fixture_server(vec![stream]);
            let adapter = live(SONNET, &server.base_url);
            let request = turn_request(SONNET, ResolvedEffort::default(), vec![user("Hi")]);
            let reply = run_attempt(&adapter, request).await.expect("completes");
            let usage = reply.usage.expect("usage");
            assert_eq!(usage.input_tokens, Some(12_000), "{delta_usage}");
            assert_eq!(usage.cached_tokens, Some(10_800), "{delta_usage}");
            assert_eq!(usage.context_tokens(), Some(12_300), "{delta_usage}");
        }
    }

    #[tokio::test]
    async fn a_stream_of_many_events_waits_for_cancellation_once() {
        let server = fixture_server(vec![answer_sse("hi")]);
        let adapter = live(SONNET, &server.base_url);
        let request = turn_request(SONNET, ResolvedEffort::default(), vec![user("Hi")]);
        let cancel = CancelToken::new();

        let emit: Arc<dyn Fn(Preview) + Send + Sync> = Arc::new(|_| {});
        adapter
            .attempt(Arc::new(request), cancel.clone(), emit)
            .await
            .expect("completes");

        // One for the credential and one for the request and all its events.
        assert_eq!(cancel.waits(), 2);
    }

    fn read_request_body(stream: &mut TcpStream) -> String {
        read_request(stream).1
    }

    /// Read one HTTP request: its headers in lowercase, then its
    /// `Content-Length` body.
    fn read_request(stream: &mut TcpStream) -> (String, String) {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let read = stream.read(&mut chunk).expect("read request");
            assert!(read > 0, "client closed before sending headers");
            buf.extend_from_slice(&chunk[..read]);
            if let Some(position) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
        };
        let headers = String::from_utf8_lossy(&buf[..header_end]).to_ascii_lowercase();
        let length = headers
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .map(|value| value.trim().parse::<usize>().expect("content length"))
            .unwrap_or(0);
        while buf.len() < header_end + length {
            let read = stream.read(&mut chunk).expect("read request body");
            assert!(read > 0, "client closed before sending the body");
            buf.extend_from_slice(&chunk[..read]);
        }
        let body = String::from_utf8(buf[header_end..header_end + length].to_vec());
        (headers, body.expect("utf-8 body"))
    }

    struct FixtureServer {
        base_url: String,
        bodies: Arc<Mutex<Vec<Value>>>,
        /// Each request's `anthropic-beta` header.
        betas: Arc<Mutex<Vec<Option<String>>>>,
    }

    /// Serves one scripted SSE response per incoming request, in order,
    /// recording each parsed request body before the response is sent.
    fn fixture_server(responses: Vec<String>) -> FixtureServer {
        fixture_server_with("connection: close", responses)
    }

    fn fixture_server_with(header: &'static str, responses: Vec<String>) -> FixtureServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let address = listener.local_addr().expect("local address");
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&bodies);
        let betas = Arc::new(Mutex::new(Vec::new()));
        let recorded_betas = Arc::clone(&betas);
        std::thread::spawn(move || {
            for response in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let (head, body) = read_request(&mut stream);
                recorded_betas.lock().unwrap().push(
                    head.lines()
                        .find_map(|line| line.strip_prefix("anthropic-beta:"))
                        .map(|value| value.trim().to_string()),
                );
                recorded
                    .lock()
                    .unwrap()
                    .push(serde_json::from_str(&body).expect("json request body"));
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n{header}\r\n\r\n"
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(response.as_bytes());
            }
        });
        FixtureServer {
            base_url: format!("http://{address}/v1/"),
            bodies,
            betas,
        }
    }

    fn live(model: &str, base_url: &str) -> AnthropicGenaiModel {
        let mut adapter =
            AnthropicGenaiModel::new(route(model), Arc::new(credentials())).expect("model builds");
        adapter.endpoint = Some(base_url.to_string());
        adapter
    }

    async fn run_attempt(
        adapter: &AnthropicGenaiModel,
        request: Request,
    ) -> Result<Reply, ModelError> {
        let (_, emit) = collect();
        adapter
            .attempt(Arc::new(request), CancelToken::new(), emit)
            .await
    }

    #[tokio::test]
    async fn a_web_search_asks_for_the_tool_and_returns_the_cited_pages() {
        let event = |data: Value| {
            let name = data["type"].as_str().unwrap();
            format!("event: {name}\ndata: {data}\n\n")
        };
        let start = |index: u32, block: Value| {
            event(json!({ "type": "content_block_start", "index": index, "content_block": block }))
        };
        let delta = |index: u32, delta: Value| {
            event(json!({ "type": "content_block_delta", "index": index, "delta": delta }))
        };
        let stop = |index: u32| event(json!({ "type": "content_block_stop", "index": index }));
        let search = json!({
            "type": "server_tool_use", "id": "srv_1", "name": "web_search", "input": {},
        });
        let found = json!({
            "type": "web_search_tool_result", "tool_use_id": "srv_1", "content": [],
        });
        let citation = json!({
            "type": "web_search_result_location", "url": "https://a", "title": "A page",
            "cited_text": "yes", "encrypted_index": "e",
        });
        let response = [
            event(json!({ "type": "message_start", "message": {
                "id": "msg_1", "type": "message", "role": "assistant", "model": SONNET,
                "content": [], "stop_reason": null,
                "usage": { "input_tokens": 1, "output_tokens": 1 },
            } })),
            start(0, search),
            delta(
                0,
                json!({ "type": "input_json_delta", "partial_json": "{\"query\":\"x\"}" }),
            ),
            stop(0),
            start(1, found),
            stop(1),
            start(2, json!({ "type": "text", "text": "" })),
            delta(2, json!({ "type": "text_delta", "text": "Yes." })),
            delta(
                2,
                json!({ "type": "citations_delta", "citation": citation }),
            ),
            stop(2),
            event(
                json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" },
                "usage": { "output_tokens": 5 } }),
            ),
            event(json!({ "type": "message_stop" })),
        ]
        .concat();
        let server = fixture_server(vec![response]);
        let mut request = turn_request(SONNET, ResolvedEffort::default(), vec![user("Hi")]);
        request.web_search = true;
        let reply = run_attempt(&live(SONNET, &server.base_url), request)
            .await
            .expect("a reply");
        assert_eq!(reply.text, "Yes.");
        assert_eq!(reply.sources.len(), 1);
        assert_eq!(reply.sources[0].url, "https://a");
        let bodies = server.bodies.lock().unwrap();
        let tools = bodies[0]["tools"].as_array().expect("tools");
        let tool = tools.last().unwrap();
        assert_eq!(tool["name"], "web_search");
        assert!(
            tool["type"].as_str().unwrap().starts_with("web_search_"),
            "{tool}"
        );
        assert_eq!(tool["max_uses"], MAX_WEB_SEARCHES);
    }

    /// A fixture that answers one request with an HTTP error status.
    fn error_server(status: &'static str, headers: &'static str, body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let address = listener.local_addr().expect("local address");
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let _ = read_request_body(&mut stream);
            let response = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n{headers}\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        });
        format!("http://{address}/v1/")
    }

    /// genai reports a failed status as a stream error, so the status, code
    /// and delay have to be read from inside it.
    #[tokio::test]
    async fn http_errors_keep_their_status_and_delay_over_the_wire() {
        let cases = [
            (
                "401 Unauthorized",
                "",
                r#"{"type":"error","error":{"type":"authentication_error"}}"#,
                Stop::AuthDenied,
                None,
            ),
            (
                "400 Bad Request",
                "",
                r#"{"type":"error","error":{"type":"invalid_request_error"}}"#,
                Stop::Failed,
                None,
            ),
            (
                "429 Too Many Requests",
                "retry-after: 7\r\n",
                r#"{"type":"error","error":{"type":"rate_limit_error"}}"#,
                Stop::Transient,
                Some(Duration::from_secs(7)),
            ),
            (
                "529 Overloaded",
                "retry-after-ms: 1500\r\n",
                r#"{"type":"error","error":{"type":"overloaded_error"}}"#,
                Stop::Transient,
                Some(Duration::from_millis(1500)),
            ),
        ];
        for (status, headers, body, stop, delay) in cases {
            let adapter = live(SONNET, &error_server(status, headers, body));
            let request = turn_request(SONNET, ResolvedEffort::default(), vec![user("Hi")]);
            let error = run_attempt(&adapter, request)
                .await
                .expect_err("an error status is not an answer");
            assert_eq!(error.stop, stop, "{status}: {error:?}");
            assert_eq!(
                error.http_status,
                status.split(' ').next().unwrap().parse().ok(),
                "{error:?}"
            );
            assert_eq!(error.retry_after, delay, "{status}");
        }
    }

    /// A silent server is its own failure, before the headers and between
    /// chunks alike.
    #[tokio::test]
    async fn a_silent_server_is_reported_over_the_wire() {
        let started = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                       transfer-encoding: chunked\r\n\r\n\
                       16\r\nevent: ping\ndata: {}\n\n\r\n";
        for reply in ["", started] {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
            let address = listener.local_addr().expect("local address");
            std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("one request");
                let _ = read_request_body(&mut stream);
                stream.write_all(reply.as_bytes()).expect("write");
                // Held open until the client gives up and closes it.
                while stream.read(&mut [0; 64]).is_ok_and(|read| read > 0) {}
            });
            let http = crate::providers::transport::http_client(Duration::from_millis(100))
                .expect("client");
            let mut adapter =
                AnthropicGenaiModel::with_http_client(route(SONNET), Arc::new(credentials()), http)
                    .expect("model builds");
            adapter.endpoint = Some(format!("http://{address}/v1/"));
            let request = turn_request(SONNET, ResolvedEffort::default(), vec![user("Hi")]);
            let error = run_attempt(&adapter, request)
                .await
                .expect_err("nothing more arrives");
            assert_eq!(error.stop, Stop::Transient, "{error:?}");
            assert_eq!(error.code.as_deref(), Some(READ_TIMEOUT_CODE), "{error:?}");
        }
    }

    /// A dropped connection must be retryable, however the drop shows up:
    /// a clean close, a body shorter than announced, or a broken chunk.
    #[tokio::test]
    async fn connection_lost_mid_stream_is_transient_and_yields_no_reply() {
        let whole = answer_sse("partial");
        let cut = whole.find("event: content_block_stop").expect("stop event");
        for header in [
            "connection: close",
            "content-length: 1000000",
            "transfer-encoding: chunked",
        ] {
            let partial = whole[..cut].to_string();
            let response = if header.starts_with("transfer") {
                format!("{:x}\r\n{partial}\r\n", partial.len())
            } else {
                partial
            };
            let server = fixture_server_with(header, vec![response]);
            let adapter = live(SONNET, &server.base_url);
            let (seen, emit) = collect();
            let request = turn_request(SONNET, ResolvedEffort::default(), vec![user("Hi")]);
            let error = adapter
                .attempt(Arc::new(request), CancelToken::new(), emit)
                .await
                .expect_err("a cut stream is not an answer");
            assert_eq!(error.stop, Stop::Transient, "{header}: {error:?}");
            assert_eq!(
                *seen.lock().unwrap(),
                [Preview::Text("partial".to_string())],
                "{header}"
            );
        }
    }

    /// The mark after the instructions holds for the tools too. The one on the
    /// last message moves with the conversation.
    #[tokio::test]
    async fn only_a_request_with_tools_is_marked_for_the_cache() {
        let server = fixture_server(vec![answer_sse("ok"); 4]);
        let mark = json!({"type": "ephemeral"});
        let call = Call {
            id: "toolu_1".into(),
            name: "lookup".into(),
            args: "{}".into(),
        };
        let asked = Message::Conversation(Entry::Assistant(Reply {
            text: String::new(),
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,
            calls: vec![call],
            usage: None,
            metadata: None,
        }));
        let result = |content: &str| {
            Message::Conversation(Entry::Tool(Outcome::new(
                "toolu_1".to_string(),
                Status::Succeeded,
                content.to_string(),
            )))
        };
        let told = Message::Instruction("Be terse.".into());
        let mut once = turn_request(
            SONNET,
            ResolvedEffort::default(),
            vec![told.clone(), user("Hi")],
        );
        once.tools.clear();
        let steps = [
            vec![told.clone(), user("Hi")],
            vec![told.clone(), user("Hi"), asked.clone(), result("sunny")],
            vec![user("Hi"), asked, result("")],
        ]
        .map(|input| turn_request(SONNET, ResolvedEffort::default(), input));
        let adapter = live(SONNET, &server.base_url);
        for request in steps.into_iter().chain([once]) {
            run_attempt(&adapter, request).await.expect("completes");
        }

        let bodies = server.bodies.lock().unwrap().clone();
        let system = json!([{"type": "text", "text": "Be terse.", "cache_control": mark}]);
        let hello = json!([{"type": "text", "text": "Hi", "cache_control": mark}]);
        assert_eq!(bodies[0]["system"], system);
        assert_eq!(bodies[0]["messages"][0]["content"], hello);
        assert_eq!(bodies[1]["system"], system);
        for body in &bodies[..3] {
            let marks = body.to_string().matches("cache_control").count();
            let wanted = 1 + usize::from(body.get("system").is_some());
            assert_eq!(marks, wanted, "{body}");
        }
        for body in &bodies[1..3] {
            assert_eq!(body["messages"][2]["content"][0]["cache_control"], mark);
        }
        assert_eq!(bodies[3]["system"], "Be terse.");
        assert!(!bodies[3].to_string().contains("cache_control"));
    }

    #[tokio::test]
    async fn effort_mappings_reach_the_wire() {
        let server = fixture_server(vec![answer_sse("ok"); 4]);
        let input = vec![user("Hi")];
        let cases = [
            (SONNET, ResolvedEffort::default()),
            (SONNET, effort_for(SONNET, EffortLevel::Off)),
            (SONNET, effort_for(SONNET, EffortLevel::Low)),
            (OPUS_4_5, effort_for(OPUS_4_5, EffortLevel::Low)),
        ];
        let mut replies = Vec::new();
        for (model, effort) in cases {
            let adapter = live(model, &server.base_url);
            let reply = run_attempt(&adapter, turn_request(model, effort, input.clone()))
                .await
                .expect("attempt completes");
            replies.push(reply);
        }

        let bodies = server.bodies.lock().unwrap().clone();
        assert_eq!(bodies.len(), 4);
        // Omitted: today's request, with no thinking and no effort config.
        assert!(bodies[0].get("thinking").is_none());
        assert!(bodies[0].get("output_config").is_none());
        // Off on an adaptive model: thinking absent.
        assert!(bodies[1].get("thinking").is_none());
        assert!(bodies[1].get("output_config").is_none());
        // Level(low) on sonnet 4.6: adaptive thinking plus output_config.effort.
        assert_eq!(
            bodies[2]["thinking"],
            json!({"type":"adaptive","display":"summarized"})
        );
        assert_eq!(bodies[2]["output_config"], json!({"effort":"low"}));
        // Budget on opus 4.5: legacy budget, with output ceiling above it.
        assert_eq!(
            bodies[3]["thinking"],
            json!({"type":"enabled","budget_tokens":2048})
        );
        assert_eq!(bodies[3]["max_tokens"], json!(3072));
        assert!(bodies[3].get("output_config").is_none());

        // Effective effort is recorded on each completed reply; plain
        // answers keep no replay material.
        assert_eq!(
            replies[0].effort.as_deref(),
            Some(&ResolvedEffort::default())
        );
        assert_eq!(
            replies[3].effort.as_deref(),
            Some(&effort_for(OPUS_4_5, EffortLevel::Low))
        );
        assert!(replies.iter().all(|reply| reply.replay.is_none()));
    }

    /// One reasoning + tool call turn on `model`, then the continuation
    /// with the retained reply. The captured next request must carry the
    /// signed and redacted blocks, in order, before text and tool_use.
    async fn assert_tool_round_trip(model: &str, effort: ResolvedEffort) {
        let server = fixture_server(vec![tool_turn_sse(), answer_sse("Sunny.")]);
        let adapter = live(model, &server.base_url);

        let first = run_attempt(
            &adapter,
            turn_request(model, effort.clone(), vec![user("Weather in Paris?")]),
        )
        .await
        .expect("tool turn completes");
        assert_eq!(first.effort.as_deref(), Some(&effort));
        assert_eq!(first.calls.len(), 1);
        assert_eq!(first.text, "Let me look.");
        assert_eq!(first.thinking, "Weighing the lookup.");
        let replay = first.replay.clone().expect("thinking material retained");
        assert_eq!(replay.version, 1);
        assert_eq!(
            replay.payload,
            vec![
                json!({"type":"thinking","thinking":"Weighing the lookup.","signature":"sig-Asig-B"}),
                json!({"type":"redacted_thinking","data":"enc-redacted-1"}),
            ]
        );
        assert!(
            replay
                .validate_for(ANTHROPIC_PROVIDER, "anthropic-1", model)
                .is_ok()
        );

        let outcome = Outcome::new(
            first.calls[0].id.clone(),
            Status::Succeeded,
            "sunny".to_string(),
        );
        let mut outcome = outcome;
        outcome.images = vec![crate::contracts::Image {
            sha256: "0".repeat(64),
            media_type: "image/png".to_string(),
            width: 1,
            height: 1,
            bytes: 3,
            data: Some(Arc::from(&b"png"[..])),
        }];
        let input = vec![
            user("Weather in Paris?"),
            Message::Conversation(Entry::Assistant(first.clone())),
            Message::Conversation(Entry::Tool(outcome)),
        ];
        let second = run_attempt(&adapter, turn_request(model, effort, input))
            .await
            .expect("continuation completes");
        assert_eq!(second.text, "Sunny.");
        assert!(second.replay.is_none());

        let bodies = server.bodies.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2);
        let messages = bodies[1]["messages"].as_array().expect("messages");
        assert_eq!(
            messages.len(),
            3,
            "user, assistant, tool result: {messages:?}"
        );
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(
            messages[1]["content"],
            json!([
                {"type":"thinking","thinking":"Weighing the lookup.","signature":"sig-Asig-B"},
                {"type":"redacted_thinking","data":"enc-redacted-1"},
                {"type":"text","text":"Let me look."},
                {"type":"tool_use","id":"toolu_fx_1","name":"lookup","input":{"city":"Paris"}},
            ]),
            "thinking blocks must precede text and tool_use unchanged on {model}"
        );
        assert_eq!(messages[2]["role"], "user");
        let mut result = messages[2]["content"][0].clone();
        result.as_object_mut().unwrap().remove("cache_control");
        assert_eq!(
            result,
            json!({
                "type": "tool_result",
                "tool_use_id": "toolu_fx_1",
                "content": [
                    {"type": "text", "text": "sunny"},
                    {
                        "type": "image",
                        "source": {"type": "base64", "media_type": "image/png", "data": "cG5n"},
                    },
                ],
            })
        );
    }

    /// Saved thinking is bound to the system prompt and tools it was made
    /// under. Both change here, so the request must ask for what no longer
    /// fits to be dropped, and still send the history as it was.
    #[tokio::test]
    async fn saved_thinking_is_resent_with_drop_block_after_the_prompt_and_tools_change() {
        let server = fixture_server(vec![tool_turn_sse(), answer_sse("Sunny.")]);
        let adapter = live("claude-opus-5-6", &server.base_url);
        let request = |system: &str, tools: Vec<Definition>, input: Vec<Message>| {
            let mut all = vec![Message::Instruction(system.into())];
            all.extend(input);
            let mut request = turn_request("claude-opus-5-6", ResolvedEffort::default(), all);
            request.tools = tools;
            request
        };
        let asked = user("Weather in Paris?");
        let first = run_attempt(
            &adapter,
            request("Be terse.", vec![lookup_tool()], vec![asked.clone()]),
        )
        .await
        .expect("tool turn completes");
        let saved = first.replay.clone().expect("thinking material retained");

        let outcome = Outcome::new(
            first.calls[0].id.clone(),
            Status::Succeeded,
            "sunny".to_string(),
        );
        let mut renamed = lookup_tool();
        renamed.description.push_str(" Changed since.");
        let input = vec![
            asked,
            Message::Conversation(Entry::Assistant(first)),
            Message::Conversation(Entry::Tool(outcome)),
        ];
        run_attempt(&adapter, request("Be thorough.", vec![renamed], input))
            .await
            .expect("continuation completes");

        let bodies = server.bodies.lock().unwrap().clone();
        assert_ne!(bodies[0]["system"], bodies[1]["system"]);
        assert_ne!(bodies[0]["tools"], bodies[1]["tools"]);
        let content = &bodies[1]["messages"][1]["content"];
        assert_eq!(content[0], saved.payload[0]);
        assert_eq!(content[1], saved.payload[1]);
        let thinking = json!({
            "type": "adaptive",
            "block_binding": {"prefix_mismatch_behavior": "drop_block"},
        });
        for body in &bodies {
            assert_eq!(body["thinking"], thinking);
            assert!(body.get("anthropic_beta").is_none());
        }
        assert_eq!(
            *server.betas.lock().unwrap(),
            vec![Some(THINKING_BINDING_BETA.to_string()); 2]
        );
    }

    #[test]
    fn only_a_model_with_preserved_thinking_that_is_on_takes_block_binding() {
        let sent = |model: &str, effort: ResolvedEffort| {
            let request = turn_request(model, effort, vec![user("Hi")]);
            let (_, options) = to_genai_chat_request(&route(model), &request).unwrap();
            (options.extra_body, options.extra_headers.is_some())
        };
        for model in PRESERVED_THINKING_MODELS {
            let (body, header) = sent(model, ResolvedEffort::default());
            let behavior =
                &body.expect(model)["thinking"]["block_binding"]["prefix_mismatch_behavior"];
            assert_eq!(behavior, "drop_block", "{model}");
            assert!(header, "{model}");
        }
        for model in [SONNET, OPUS_4_5, "claude-opus-5", "claude-sonnet-5"] {
            let (body, header) = sent(model, ResolvedEffort::default());
            assert_eq!((body, header), (None, false), "{model}");
        }
        let off = ResolvedEffort {
            native: NativeEffort::Boolean(false),
            ..ResolvedEffort::default()
        };
        assert_eq!(sent("claude-opus-5-6", off), (None, false));
    }

    #[tokio::test]
    async fn signed_thinking_survives_tool_round_trip_on_adaptive_route() {
        assert_tool_round_trip(SONNET, effort_for(SONNET, EffortLevel::Medium)).await;
    }

    #[tokio::test]
    async fn signed_thinking_survives_tool_round_trip_on_legacy_budget_route() {
        assert_tool_round_trip(OPUS_4_5, effort_for(OPUS_4_5, EffortLevel::Medium)).await;
    }

    #[test]
    fn retained_reply_round_trips_through_serialization() {
        let reply = Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: Some(Box::new(effort_for(SONNET, EffortLevel::High))),
            replay: Some(Box::new(ProviderReplay {
                version: 1,
                provider: ANTHROPIC_PROVIDER.to_string(),
                connection: "anthropic-1".to_string(),
                model: SONNET.to_string(),
                payload: vec![
                    json!({"type":"thinking","thinking":"a","signature":"sig-A"}),
                    json!({"type":"redacted_thinking","data":"enc"}),
                ],
            })),
            text: "Let me look.".to_string(),
            calls: Vec::new(),
            usage: None,
            metadata: None,
        };
        let encoded = serde_json::to_string(&reply).expect("encodes");
        let decoded: Reply = serde_json::from_str(&encoded).expect("decodes");
        assert_eq!(decoded, reply);
    }

    #[test]
    fn replay_is_sent_only_to_its_matching_origin() {
        let reply = Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: Some(Box::new(ProviderReplay {
                version: 1,
                provider: ANTHROPIC_PROVIDER.to_string(),
                connection: "anthropic-1".to_string(),
                model: SONNET.to_string(),
                payload: vec![json!({"type":"redacted_thinking","data":"enc"})],
            })),
            text: String::new(),
            calls: Vec::new(),
            usage: None,
            metadata: None,
        };
        assert_eq!(
            replay_parts(&route(SONNET), &reply).expect("matches").len(),
            1
        );
        assert!(
            replay_parts(&route(OPUS_4_5), &reply)
                .expect("other model")
                .is_empty()
        );

        let mut other_connection = reply.clone();
        other_connection.replay.as_mut().unwrap().connection = "other-conn".to_string();
        assert!(
            replay_parts(&route(SONNET), &other_connection)
                .expect("other account")
                .is_empty()
        );

        let mut other_version = reply.clone();
        other_version.replay.as_mut().unwrap().version = 2;
        assert!(
            replay_parts(&route(SONNET), &other_version)
                .expect("unknown version")
                .is_empty()
        );
    }

    #[test]
    fn malformed_retained_thinking_fails_before_dispatch() {
        let reply = Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: Some(Box::new(ProviderReplay {
                version: 1,
                provider: ANTHROPIC_PROVIDER.to_string(),
                connection: "anthropic-1".to_string(),
                model: SONNET.to_string(),
                payload: vec![json!({"type":"thinking","thinking":"no signature"})],
            })),
            text: String::new(),
            calls: vec![Call {
                id: "toolu_fx_1".to_string(),
                name: "lookup".to_string(),
                args: "{}".to_string(),
            }],
            usage: None,
            metadata: None,
        };
        let request = turn_request(
            SONNET,
            effort_for(SONNET, EffortLevel::Medium),
            vec![user("Hi"), Message::Conversation(Entry::Assistant(reply))],
        );
        let error = to_genai_chat_request(&route(SONNET), &request).expect_err("refused");
        assert_eq!(error.code.as_deref(), Some("malformed_replay"));
    }

    #[test]
    fn unmappable_effort_is_refused_before_dispatch() {
        let budget = |budget: u64, reserve: usize| ResolvedEffort {
            native: NativeEffort::Budget(budget),
            output_reserve: reserve,
            ..ResolvedEffort::default()
        };
        let cases = [
            (
                OPUS_4_5,
                ResolvedEffort {
                    native: NativeEffort::Level(EffortLevel::Low),
                    ..ResolvedEffort::default()
                },
            ),
            (SONNET, budget(2048, 3072)),
            (OPUS_4_5, budget(512, 3072)),
            (OPUS_4_5, budget(4096, 3072)),
            (
                SONNET,
                ResolvedEffort {
                    native: NativeEffort::Boolean(true),
                    ..ResolvedEffort::default()
                },
            ),
        ];
        for (model, effort) in cases {
            let request = turn_request(model, effort.clone(), vec![user("Hi")]);
            let error = to_genai_chat_request(&route(model), &request)
                .expect_err("unmappable effort must not dispatch");
            assert_eq!(
                error.code.as_deref(),
                Some("unsupported_effort"),
                "{effort:?}"
            );
        }
    }

    #[test]
    fn thought_signature_without_reasoning_text_fails_closed() {
        let mut translator = AnthropicStreamTranslator::new(route(SONNET));
        let end = ChatStreamEvent::End(StreamEnd {
            captured_stop_reason: Some(StopReason::Completed("end_turn".to_string())),
            captured_content: Some(MessageContent::from_parts(vec![
                ContentPart::ThoughtSignature("sig-orphan".to_string()),
            ])),
            ..StreamEnd::default()
        });
        let update = translator.push(end, &|_| {});
        let (stop, code) = stopped_parts(&update);
        assert_eq!(stop, Stop::Failed);
        assert_eq!(code.as_deref(), Some("malformed_thinking"));
    }
}
