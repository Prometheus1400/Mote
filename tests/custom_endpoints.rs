//! `connections.json` end to end: the real binary against a scripted server on
//! loopback. No model is called (ADR 0080).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;

const KEY: &str = "sk-endpoint-secret";

struct Seen {
    request_line: String,
    headers: Vec<(String, String)>,
    body: Value,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

fn read_request(stream: &mut TcpStream) -> Seen {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let read = stream.read(&mut chunk).expect("read request");
        assert!(read > 0, "client closed before sending headers");
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(at) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8(bytes[..head_end].to_vec()).expect("text headers");
    let mut lines = head.lines();
    let request_line = lines.next().expect("request line").to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_string()))
        .collect();
    let length: usize = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .map(|(_, value)| value.parse().expect("content length"))
        .expect("a sized body");
    while bytes.len() < head_end + length {
        let read = stream.read(&mut chunk).expect("read body");
        assert!(read > 0, "client closed before sending the body");
        bytes.extend_from_slice(&chunk[..read]);
    }
    Seen {
        request_line,
        headers,
        body: serde_json::from_slice(&bytes[head_end..head_end + length]).expect("json body"),
    }
}

/// Serve one scripted reply and hand back the request that asked for it.
fn serve(reply: String) -> (String, mpsc::Receiver<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let seen = read_request(&mut stream);
        let head =
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(reply.as_bytes());
        let _ = sender.send(seen);
    });
    (origin, receiver)
}

fn events(events: &[Value]) -> String {
    events
        .iter()
        .map(|event| match event["type"].as_str() {
            Some(name) => format!("event: {name}\ndata: {event}\n\n"),
            None => format!("data: {event}\n\n"),
        })
        .collect()
}

/// A loose server: no choice index, a new id per chunk, and no `[DONE]`.
fn chat_reply() -> String {
    events(&[
        json!({"id": "a", "choices": [{"delta": {"role": "assistant", "content": "chat "}}]}),
        json!({"id": "b", "choices": [{"delta": {"content": "answer"}}]}),
        json!({"id": "c", "choices": [{"finish_reason": "stop"}]}),
    ])
}

fn responses_reply() -> String {
    events(&[
        json!({"type": "response.output_text.delta", "delta": "responses answer"}),
        json!({
            "type": "response.completed",
            "response": {
                "id": "resp_1", "status": "completed", "model": "m",
                "output": [{
                    "type": "message", "id": "msg_1", "role": "assistant",
                    "content": [{"type": "output_text", "text": "responses answer"}],
                }],
            },
        }),
    ])
}

/// Thinking without a signature, as compatible servers stream it.
fn anthropic_reply() -> String {
    events(&[
        json!({"type": "message_start", "message": {"id": "m1", "type": "message", "role": "assistant", "model": "m", "content": [], "usage": {"input_tokens": 3, "output_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "unsigned"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "messages answer"}}),
        json!({"type": "content_block_stop", "index": 1}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 5}}),
        json!({"type": "message_stop"}),
    ])
}

fn write_connections(root: &Path, connections: &str) {
    let config = root.join("config/mote");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("connections.json"), connections).unwrap();
}

fn mote(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mote"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("HOME", root.join("home"))
        .env("NO_PROXY", "127.0.0.1")
        .env("MOTE_TEST_ENDPOINT_KEY", KEY)
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENCODE_GO_API_KEY")
        .args(["--store", root.join("store").to_str().unwrap()])
        .args(["--dir", root.join("work").to_str().unwrap()])
        .args(args)
        .output()
        .expect("run mote")
}

struct Case {
    api: &'static str,
    base: &'static str,
    auth: Value,
    reply: String,
    path: &'static str,
    /// The header that must carry the key, and its value.
    credential: Option<(&'static str, String)>,
    limit_field: &'static str,
    answer: &'static str,
}

#[test]
fn a_turn_reaches_each_kind_of_endpoint_with_its_own_auth() {
    let cases = [
        Case {
            api: "openai-chat",
            base: "/v1",
            auth: Value::Null,
            reply: chat_reply(),
            path: "/v1/chat/completions",
            credential: Some(("authorization", format!("Bearer {KEY}"))),
            limit_field: "max_tokens",
            answer: "chat answer",
        },
        Case {
            api: "openai-chat",
            base: "/v1",
            auth: json!("none"),
            reply: chat_reply(),
            path: "/v1/chat/completions",
            credential: None,
            limit_field: "max_tokens",
            answer: "chat answer",
        },
        Case {
            api: "openai-responses",
            base: "/openai/v1",
            auth: json!({"header": "api-key"}),
            reply: responses_reply(),
            path: "/openai/v1/responses",
            credential: Some(("api-key", KEY.to_string())),
            limit_field: "max_output_tokens",
            answer: "responses answer",
        },
        Case {
            api: "anthropic-messages",
            base: "/anthropic",
            auth: Value::Null,
            reply: anthropic_reply(),
            path: "/anthropic/v1/messages",
            credential: Some(("x-api-key", KEY.to_string())),
            limit_field: "max_tokens",
            answer: "messages answer",
        },
        Case {
            api: "anthropic-messages",
            base: "",
            auth: json!("none"),
            reply: anthropic_reply(),
            path: "/v1/messages",
            credential: None,
            limit_field: "max_tokens",
            answer: "messages answer",
        },
    ];
    // Each case runs the binary once, so run them side by side.
    std::thread::scope(|scope| {
        for case in cases {
            scope.spawn(move || check(case));
        }
    });
}

fn check(case: Case) {
    let label = format!("{} with auth {}", case.api, case.auth);
    let root = TempDir::new().unwrap();
    let (origin, requests) = serve(case.reply);
    let mut entry = json!({
        "api": case.api,
        "base_url": format!("{origin}{}", case.base),
        "headers": {"X-Team": "tools"},
        "models": [{"id": "org/model:7b", "context_window": 64000, "max_output_tokens": 4096}],
    });
    if !case.auth.is_null() {
        entry["auth"] = case.auth;
    }
    if case.credential.is_some() {
        entry["key_env"] = json!("MOTE_TEST_ENDPOINT_KEY");
    }
    write_connections(root.path(), &json!({"box": entry}).to_string());

    let output = mote(
        root.path(),
        &[
            "--headless",
            "--connection",
            "box",
            "--model",
            "org/model:7b",
            "--prompt",
            "hello",
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains(case.answer),
        "{label}\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(!format!("{stdout}{stderr}").contains(KEY), "{label}");

    let seen = requests.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(
        seen.request_line,
        format!("POST {} HTTP/1.1", case.path),
        "{label}"
    );
    for name in ["authorization", "x-api-key", "api-key"] {
        let expected = case
            .credential
            .as_ref()
            .filter(|(header, _)| *header == name)
            .map(|(_, value)| value.as_str());
        assert_eq!(seen.header(name), expected, "{label}: {name}");
    }
    assert_eq!(seen.header("x-team"), Some("tools"), "{label}");
    assert!(
        seen.header("user-agent")
            .is_some_and(|agent| agent.starts_with("mote/")),
        "{label}"
    );
    assert_eq!(
        seen.header("anthropic-version").is_some(),
        case.api == "anthropic-messages",
        "{label}"
    );
    assert_eq!(seen.body["model"], "org/model:7b", "{label}");
    assert_eq!(seen.body["stream"], true, "{label}");
    assert_eq!(seen.body[case.limit_field], 4096, "{label}");
    assert!(seen.body.to_string().contains("hello"), "{label}");
}

#[test]
fn listed_models_appear_only_when_the_endpoint_can_be_used() {
    let root = TempDir::new().unwrap();
    write_connections(
        root.path(),
        r#"{
            "keyless": {"api": "openai-chat", "base_url": "http://127.0.0.1:9/v1", "auth": "none",
                        "models": [{"id": "qwen"}]},
            "keyed": {"api": "openai-chat", "base_url": "http://127.0.0.1:9/v1",
                      "key_env": "MOTE_TEST_ENDPOINT_KEY", "models": [{"id": "llama"}]},
            "locked": {"api": "openai-chat", "base_url": "http://127.0.0.1:9/v1",
                       "models": [{"id": "hidden"}]}
        }"#,
    );
    let output = mote(root.path(), &["--list-models"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("keyless qwen (available)"), "{stdout}");
    assert!(stdout.contains("keyed llama (available)"), "{stdout}");
    assert!(!stdout.contains("hidden"), "{stdout}");
}

#[test]
fn a_bad_file_or_unknown_name_stops_the_launch_with_the_reason() {
    let root = TempDir::new().unwrap();
    let launch = || {
        let output = mote(
            root.path(),
            &[
                "--headless",
                "--connection",
                "bogus",
                "--model",
                "m",
                "--prompt",
                "hello",
            ],
        );
        assert!(!output.status.success());
        String::from_utf8_lossy(&output.stderr).into_owned()
    };
    let error = launch();
    assert!(error.contains("unknown connection bogus"), "{error}");
    assert!(error.contains("connections.json"), "{error}");

    write_connections(root.path(), r#"{"box": {"api": "openai-chat"}}"#);
    let error = launch();
    assert!(
        error.contains("connection `box`: missing field `base_url`"),
        "{error}"
    );
}
