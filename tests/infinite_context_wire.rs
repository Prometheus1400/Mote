//! A suggestion of the infinite-context plugin as each provider gets it.

use mote::contracts::{Call, Entry, Limits, Message, ProviderMetadata, Reply, Request, Usage};
use mote::providers::{
    ConnectionKind, ProviderDecoder, ResolvedModel,
    openai::OpenAiDecoder,
    opencode_go::{CONNECTION_ID as OPENCODE_CONNECTION, OpenCodeGoDecoder},
    shared_crate::to_genai_chat_request,
};
use serde_json::{Value, json};

use crate::plugin_session;
use crate::scripted::reply;
use plugin_session::Session;

fn resolved(provider: &str, connection_id: &str, model_id: &str) -> ResolvedModel {
    ResolvedModel {
        alias: "wire-test".into(),
        effort_support: mote::effort::EffortSupport::Unknown,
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

/// A reply that says how much context its request took.
fn measured(text: &str, calls: Vec<Call>, input: u64) -> Reply {
    Reply {
        thinking: String::new(),
        usage: Some(Usage {
            input_tokens: Some(input),
            ..Default::default()
        }),
        metadata: Some(Box::new(ProviderMetadata {
            provider: "scripted".into(),
            model: "scripted".into(),
            connection: "scripted".into(),
            response_id: None,
        })),
        ..reply(text, calls)
    }
}

fn suggestion(message: &Message) -> bool {
    matches!(message, Message::Conversation(Entry::User(text)) if text.starts_with("Infinite context suggestion"))
}

fn encoded(decoder: impl ProviderDecoder, model: ResolvedModel, request: &Request) -> Value {
    let body = decoder.encode(&model, request).unwrap().body;
    let again = decoder.encode(&model, request).unwrap().body;
    assert_eq!(body, again, "a retry sends the same bytes");
    serde_json::from_slice(&body).unwrap()
}

/// A long conversation, then a turn whose second request follows the result of
/// a call. That request has the suggestion.
#[tokio::test]
async fn a_suggestion_is_the_last_user_message_on_every_wire_and_is_not_saved() {
    let session = Session::open(
        r#"{ "mote.infinite-context", opts = { preserve_recent_messages = 0, preserve_recent_tokens = 0 } }"#,
        |root, headless| {
            std::fs::write(root.join("work/weather.txt"), "sunny in Paris").unwrap();
            headless
        },
    )
    .await;
    let model = &session.model;
    let args = json!({ "path": "weather.txt" }).to_string();
    let call = Call {
        id: "call_tail".into(),
        name: "read".into(),
        args: args.clone(),
    };
    model.push(measured("noted", vec![], 30_000));
    let turn = |text: String| async { session.headless.turn(text).await.unwrap() };
    turn("evidence ".repeat(20_000)).await;
    model.push(measured("", vec![call], 80_000));
    model.push(measured("Sunny.", vec![], 81_000));
    turn("What is the weather?".into()).await;

    let requests = model.requests();
    let request = &requests[2];
    let count = request.input.iter().filter(|one| suggestion(one)).count();
    assert_eq!(count, 1, "{:?}", request.input.last());
    let [.., Message::Conversation(Entry::Tool(result)), last] = &request.input[..] else {
        panic!("the suggestion follows the result: {:?}", request.input);
    };
    assert!(suggestion(last));
    let content = result.content.as_str();
    assert!(content.contains("sunny in Paris"));

    let openai = encoded(
        OpenAiDecoder,
        resolved("openai", "api-key", "test-model"),
        request,
    );
    let input = openai["input"].as_array().unwrap();
    let last = input.last().unwrap();
    assert_eq!(last["role"], "user");
    assert!(
        last["content"]
            .as_str()
            .unwrap()
            .contains("Infinite context suggestion")
    );
    let of = |kind: &str| input.iter().find(|item| item["type"] == kind).unwrap();
    assert_eq!(of("function_call")["call_id"], "call_tail");
    assert_eq!(of("function_call")["arguments"], args);
    assert_eq!(of("function_call_output")["call_id"], "call_tail");
    assert_eq!(of("function_call_output")["output"], content);
    let system = openai["instructions"].as_str().unwrap();
    assert!(
        system.contains("# Infinite context\n") && !system.contains("Infinite context suggestion")
    );
    let before = encoded(
        OpenAiDecoder,
        resolved("openai", "api-key", "test-model"),
        &requests[0],
    );
    assert_eq!(
        before["instructions"], system,
        "the cached prefix is stable"
    );

    let go = encoded(
        OpenCodeGoDecoder::new("s1"),
        resolved("opencode-go", OPENCODE_CONNECTION, "deepseek-v4.1-flash"),
        request,
    );
    let messages = go["messages"].as_array().unwrap();
    assert_eq!(messages.last().unwrap()["role"], "user");
    let call = messages.iter().find(|one| !one["tool_calls"].is_null());
    let call = &call.unwrap()["tool_calls"][0];
    assert_eq!(call["id"], "call_tail");
    assert_eq!(call["function"]["arguments"], args);
    let output = messages.iter().find(|one| one["role"] == "tool").unwrap();
    assert_eq!(output["tool_call_id"], "call_tail");
    assert_eq!(output["content"], content);

    let anthropic = resolved("anthropic", "anthropic", "test-model");
    let (shared, _) = to_genai_chat_request(&anthropic, request).unwrap();
    // A request with tools has its system prompt marked for the cache, which
    // genai does only for one that is a message.
    assert_eq!(shared.messages[0].role, genai::chat::ChatRole::System);
    assert_eq!(shared.messages[0].content.texts(), vec![system]);
    let last = shared.messages.last().unwrap();
    assert_eq!(last.role, genai::chat::ChatRole::User);
    let parts = || shared.messages.iter().flat_map(|one| one.content.parts());
    let call = parts().find_map(|part| match part {
        genai::chat::ContentPart::ToolCall(call) => Some(call),
        _ => None,
    });
    assert_eq!(call.unwrap().call_id, "call_tail");
    assert_eq!(call.unwrap().fn_arguments, json!({ "path": "weather.txt" }));
    let response = parts().find_map(|part| match part {
        genai::chat::ContentPart::ToolResponse(response) => Some(response),
        _ => None,
    });
    assert_eq!(response.unwrap().call_id, "call_tail");
    assert_eq!(response.unwrap().content, content);

    // The store holds the conversation as text.
    session.headless.shutdown().await;
    let store = session.work().join("../store");
    let mut saved = String::new();
    for file in std::fs::read_dir(store).unwrap() {
        let bytes = std::fs::read(file.unwrap().path()).unwrap_or_default();
        saved.push_str(&String::from_utf8_lossy(&bytes));
    }
    assert!(saved.contains("What is the weather?"), "the store is read");
    assert!(!saved.contains("Infinite context suggestion"));
}
