//! An OpenAI-compatible server on loopback, for tests that run the built
//! program. Mote reaches it as a configured endpoint (ADR 0099), so the
//! program holds no test model. Replies are queued in order and a request with
//! none queued is refused (ADR 0080). An echoing one answers every request.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

/// The arguments that select the fixture's model.
pub const SELECT: [&str; 4] = ["--connection", "fixture", "--model", "m"];

#[derive(Default)]
struct State {
    replies: VecDeque<String>,
    requests: Vec<Value>,
    unexpected: usize,
    echo: bool,
}

pub struct FixtureProvider {
    origin: String,
    state: Arc<Mutex<State>>,
}

impl FixtureProvider {
    /// Serve on a free loopback port until the test process ends.
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let shared = Arc::clone(&state);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let shared = Arc::clone(&shared);
                std::thread::spawn(move || answer(&mut stream, &shared));
            }
        });
        Self { origin, state }
    }

    /// Like [`Self::start`], but answers `echo: ` and the newest message, for
    /// programs that start others in an order the test does not know.
    pub fn echoing() -> Self {
        let provider = Self::start();
        provider.state.lock().unwrap().echo = true;
        provider
    }

    /// Declare this server as the connection `fixture` under `config_home`,
    /// the program's `XDG_CONFIG_HOME`.
    pub fn connect(&self, config_home: &Path) {
        let directory = config_home.join("mote");
        std::fs::create_dir_all(&directory).unwrap();
        let connections = json!({"fixture": {
            "api": "openai-chat",
            "base_url": format!("{}/v1", self.origin),
            "auth": "none",
            "models": [{"id": "m"}],
        }});
        std::fs::write(directory.join("connections.json"), connections.to_string()).unwrap();
    }

    /// Make its model the saved default as well, so that a program started
    /// without [`SELECT`], such as another one's child, uses it.
    pub fn connect_default(&self, config_home: &Path) {
        self.connect(config_home);
        let key = json!({"connection": "fixture", "account": null, "model": "m"});
        std::fs::write(
            config_home.join("mote/settings.json"),
            json!({ "default_model": key }).to_string(),
        )
        .unwrap();
    }

    /// Queue one plain text reply.
    pub fn reply(&self, text: &str) {
        self.state.lock().unwrap().replies.push_back(events(text));
    }

    /// The request bodies received so far.
    pub fn requests(&self) -> Vec<Value> {
        self.state.lock().unwrap().requests.clone()
    }

    /// Every queued reply was asked for, and nothing more was.
    pub fn check_exhausted(&self) {
        let state = self.state.lock().unwrap();
        assert_eq!(state.replies.len(), 0, "replies never asked for");
        assert_eq!(state.unexpected, 0, "requests with no reply queued");
    }
}

/// The body of one plain text reply.
fn events(text: &str) -> String {
    let events = [
        json!({"id": "a", "choices": [{"delta": {"role": "assistant", "content": text}}]}),
        json!({"id": "a", "choices": [{"finish_reason": "stop"}]}),
    ];
    events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect()
}

/// The text of a request's last message.
fn newest(body: &Value) -> &str {
    let content = &body["messages"].as_array().unwrap().last().unwrap()["content"];
    let text = content.as_str().or_else(|| content[0]["text"].as_str());
    text.unwrap_or_default()
}

fn answer(stream: &mut TcpStream, state: &Mutex<State>) {
    let Some(body) = read_body(stream) else {
        return;
    };
    let reply = {
        let mut state = state.lock().unwrap();
        let echo = state
            .echo
            .then(|| events(&format!("echo: {}", newest(&body))));
        state.requests.push(body);
        let reply = state.replies.pop_front().or(echo);
        state.unexpected += usize::from(reply.is_none());
        reply
    };
    let response = match reply {
        Some(events) => format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{events}"
        ),
        None => "HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".into(),
    };
    let _ = stream.write_all(response.as_bytes());
}

/// The JSON body of one request, or `None` if the client went away.
fn read_body(stream: &mut TcpStream) -> Option<Value> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(at) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&bytes[..at]).to_ascii_lowercase();
            let length: usize = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse().ok())?;
            if bytes.len() >= at + 4 + length {
                return serde_json::from_slice(&bytes[at + 4..at + 4 + length]).ok();
            }
        }
        let read = stream.read(&mut chunk).ok().filter(|read| *read > 0)?;
        bytes.extend_from_slice(&chunk[..read]);
    }
}
