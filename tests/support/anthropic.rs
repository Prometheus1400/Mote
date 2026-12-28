// Strict offline Anthropic fixtures for provider tests (6C/6D).
//
// Everything here is synthetic: resolved models are fake, requests
// are in-memory, and stream events come from the JSON fixtures in
// `tests/data/anthropic/` — the single source for event sequences,
// parsed by the one parser in this module. Nothing contacts a real
// model, reads a real credential, or touches the network, and a
// missing fixture file panics instead of falling back to anything
// live (ADR 0080).
//
// Include this file from a test crate (or from the lib's own test
// module) with:
//
// ```text
// #[path = ".../tests/support/anthropic.rs"]
// mod anthropic;
// ```
//
// rather than registering it in `tests/support/mod.rs`, so suites
// that do not need Anthropic never compile it.
//
// The neutral request below is the same shape the OpenAI adapter
// tests use, so 6D wiring tests can run one request through both
// adapters and compare. Genai tool-call chunks in the fixtures are
// cumulative argument snapshots, exactly as the real Anthropic
// streamer emits them.

use genai::chat::{
    ChatStreamEvent, ContentPart, MessageContent, StopReason, StreamChunk, StreamEnd, ToolCall,
    ToolChunk,
};
use serde_json::Value;

use mote::contracts::{
    Call, Definition, Entry, Limits, Message, Outcome, ProviderMetadata, Reply, Request, Status,
    Usage,
};
use mote::providers::shared_crate::ANTHROPIC_PROVIDER;
use mote::providers::{ConnectionKind, ResolvedModel};

/// The fake Anthropic route used across 6C/6D tests.
pub fn anthropic_resolved() -> ResolvedModel {
    ResolvedModel {
        alias: "claude".to_string(),
        effort_support: mote::effort::EffortSupport::Unknown,
        model_id: "claude-fake".to_string(),
        connection_id: "anthropic-1".to_string(),
        kind: ConnectionKind::ApiKey,
        provider: ANTHROPIC_PROVIDER.to_string(),
        limits: Limits {
            window: 200_000,
            reserve: 4096,
            framing: 64,
        },
    }
}

/// The `lookup` tool definition in the neutral request.
pub fn lookup_tool() -> Definition {
    Definition::new(
        "lookup",
        r#"{"type":"object","properties":{"city":{"type":"string"},"units":{"type":"string"}},"required":["city"]}"#,
    )
    .described("Look up the weather in a city.")
}

/// The neutral tool-exchange request: instruction, user turn,
/// assistant text + `lookup` call, tool outcome, user follow-up.
pub fn neutral_request() -> Request {
    Request {
        web_search: false,
        effort: Default::default(),
        model: "claude-fake".to_string(),
        connection: "anthropic-1".to_string(),
        input: vec![
            Message::Instruction("Be terse.".to_string()),
            Message::Conversation(Entry::User("Weather in Paris?".to_string())),
            Message::Conversation(Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,
                text: "Let me look that up. One moment.".to_string(),
                calls: vec![Call {
                    id: "toolu_01".to_string(),
                    name: "lookup".to_string(),
                    args: r#"{"city":"Paris","units":"metric"}"#.to_string(),
                }],
                usage: None,
                metadata: None,
            })),
            Message::Conversation(Entry::Tool(Outcome::new(
                "toolu_01",
                Status::Succeeded,
                "sunny, 21C".to_string(),
            ))),
            Message::Conversation(Entry::User("Thanks.".to_string())),
        ],
        tools: vec![lookup_tool()],
    }
}

/// The core reply the `tool_exchange` events must produce.
#[allow(dead_code)] // for 6D suites; lib tests load JSON directly
pub fn expected_tool_reply() -> Reply {
    Reply {
        thinking: String::new(),
        sources: Vec::new(),
        effort: None,
        replay: None,
        text: "Let me look that up. One moment.".to_string(),
        calls: vec![Call {
            id: "toolu_01".to_string(),
            name: "lookup".to_string(),
            args: r#"{"city":"Paris","units":"metric"}"#.to_string(),
        }],
        usage: Some(Usage {
            input_tokens: Some(42),
            output_tokens: Some(17),
            total_tokens: Some(59),
            reasoning_tokens: None,
            cached_tokens: Some(10),
        }),
        metadata: Some(Box::new(ProviderMetadata {
            provider: ANTHROPIC_PROVIDER.to_string(),
            model: "claude-fake".to_string(),
            connection: "anthropic-1".to_string(),
            response_id: Some("msg_ant_1".to_string()),
        })),
    }
}

/// Events of `tests/data/anthropic/tool_exchange.json`: a tool-use
/// completion with cumulative tool-call chunks.
#[allow(dead_code)] // for 6D suites; lib tests load JSON directly
pub fn tool_exchange_events() -> Vec<ChatStreamEvent> {
    load_fixture_events("tool_exchange")
}

/// Events of `tests/data/anthropic/text_complete.json`: a plain
/// `end_turn` text completion.
#[allow(dead_code)] // for 6D suites; lib tests load JSON directly
pub fn text_complete_events() -> Vec<ChatStreamEvent> {
    load_fixture_events("text_complete")
}

/// Events of `tests/data/anthropic/truncated_max_tokens.json`: a
/// tidy `End` whose stop reason is the only truncation evidence.
#[allow(dead_code)] // for 6D suites; lib tests load JSON directly
pub fn truncated_events() -> Vec<ChatStreamEvent> {
    load_fixture_events("truncated_max_tokens")
}

/// The tool-exchange stream cut off before its `End` event.
#[allow(dead_code)] // for 6D suites; lib tests load JSON directly
pub fn interrupted_events() -> Vec<ChatStreamEvent> {
    tool_exchange_events()
        .into_iter()
        .filter(|event| !matches!(event, ChatStreamEvent::End(_)))
        .collect()
}

/// Load and parse a JSON event-sequence fixture from
/// `tests/data/anthropic/{name}.json` (e.g. `tool_exchange`).
/// Panics when the fixture is missing or malformed: a missing
/// fixture must fail the test, never fall back to a live provider.
pub fn load_fixture_events(name: &str) -> Vec<ChatStreamEvent> {
    let path = format!(
        "{}/tests/data/anthropic/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("anthropic fixture {path} must exist ({error})"));
    let root: Value = serde_json::from_str(&text).expect("anthropic fixture parses as JSON");
    root["events"]
        .as_array()
        .expect("anthropic fixture events array")
        .iter()
        .map(event_from_value)
        .collect()
}

fn tool_call_from_value(value: &Value) -> ToolCall {
    ToolCall {
        call_id: value["call_id"]
            .as_str()
            .expect("fixture call_id")
            .to_string(),
        fn_name: value["fn_name"]
            .as_str()
            .expect("fixture fn_name")
            .to_string(),
        fn_arguments: value["arguments"].clone(),
        thought_signatures: None,
    }
}

fn genai_usage(value: &Value) -> Option<genai::chat::Usage> {
    if value.is_null() {
        return None;
    }
    let int = |key: &str| value.get(key).and_then(Value::as_i64).map(|n| n as i32);
    Some(genai::chat::Usage {
        prompt_tokens: int("prompt_tokens"),
        prompt_tokens_details: int("cached_tokens").map(|cached| {
            genai::chat::PromptTokensDetails {
                cache_creation_tokens: None,
                cache_creation_details: None,
                cached_tokens: Some(cached),
                audio_tokens: None,
            }
        }),
        completion_tokens: int("completion_tokens"),
        completion_tokens_details: int("reasoning_tokens").map(|reasoning| {
            genai::chat::CompletionTokensDetails {
                accepted_prediction_tokens: None,
                rejected_prediction_tokens: None,
                reasoning_tokens: Some(reasoning),
                audio_tokens: None,
            }
        }),
        total_tokens: int("total_tokens"),
    })
}

fn event_from_value(value: &Value) -> ChatStreamEvent {
    match value["kind"].as_str().expect("fixture event kind") {
        "start" => ChatStreamEvent::Start,
        "heartbeat" => ChatStreamEvent::Heartbeat,
        "chunk" => ChatStreamEvent::Chunk(StreamChunk {
            content: value["content"]
                .as_str()
                .expect("fixture chunk content")
                .to_string(),
        }),
        "tool_chunk" => ChatStreamEvent::ToolCallChunk(ToolChunk {
            tool_call: tool_call_from_value(value),
        }),
        "end" => {
            let mut parts: Vec<ContentPart> = Vec::new();
            if let Some(text) = value.get("text") {
                parts.push(ContentPart::Text(
                    text.as_str().expect("fixture end text").to_string(),
                ));
            }
            if let Some(calls) = value.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    parts.push(ContentPart::ToolCall(tool_call_from_value(call)));
                }
            }
            ChatStreamEvent::End(StreamEnd {
                captured_usage: value.get("usage").and_then(genai_usage),
                captured_stop_reason: value
                    .get("stop_reason")
                    .and_then(Value::as_str)
                    .map(|raw| StopReason::from(raw.to_string())),
                captured_content: Some(MessageContent::from_parts(parts)),
                captured_reasoning_content: None,
                captured_response_id: value
                    .get("response_id")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            })
        }
        other => panic!("unknown anthropic fixture event kind {other}"),
    }
}
