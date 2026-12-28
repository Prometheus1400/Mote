//! `mote.web-search` in a real session, with a scripted provider.

use mote::contracts::{Entry, Message, ModelError, Reply, Source, Status, Stop};
use serde_json::json;

#[path = "support/plugin_session.rs"]
mod plugin_session;
use plugin_session::Session;

fn found(text: &str, pages: &[(&str, &str)]) -> Reply {
    Reply {
        text: text.into(),
        sources: pages
            .iter()
            .map(|(url, title)| Source {
                url: url.to_string(),
                title: title.to_string(),
            })
            .collect(),
        effort: None,
        replay: None,
        calls: Vec::new(),
        usage: None,
        metadata: None,
    }
}

#[tokio::test]
async fn the_provider_searches_and_the_model_gets_the_sources() {
    let session = Session::open("'mote.web-search'", |_, headless| headless).await;
    let reply = found(
        "It is 1.99.",
        &[
            ("https://a.example/", "Release notes"),
            ("https://b.example/?a=1&utm_medium=x#top", ""),
        ],
    );
    session.model.searches.lock().unwrap().push_back(Ok(reply));
    let query = json!({ "query": "newest stable Rust?", "urls": ["https://c.example/"] });
    let (status, text) = session.call("web_search", query).await;
    assert_eq!(status, Status::Succeeded, "{text}");
    assert_eq!(
        text,
        "It is 1.99.\n\nSources:\n1. Release notes: https://a.example/\n2. https://b.example/?a=1#top"
    );
    // The search has the question, and nothing of the conversation.
    let requests = session.model.requests.lock().unwrap();
    let [
        Message::Instruction(_),
        Message::Conversation(Entry::User(asked)),
    ] = &requests[1][..]
    else {
        panic!("{:?}", requests[1]);
    };
    let asked = format!("{asked:?}");
    assert!(asked.contains("newest stable Rust?") && asked.contains("https://c.example/"));
}

#[tokio::test]
async fn a_connection_without_a_search_says_what_to_do() {
    let session = Session::open("'mote.web-search'", |_, headless| headless).await;
    let refused = ModelError::with_code(Stop::Failed, "web_search_unsupported", "no");
    session
        .model
        .searches
        .lock()
        .unwrap()
        .push_back(Err(refused));
    let (status, text) = session.call("web_search", json!({ "query": "x" })).await;
    assert_eq!(status, Status::Failed);
    assert!(text.contains("cannot search the web"), "{text}");
    assert!(text.contains("`search` for mote.web-search"), "{text}");
}

#[tokio::test]
async fn another_failure_is_passed_on_as_it_is() {
    let session = Session::open("'mote.web-search'", |_, headless| headless).await;
    let text = "upstream said web_search_unsupported";
    for error in [
        ModelError::with_code(Stop::Failed, "server_error", text),
        ModelError::new(Stop::Failed).with_message(text),
    ] {
        session.model.searches.lock().unwrap().push_back(Err(error));
        let (status, shown) = session.call("web_search", json!({ "query": "x" })).await;
        assert_eq!(status, Status::Failed);
        assert!(shown.contains(text), "{shown}");
        assert!(!shown.contains("cannot search the web"), "{shown}");
        assert!(!shown.contains("ModelError"), "no debug output: {shown}");
    }
}

#[tokio::test]
async fn a_user_can_plug_in_another_service() {
    let plugins = "{ 'mote.web-search', opts = { max_sources = 1, search = function(request, mote)
        local query = request.query
        if query == 'plain' then return 'just text' end
        return { text = 'about ' .. query, sources = { { url = 'https://1' }, { url = 'https://2' } } }
    end } }";
    let session = Session::open(plugins, |_, headless| headless).await;
    let (_, text) = session.call("web_search", json!({ "query": "tea" })).await;
    assert_eq!(text, "about tea\n\nSources:\n1. https://1");
    let (_, text) = session
        .call("web_search", json!({ "query": "plain" }))
        .await;
    assert_eq!(text, "just text");
}
