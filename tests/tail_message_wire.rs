//! A request can end with a user message after the result of a call, as a
//! context manager makes one. Every provider takes it in that order.

use mote::contracts::{Entry, Limits, Message, Request};
use mote::providers::{
    ConnectionKind, ProviderDecoder, ResolvedModel,
    openai::OpenAiDecoder,
    opencode_go::{
        CONNECTION_ID as OPENCODE_CONNECTION, DEEPSEEK_V4_1_FLASH_MODEL_ID, GoCatalog,
        OpenCodeGoDecoder,
    },
    shared_crate::to_genai_chat_request,
};
use serde_json::{Value, json};

use crate::plugin_session::Session;
use crate::scripted::reply;

const TAIL: &str = "One more thing before you answer.";

fn resolved(provider: &str, connection_id: &str, model_id: &str) -> ResolvedModel {
    ResolvedModel {
        alias: "wire-test".into(),
        effort_support: mote::providers::effort::EffortSupport::Unknown,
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

fn encoded(decoder: &impl ProviderDecoder, model: &ResolvedModel, request: &Request) -> Value {
    let body = decoder.encode(model, request).unwrap().body;
    let again = decoder.encode(model, request).unwrap().body;
    assert_eq!(body, again, "a retry sends the same bytes");
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn a_user_message_after_a_tool_result_stays_last_on_every_wire() {
    let session = Session::open_with("", "", |root, headless| {
        std::fs::write(root.join("work/weather.txt"), "sunny in Paris").unwrap();
        headless
    })
    .await;
    let args = json!({ "path": "weather.txt" });
    let call = session.new_call("read", &args);
    let id = call.id.clone();
    session.model.push(reply("", vec![call]));
    session.model.push(reply("Sunny.", vec![]));
    session.drive("What is the weather?").await.unwrap();

    // The second request is the one that follows the result.
    let mut request = session.model.requests()[1].clone();
    request
        .input
        .push(Message::Conversation(Entry::User(TAIL.into())));
    let [.., Message::Conversation(Entry::Tool(result)), _] = &request.input[..] else {
        panic!("the message follows the result: {:?}", request.input);
    };
    let content = result.content.as_str();
    assert!(content.contains("sunny in Paris"));
    let args_text = args.to_string();

    let openai = encoded(
        &OpenAiDecoder,
        &resolved("openai", "api-key", "test-model"),
        &request,
    );
    let input = openai["input"].as_array().unwrap();
    let last = input.last().unwrap();
    assert_eq!(last["role"], "user");
    assert!(last["content"].as_str().unwrap().contains(TAIL));
    let of = |kind: &str| input.iter().find(|item| item["type"] == kind).unwrap();
    assert_eq!(of("function_call")["call_id"], id.as_str());
    assert_eq!(of("function_call")["arguments"], args_text.as_str());
    assert_eq!(of("function_call_output")["call_id"], id.as_str());
    assert_eq!(of("function_call_output")["output"], content);
    let system = openai["instructions"].as_str().unwrap();
    assert!(!system.contains(TAIL));

    let go = encoded(
        &OpenCodeGoDecoder::new(
            GoCatalog::bundled().spec_or_unlisted(DEEPSEEK_V4_1_FLASH_MODEL_ID),
            "s1",
        ),
        &resolved(
            "opencode-go",
            OPENCODE_CONNECTION,
            DEEPSEEK_V4_1_FLASH_MODEL_ID,
        ),
        &request,
    );
    let messages = go["messages"].as_array().unwrap();
    assert_eq!(messages.last().unwrap()["role"], "user");
    let asked = messages.iter().find(|one| !one["tool_calls"].is_null());
    let asked = &asked.unwrap()["tool_calls"][0];
    assert_eq!(asked["id"], id.as_str());
    assert_eq!(asked["function"]["arguments"], args_text.as_str());
    let output = messages.iter().find(|one| one["role"] == "tool").unwrap();
    assert_eq!(output["tool_call_id"], id.as_str());
    assert_eq!(output["content"], content);

    let anthropic = resolved("anthropic", "anthropic", "test-model");
    let (shared, _) = to_genai_chat_request(&anthropic, &request).unwrap();
    // A request with tools has its system prompt marked for the cache, which
    // genai does only for one that is a message.
    assert_eq!(shared.messages[0].role, genai::chat::ChatRole::System);
    assert_eq!(shared.messages[0].content.texts(), vec![system]);
    let last = shared.messages.last().unwrap();
    assert_eq!(last.role, genai::chat::ChatRole::User);
    let parts = || shared.messages.iter().flat_map(|one| one.content.parts());
    let asked = parts().find_map(|part| match part {
        genai::chat::ContentPart::ToolCall(call) => Some(call),
        _ => None,
    });
    assert_eq!(asked.unwrap().call_id, id);
    assert_eq!(asked.unwrap().fn_arguments, args);
    let response = parts().find_map(|part| match part {
        genai::chat::ContentPart::ToolResponse(response) => Some(response),
        _ => None,
    });
    assert_eq!(response.unwrap().call_id, id);
    assert_eq!(response.unwrap().content, content);
}
