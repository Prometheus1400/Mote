//! The model of the sessions that a plugin starts in processes of their own
//! (`mote.session`): the real program, with a scripted server on loopback. No
//! model is called (ADR 0080).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mote::clients::json::client::Program;
use serde_json::{Value, json};

use crate::listener::{Listener, Stop};

/// A model that echoes the newest message. `HOLD` in a message makes it wait
/// for [`Endpoint::release`], and `CALL tool {json}` makes it call that tool
/// and then echo the result.
pub struct Endpoint {
    seen: Arc<Mutex<Vec<Value>>>,
    held: Arc<AtomicBool>,
    /// Serves until this is dropped, which ends the connections, held answers
    /// included.
    listener: Listener,
}

impl Endpoint {
    pub fn start() -> Endpoint {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let held = Arc::new(AtomicBool::new(true));
        let (log, hold) = (Arc::clone(&seen), Arc::clone(&held));
        let listener = Listener::start(move |stream, stop| answer(stream, &log, &hold, stop));
        Endpoint {
            seen,
            held,
            listener,
        }
    }

    pub fn release(&self) {
        self.held.store(false, Ordering::SeqCst);
    }

    /// Requests whose newest message contains `text`.
    pub fn asked(&self, text: &str) -> Vec<Value> {
        let seen = self.seen.lock().unwrap();
        let newest = |body: &&Value| newest(body).1.contains(text);
        seen.iter().filter(newest).cloned().collect()
    }
}

/// Role and text of the last message.
pub fn newest(body: &Value) -> (String, String) {
    let message = body["messages"].as_array().unwrap().last().unwrap();
    let text = match &message["content"] {
        Value::String(text) => text.clone(),
        parts => parts[0]["text"].as_str().unwrap_or_default().to_string(),
    };
    (message["role"].as_str().unwrap().to_string(), text)
}

fn answer(stream: &mut TcpStream, log: &Mutex<Vec<Value>>, held: &AtomicBool, stop: &Stop) {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    let body: Value = loop {
        let read = stream.read(&mut chunk).unwrap_or(0);
        if read == 0 {
            return;
        }
        bytes.extend_from_slice(&chunk[..read]);
        let Some(head) = bytes.windows(4).position(|part| part == b"\r\n\r\n") else {
            continue;
        };
        if let Ok(body) = serde_json::from_slice(&bytes[head + 4..]) {
            break body;
        }
    };
    log.lock().unwrap().push(body.clone());
    let (role, text) = newest(&body);
    while text.contains("HOLD") && held.load(Ordering::SeqCst) {
        // Dropped while held: answer nothing.
        if stop.stopping() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let delta = match text.split_once("CALL ").filter(|_| role == "user") {
        Some((_, call)) => {
            let (name, args) = call.split_once(' ').expect("CALL tool {json}");
            json!({"tool_calls": [{"index": 0, "id": "c1", "type": "function",
                "function": {"name": name, "arguments": args}}]})
        }
        None if text == "and four?" => {
            json!({"content": format!("answer to {text}"), "reasoning": "child thinking is not its answer"})
        }
        None => json!({"content": format!("answer to {text}")}),
    };
    let reason = if delta.get("content").is_some() {
        "stop"
    } else {
        "tool_calls"
    };
    let events = [
        json!({"id": "a", "choices": [{"index": 0, "delta": delta}]}),
        json!({"id": "a", "choices": [{"index": 0, "delta": {}, "finish_reason": reason}],
            "usage": {"prompt_tokens": 1200, "completion_tokens": 34, "total_tokens": 1234}}),
    ];
    let mut reply = String::from(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
    );
    for event in events {
        reply.push_str(&format!("data: {event}\n\n"));
    }
    reply.push_str("data: [DONE]\n\n");
    let _ = stream.write_all(reply.as_bytes());
}

/// Sessions of their own run with nothing but these variables, so no test can find the
/// credentials or settings of whoever runs it.
pub fn program(root: &Path, endpoint: &Endpoint, args: &str) -> Program {
    let config = root.join("config/mote");
    std::fs::create_dir_all(&config).unwrap();
    let connections = json!({"box": {
        "api": "openai-chat", "base_url": format!("http://{}/v1", endpoint.listener.addr()), "auth": "none",
        "models": [{"id": "m", "context_window": 64000, "max_output_tokens": 4096},
            {"id": "small", "context_window": 64000, "max_output_tokens": 4096}],
    }});
    std::fs::write(config.join("connections.json"), connections.to_string()).unwrap();
    // The paths arrive as positional parameters, so no quoting of them is needed.
    // The script drops them with `shift`, and what follows is the caller's own
    // arguments, still in `"$@"`.
    let clean = format!(
        "home=$1 config=$2 mote=$3 init=$4; shift 4; \
         exec env -i HOME=\"$home\" XDG_CONFIG_HOME=\"$config\" NO_PROXY=127.0.0.1 PATH=\"$PATH\" \
         MOTE_SUBAGENT=\"$MOTE_SUBAGENT\" \"$mote\" --init \"$init\" \"$@\" {args}",
    );
    Program {
        path: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            clean,
            "sh".into(),
            root.join("home").display().to_string(),
            root.join("config").display().to_string(),
            env!("CARGO_BIN_EXE_mote").into(),
            root.join("user.lua").display().to_string(),
        ],
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    /// Not in the agent suite, which does not compile this file. The plugins
    /// suite does, through the Lua driver.
    #[test]
    fn dropping_the_endpoint_ends_a_held_answer() {
        let endpoint = Endpoint::start();
        let mut client = TcpStream::connect(endpoint.listener.addr()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let body = json!({"messages": [{"role": "user", "content": "HOLD"}]}).to_string();
        write!(
            client,
            "POST /v1/chat/completions HTTP/1.1\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        // The request is seen, and its answer waits for a release that never comes.
        let start = Instant::now();
        while endpoint.asked("HOLD").is_empty() {
            assert!(start.elapsed() < Duration::from_secs(10), "never asked");
            std::thread::sleep(Duration::from_millis(5));
        }
        let (done, dropped) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(endpoint);
            let _ = done.send(());
        });
        dropped
            .recv_timeout(Duration::from_secs(10))
            .expect("dropping the endpoint hung");
        let mut received = Vec::new();
        client
            .read_to_end(&mut received)
            .expect("the connection ends");
        assert!(
            received.is_empty(),
            "{}",
            String::from_utf8_lossy(&received)
        );
    }
}
