//! An OpenAI-compatible server on loopback, for tests that run the built
//! program. Mote reaches it as a configured endpoint (ADR 0099), so the
//! program holds no test model. Replies are queued in order and a request with
//! none queued is refused (ADR 0080). An echoing one answers every request.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use crate::listener::{Listener, Stop};

/// The arguments that select the fixture's model.
pub const SELECT: [&str; 4] = ["--connection", "fixture", "--model", "m"];

/// One reply: its events, and what to send once the test lets go of it.
struct Planned {
    events: String,
    held: Option<(Hold, String)>,
}

/// A reply that stops halfway until the test releases it.
#[derive(Clone, Default)]
pub struct Hold(Arc<Mutex<HoldState>>);

#[derive(Default)]
struct HoldState {
    released: bool,
    hung_up: bool,
}

impl Hold {
    pub fn release(&self) {
        self.0.lock().unwrap().released = true;
    }

    /// The program closed the connection before the reply was released.
    pub fn hung_up(&self) -> bool {
        self.0.lock().unwrap().hung_up
    }

    /// Wait on the server's side. False once the program is gone or the
    /// fixture is dropped.
    fn wait(&self, stream: &mut TcpStream, stop: &Stop) -> bool {
        stream
            .set_read_timeout(Some(Duration::from_millis(5)))
            .unwrap();
        loop {
            if self.0.lock().unwrap().released {
                return true;
            }
            if stop.stopping() {
                return false;
            }
            // The program sends nothing more, so this times out or ends.
            match stream.read(&mut [0; 1]) {
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) => {}
                _ => {
                    // The listener's shutdown also ends the read, after `stop` is set.
                    if !stop.stopping() {
                        self.0.lock().unwrap().hung_up = true;
                    }
                    return false;
                }
            }
        }
    }
}

#[derive(Default)]
struct State {
    replies: VecDeque<Planned>,
    requests: Vec<Value>,
    unexpected: usize,
    echo: bool,
}

pub struct FixtureProvider {
    state: Arc<Mutex<State>>,
    /// Serves until this is dropped, which closes the port and ends the
    /// connections, held replies included.
    listener: Listener,
}

impl FixtureProvider {
    /// Serve on a free loopback port until this is dropped.
    pub fn start() -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let shared = Arc::clone(&state);
        let listener = Listener::start(move |stream, stop| answer(stream, &shared, stop));
        Self { state, listener }
    }

    /// Where it serves.
    pub fn addr(&self) -> SocketAddr {
        self.listener.addr()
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
            "base_url": format!("http://{}/v1", self.addr()),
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
        self.plan(events(text), None);
    }

    /// Queue a reply that sends `start` and then waits before `rest`.
    pub fn reply_held(&self, start: &str, rest: &str) -> Hold {
        let hold = Hold::default();
        let delta = json!({"role": "assistant", "content": start});
        self.plan(event(delta, None), Some((hold.clone(), events(rest))));
        hold
    }

    /// Queue a reply that calls a tool.
    pub fn call(&self, name: &str, args: &Value) {
        let call = json!({"index": 0, "id": "c1", "type": "function",
            "function": {"name": name, "arguments": args.to_string()}});
        let delta = json!({"role": "assistant", "tool_calls": [call]});
        self.plan(event(delta, Some("tool_calls")), None);
    }

    fn plan(&self, events: String, held: Option<(Hold, String)>) {
        let planned = Planned { events, held };
        self.state.lock().unwrap().replies.push_back(planned);
    }

    /// The text of the newest message of each request.
    pub fn asked(&self) -> Vec<String> {
        self.requests()
            .iter()
            .map(|body| newest(body).into())
            .collect()
    }

    /// The request bodies received so far.
    pub fn requests(&self) -> Vec<Value> {
        self.state.lock().unwrap().requests.clone()
    }

    /// Every queued reply was asked for, and nothing more was.
    pub fn check_exhausted(&self) {
        self.exhausted().unwrap();
    }

    pub fn exhausted(&self) -> Result<(), String> {
        let state = self.state.lock().unwrap();
        match (state.replies.len(), state.unexpected) {
            (0, 0) => Ok(()),
            (unused, unexpected) => Err(format!(
                "{unused} replies never asked for, {unexpected} requests with no reply queued"
            )),
        }
    }
}

/// One event of a reply, and the end of the reply if there is a reason.
fn event(delta: Value, reason: Option<&str>) -> String {
    let mut event = json!({"id": "a", "choices": [{"delta": null}]});
    event["choices"][0]["delta"] = delta;
    let end = reason.map(|reason| json!({"id": "a", "choices": [{"finish_reason": reason}]}));
    let events = [Some(event), end];
    let events = events.iter().flatten();
    events.map(|event| format!("data: {event}\n\n")).collect()
}

/// The body of one plain text reply.
fn events(text: &str) -> String {
    event(json!({"role": "assistant", "content": text}), Some("stop"))
}

/// The text of a request's last message.
fn newest(body: &Value) -> &str {
    let content = &body["messages"].as_array().unwrap().last().unwrap()["content"];
    let text = content.as_str().or_else(|| content[0]["text"].as_str());
    text.unwrap_or_default()
}

fn answer(stream: &mut TcpStream, state: &Mutex<State>, stop: &Stop) {
    let Some(body) = read_body(stream) else {
        return;
    };
    let reply = {
        let mut state = state.lock().unwrap();
        let echo = state
            .echo
            .then(|| events(&format!("echo: {}", newest(&body))))
            .map(|events| Planned { events, held: None });
        state.requests.push(body);
        let reply = state.replies.pop_front().or(echo);
        state.unexpected += usize::from(reply.is_none());
        reply
    };
    let Some(reply) = reply else {
        let refused = "HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
        let _ = stream.write_all(refused.as_bytes());
        return;
    };
    let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
    let _ = stream.write_all(format!("{head}{}", reply.events).as_bytes());
    if let Some((hold, rest)) = reply.held
        && hold.wait(stream, stop)
    {
        let _ = stream.write_all(rest.as_bytes());
    }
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
