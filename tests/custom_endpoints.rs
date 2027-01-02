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
const SEARCH_KEY: &str = "sk-search-secret";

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
    serve_in_order(vec![reply])
}

/// Serve scripted replies in order, one for each request. A request past the
/// last one is refused.
fn serve_in_order(replies: Vec<String>) -> (String, mpsc::Receiver<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for reply in replies {
            let (mut stream, _) = listener.accept().expect("accept");
            let seen = read_request(&mut stream);
            let head =
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(reply.as_bytes());
            let _ = sender.send(seen);
        }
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
        .env("MOTE_TEST_SEARCH_KEY", SEARCH_KEY)
        .env_remove("MOTE_TEST_UNSET_KEY")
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
fn a_listed_effort_reaches_each_kind_of_endpoint_in_its_own_field() {
    /// What `--effort`, or no flag, adds to the request body.
    type Sent = (Option<&'static str>, Value);
    struct EffortCase {
        api: &'static str,
        reply: fn() -> String,
        sent: Vec<Sent>,
    }
    let adaptive = |effort: &str| {
        json!({
            "thinking": {"type": "adaptive", "display": "summarized"},
            "output_config": {"effort": effort},
        })
    };
    // A new session asks for medium, which maps up to high here.
    let cases = [
        EffortCase {
            api: "openai-chat",
            reply: chat_reply,
            sent: vec![
                (None, json!({"reasoning_effort": "high"})),
                (Some("off"), json!({"reasoning_effort": "none"})),
                (Some("low"), json!({"reasoning_effort": "low"})),
                (Some("default"), json!({})),
            ],
        },
        EffortCase {
            api: "openai-responses",
            reply: responses_reply,
            sent: vec![
                (
                    None,
                    json!({"reasoning": {"effort": "high", "summary": "auto"}}),
                ),
                (Some("off"), json!({"reasoning": {"effort": "none"}})),
                (Some("default"), json!({})),
            ],
        },
        EffortCase {
            api: "anthropic-messages",
            reply: anthropic_reply,
            sent: vec![
                (None, adaptive("high")),
                (Some("low"), adaptive("low")),
                (Some("off"), json!({"thinking": {"type": "disabled"}})),
                (Some("default"), json!({})),
            ],
        },
    ];
    std::thread::scope(|scope| {
        for EffortCase { api, reply, sent } in cases {
            for (effort, fields) in sent {
                scope.spawn(move || {
                    let label = format!("{api} with effort {effort:?}");
                    let root = TempDir::new().unwrap();
                    let (origin, requests) = serve(reply());
                    // A name genai would give a thinking budget, not a level.
                    let model = "claude-opus-4-5";
                    let entry = json!({"api": api, "base_url": origin, "auth": "none",
                        "models": [{"id": model, "efforts": ["off", "low", "high"]}]});
                    write_connections(root.path(), &json!({"box": entry}).to_string());
                    let mut args = vec!["--headless", "--connection", "box", "--model", model];
                    args.extend(["--prompt", "hello"]);
                    if let Some(effort) = effort {
                        args.extend(["--effort", effort]);
                    }
                    let output = mote(root.path(), &args);
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    assert!(output.status.success(), "{label}: {stderr}");
                    let body = requests.recv_timeout(Duration::from_secs(10)).unwrap().body;
                    for field in ["reasoning_effort", "reasoning", "thinking", "output_config"] {
                        assert_eq!(body.get(field), fields.get(field), "{label}: {field}");
                    }
                });
            }
        }
    });
}

#[test]
fn an_effort_the_model_does_not_list_is_refused() {
    let root = TempDir::new().unwrap();
    write_connections(
        root.path(),
        r#"{"box": {"api": "openai-chat", "base_url": "http://127.0.0.1:9/v1", "auth": "none",
                    "models": [{"id": "listed", "efforts": ["low"]}, {"id": "plain"}]}}"#,
    );
    let unknown = "it is not known which effort levels the model has";
    for (model, problem) in [
        ("listed", "the model has no effort level High"),
        ("plain", unknown),
        ("unlisted", unknown),
    ] {
        let mut args = vec!["--headless", "--connection", "box", "--model", model];
        args.extend(["--effort", "high", "--prompt", "hello"]);
        let output = mote(root.path(), &args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{model}");
        assert!(stderr.contains(problem), "{model}: {stderr}");
    }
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

/// A Responses reply that calls `ask` once for each of `args`.
fn responses_calls(args: &[Value]) -> String {
    let calls: Vec<Value> = args
        .iter()
        .enumerate()
        .map(|(index, args)| {
            json!({"type": "function_call", "id": format!("fc_{index}"),
                "call_id": format!("call_{index}"), "name": "ask",
                "arguments": args.to_string()})
        })
        .collect();
    events(&[json!({
        "type": "response.completed",
        "response": {"id": "resp_0", "status": "completed", "model": "m", "output": calls},
    })])
}

/// Asks a model directly, as a plugin such as web search does.
const ASK_TOOL: &str = r#"
mote.tools.register({
    name = "ask",
    description = "Ask a model a side question.",
    schema = { type = "object", properties = { model = { type = "string" } } },
    handler = function(call)
        local ok, reply = pcall(mote.model.request, {
            model = call.args.model,
            input = { { kind = "conversation", entry = { kind = "user", text = "side question" } } },
        })
        if ok then return reply.text end
        local failure = mote.errors.of(reply)
        return "failed with " .. (failure and failure.code or tostring(reply))
    end,
})
return {}
"#;

#[test]
fn a_plugin_request_reaches_the_connection_it_names() {
    let root = TempDir::new().unwrap();
    // The conversation's server gets the turn, the two side questions that
    // stay on its connection, and the end of the turn.
    let (coding, coding_requests) = serve_in_order(vec![
        responses_calls(&[
            json!({"model": "search:search-model"}),
            json!({}),
            json!({"model": "coding:other-model"}),
            json!({"model": "nowhere:search-model"}),
            json!({"model": "locked:search-model"}),
        ]),
        responses_reply(),
        responses_reply(),
        responses_reply(),
    ]);
    let (search, search_requests) = serve_in_order(vec![anthropic_reply()]);
    write_connections(
        root.path(),
        &json!({
            "coding": {"api": "openai-responses", "base_url": format!("{coding}/v1"),
                       "key_env": "MOTE_TEST_ENDPOINT_KEY",
                       "models": [{"id": "coding-model", "efforts": ["low", "high"]},
                                  {"id": "other-model", "efforts": ["max"]}]},
            "search": {"api": "anthropic-messages", "base_url": search,
                       "key_env": "MOTE_TEST_SEARCH_KEY",
                       "models": [{"id": "search-model", "efforts": ["low"]}]},
            "locked": {"api": "anthropic-messages", "base_url": "http://127.0.0.1:9",
                       "key_env": "MOTE_TEST_UNSET_KEY", "models": [{"id": "search-model"}]},
        })
        .to_string(),
    );
    std::fs::write(root.path().join("config/mote/init.lua"), ASK_TOOL).unwrap();

    let output = mote(
        root.path(),
        &[
            "--headless",
            "--connection",
            "coding",
            "--model",
            "coding-model",
            "--prompt",
            "hello",
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("responses answer"),
        "stdout: {stdout}\nstderr: {stderr}"
    );

    let next =
        |requests: &mpsc::Receiver<Seen>| requests.recv_timeout(Duration::from_secs(10)).unwrap();
    let asked = next(&search_requests);
    assert_eq!(asked.request_line, "POST /v1/messages HTTP/1.1");
    assert_eq!(asked.header("x-api-key"), Some(SEARCH_KEY));
    assert_eq!(asked.header("authorization"), None);
    assert_eq!(asked.body["model"], "search-model");
    assert!(asked.body.to_string().contains("side question"));
    assert_eq!(asked.body["output_config"]["effort"], "low");

    let seen: Vec<Seen> = (0..4).map(|_| next(&coding_requests)).collect();
    for request in &seen {
        assert_eq!(request.request_line, "POST /v1/responses HTTP/1.1");
        assert_eq!(
            request.header("authorization"),
            Some(format!("Bearer {KEY}").as_str())
        );
    }
    let mut sides: Vec<&Value> = seen[1..3].iter().map(|seen| &seen.body["model"]).collect();
    sides.sort_by_key(|model| model.to_string());
    assert_eq!(sides, ["coding-model", "other-model"]);
    for side in &seen[1..3] {
        let effort = match side.body["model"].as_str() {
            Some("coding-model") => "high",
            _ => "max",
        };
        assert_eq!(side.body["reasoning"]["effort"], effort);
    }

    // The turn goes on with its own model, and reads what each call gave.
    assert_eq!(seen[3].body["model"], "coding-model");
    let results: Vec<&str> = seen[3].body["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["type"] == "function_call_output")
        .map(|item| item["output"].as_str().unwrap())
        .collect();
    assert_eq!(results.len(), 5, "{results:?}");
    assert!(results[0].contains("messages answer"), "{results:?}");
    assert!(results[1].contains("responses answer"), "{results:?}");
    assert!(results[2].contains("responses answer"), "{results:?}");
    assert!(results[3].contains("unknown_connection"), "{results:?}");
    assert!(results[4].contains("credential_unavailable"), "{results:?}");
}

/// A key command that counts its runs, so each request shows which run gave
/// its key.
#[cfg(unix)]
const COUNTING: &str = "echo run >> runs; echo key-$(($(wc -l < runs)))";

#[cfg(unix)]
#[test]
fn a_key_command_is_run_for_each_request_and_only_then() {
    let root = TempDir::new().unwrap();
    // The turn, the side question of a plugin, and the end of the turn.
    let (origin, requests) = serve_in_order(vec![
        responses_calls(&[json!({})]),
        responses_reply(),
        responses_reply(),
    ]);
    write_connections(
        root.path(),
        &json!({"work": {"api": "openai-responses", "base_url": format!("{origin}/v1"),
            "key_command": ["sh", "-c", COUNTING], "models": [{"id": "coding-model"}]}})
        .to_string(),
    );
    std::fs::write(root.path().join("config/mote/init.lua"), ASK_TOOL).unwrap();
    // It runs in the config directory, so its file lands there.
    let runs = root.path().join("config/mote/runs");

    let listed = mote(root.path(), &["--list-models"]);
    let stdout = String::from_utf8_lossy(&listed.stdout);
    assert!(stdout.contains("work coding-model (available)"), "{stdout}");
    assert!(!runs.exists(), "listing models ran the command");

    let output = mote(
        root.path(),
        &[
            "--headless",
            "--connection",
            "work",
            "--model",
            "coding-model",
            "--prompt",
            "hello",
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("responses answer"),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(!format!("{stdout}{stderr}").contains("key-"), "{stdout}");

    for run in 1..=3 {
        let seen = requests.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(
            seen.header("authorization"),
            Some(format!("Bearer key-{run}").as_str())
        );
    }
}

const BINDING_BETA: &str = "thinking-binding-controls-2026-08-01";

/// Signed thinking, as Anthropic and its gateways stream it, then an answer.
/// The first event carries what the binding beta adds.
fn signed_reply() -> String {
    events(&[
        json!({"type": "message_start", "message": {"id": "m1", "type": "message", "role": "assistant", "model": "m", "content": [], "usage": {"input_tokens": 3, "output_tokens": 1}, "input_transformations": [{"type": "thinking_dropped", "path": "messages.1.content.0", "reason": "prefix_binding_mismatch"}]}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "signed"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "messages answer"}}),
        json!({"type": "content_block_stop", "index": 1}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 5}}),
        json!({"type": "message_stop"}),
    ])
}

fn run_turn(root: &Path, args: &[&str]) {
    let output = mote(root, &[&["--headless"], args].concat());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("messages answer"),
        "stdout: {stdout}\nstderr: {stderr}"
    );
}

#[test]
fn a_session_resumed_after_its_prompt_and_tools_change_keeps_its_thinking() {
    let root = TempDir::new().unwrap();
    let (origin, requests) = serve_in_order(vec![signed_reply(), signed_reply()]);
    write_connections(
        root.path(),
        &json!({"box": {"api": "anthropic-messages", "base_url": origin, "auth": "none",
            "betas_in_body": true,
            "models": [{"id": "claude-opus-5-6", "preserved_thinking": true}]}})
        .to_string(),
    );
    let next = || requests.recv_timeout(Duration::from_secs(10)).unwrap();
    let box_model = ["--connection", "box", "--model", "claude-opus-5-6"];

    run_turn(
        root.path(),
        &[&box_model[..], &["--prompt", "first"]].concat(),
    );
    let before = next();

    std::fs::create_dir_all(root.path().join("work")).unwrap();
    std::fs::write(root.path().join("work/AGENTS.md"), "A new rule.").unwrap();
    std::fs::write(root.path().join("config/mote/init.lua"), ASK_TOOL).unwrap();
    run_turn(
        root.path(),
        &[&box_model[..], &["--continue", "--prompt", "second"]].concat(),
    );
    let after = next();

    assert_ne!(before.body["system"], after.body["system"]);
    assert_ne!(before.body["tools"], after.body["tools"]);
    assert_eq!(
        after.body["messages"][1]["content"][0],
        json!({"type": "thinking", "thinking": "", "signature": "signed"})
    );
    assert_eq!(
        after.body["thinking"]["block_binding"],
        json!({"prefix_mismatch_behavior": "drop_block"})
    );
    assert_eq!(after.body["anthropic_beta"], json!([BINDING_BETA]));
}

#[test]
fn an_endpoint_is_asked_to_drop_thinking_only_as_the_file_says() {
    let bound = |mut thinking: Value| {
        thinking["block_binding"] = json!({"prefix_mismatch_behavior": "drop_block"});
        thinking
    };
    let adaptive = json!({"type": "adaptive"});
    let summarized = json!({"type": "adaptive", "display": "summarized"});
    // What the entry and the model add, the effort, then what is sent:
    // `thinking`, the header and the body's `anthropic_beta`.
    let cases = [
        (
            json!({}),
            true,
            "default",
            bound(adaptive.clone()),
            Some(BINDING_BETA.to_string()),
            Value::Null,
        ),
        (
            json!({"headers": {"Anthropic-Beta": "other-beta"}}),
            true,
            "default",
            bound(adaptive.clone()),
            Some(format!("other-beta,{BINDING_BETA}")),
            Value::Null,
        ),
        (
            json!({"betas_in_body": true}),
            true,
            "low",
            bound(summarized),
            None,
            json!([BINDING_BETA]),
        ),
        (
            json!({"betas_in_body": true}),
            true,
            "off",
            json!({"type": "disabled"}),
            None,
            Value::Null,
        ),
        // The name alone says nothing about what the server takes.
        (
            json!({"betas_in_body": true}),
            false,
            "default",
            Value::Null,
            None,
            Value::Null,
        ),
    ];
    std::thread::scope(|scope| {
        for (entry, preserved, effort, thinking, header, listed) in cases {
            scope.spawn(move || {
                let label = format!("{entry} preserved={preserved} effort={effort}");
                let root = TempDir::new().unwrap();
                let (origin, requests) = serve(anthropic_reply());
                let mut entry = entry;
                entry["api"] = json!("anthropic-messages");
                entry["base_url"] = json!(origin);
                entry["auth"] = json!("none");
                entry["models"] = json!([{"id": "claude-opus-5-6",
                    "preserved_thinking": preserved, "efforts": ["off", "low"]}]);
                write_connections(root.path(), &json!({"box": entry}).to_string());
                run_turn(
                    root.path(),
                    &[
                        "--connection",
                        "box",
                        "--model",
                        "claude-opus-5-6",
                        "--effort",
                        effort,
                        "--prompt",
                        "hello",
                    ],
                );
                let seen = requests.recv_timeout(Duration::from_secs(10)).unwrap();
                assert_eq!(seen.body["thinking"], thinking, "{label}");
                assert_eq!(seen.header("anthropic-beta"), header.as_deref(), "{label}");
                assert_eq!(seen.body["anthropic_beta"], listed, "{label}");
            });
        }
    });
}

#[cfg(unix)]
#[test]
fn a_failing_key_command_stops_the_request_and_shows_no_output() {
    let root = TempDir::new().unwrap();
    // Nothing is served: a request would be refused and read differently.
    for api in ["openai-chat", "anthropic-messages"] {
        write_connections(
            root.path(),
            &json!({"work": {"api": api, "base_url": "http://127.0.0.1:9",
                "key_command": ["sh", "-c", "echo sk-printed; echo sk-printed >&2; exit 7"]}})
            .to_string(),
        );
        let output = mote(
            root.path(),
            &[
                "--headless",
                "--connection",
                "work",
                "--model",
                "m",
                "--prompt",
                "hello",
            ],
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let said = format!("{stdout}{stderr}");
        assert!(!output.status.success(), "{api}: {said}");
        assert!(
            said.contains("key_command `sh` failed with exit status: 7; run it in a terminal"),
            "{api}: {said}"
        );
        assert!(!said.contains("sk-printed"), "{api}: {said}");
        assert!(!said.contains("/login"), "{api}: {said}");
    }
}
