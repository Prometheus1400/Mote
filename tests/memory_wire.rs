use mote::{
    contracts::{Entry, Limits, Message, Reply, Request},
    providers::{
        ConnectionKind, ProviderDecoder, ResolvedModel,
        openai::OpenAiDecoder,
        opencode_go::{CONNECTION_ID as OPENCODE_CONNECTION, OpenCodeGoDecoder},
        shared_crate::to_genai_chat_request,
    },
};
use serde_json::Value;

fn resolved(provider: &str, connection_id: &str, model_id: &str) -> ResolvedModel {
    ResolvedModel {
        alias: "wire-test".into(),
        model_id: model_id.into(),
        connection_id: connection_id.into(),
        kind: ConnectionKind::ApiKey,
        provider: provider.into(),
        limits: Limits {
            window: 100_000,
            reserve: 1_000,
            framing: 100,
        },
    }
}

fn history() -> Vec<Message> {
    vec![
        Message::Conversation(Entry::User("first user entry".into())),
        Message::Conversation(Entry::Assistant(Reply {
            text: "Historical summary: the user is investigating memory wire format.".into(),
            calls: vec![],
            usage: None,
            metadata: None,
        })),
        Message::Conversation(Entry::User("second user entry".into())),
    ]
}

fn request(input: Vec<Message>) -> Request {
    Request {
        model: "test-model".into(),
        connection: "test".into(),
        input,
        tools: vec![],
    }
}

#[test]
fn historical_summary_between_users_remains_assistant_on_provider_wires() {
    let summary = "Historical summary: the user is investigating memory wire format.";
    let input = history();

    let openai = OpenAiDecoder
        .encode(
            &resolved("openai", "api-key", "test-model"),
            &request(input.clone()),
        )
        .expect("OpenAI encoding");
    let openai: Value = serde_json::from_slice(&openai.body).unwrap();
    assert_eq!(openai["instructions"], Value::Null);
    assert_eq!(openai["input"][0]["role"], "user");
    assert_eq!(openai["input"][1]["role"], "assistant");
    assert_eq!(openai["input"][1]["content"], summary);
    assert_eq!(openai["input"][2]["role"], "user");

    let go = OpenCodeGoDecoder::new("session-test")
        .encode(
            &resolved("opencode-go", OPENCODE_CONNECTION, "deepseek-v4.1-flash"),
            &request(input.clone()),
        )
        .expect("OpenCode Go encoding");
    let go: Value = serde_json::from_slice(&go.body).unwrap();
    assert_eq!(go["messages"][0]["role"], "user");
    assert_eq!(go["messages"][1]["role"], "assistant");
    assert_eq!(go["messages"][1]["content"], summary);
    assert_eq!(go["messages"][2]["role"], "user");

    let mut anthropic = resolved("anthropic", "anthropic", "test-model");
    anthropic.kind = ConnectionKind::ApiKey;
    let (shared, _) =
        to_genai_chat_request(&anthropic, &request(input)).expect("shared conversion");
    assert!(shared.system.is_none());
    assert_eq!(shared.messages.len(), 3);
    assert_eq!(shared.messages[0].role, genai::chat::ChatRole::User);
    assert_eq!(shared.messages[1].role, genai::chat::ChatRole::Assistant);
    assert_eq!(shared.messages[1].content.texts(), vec![summary]);
    assert_eq!(shared.messages[2].role, genai::chat::ChatRole::User);
}
