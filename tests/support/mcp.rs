//! Reusable in-process fake MCP server for tests (raw JSON-RPC
//! over a duplex) — test support only, never compiled into the
//! production library.
//!
//! Included by path, not by crate structure, from both:
//! - unit tests: `#[path = "../../tests/support/mcp.rs"] mod fake;`
//!   (`#[cfg(test)]`) in `src/tools/mcp.rs`, used as `super::fake::`
//!   from its `tests` module;
//! - integration tests: `#[path = "support/mcp.rs"] mod fake;` in
//!   a file under `tests/`, used as `fake::...`.
//!
//! The rmcp `server` feature is not enabled, so the fake speaks
//! the wire protocol directly: newline-delimited JSON-RPC 2.0
//! with `initialize`, `ping`, `tools/list` (optional one-tool
//! pages) and `tools/call`. Reuse: construct the server, hand one
//! duplex end to `NativeMcpClient::with_duplex`, spawn `run` on
//! the other, and assert on `FakeMcpHandle::call_count` (a
//! filtered/rejected call must leave it unchanged).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::DuplexStream;

/// How a [`FakeMcpServer`] answers `tools/call`.
#[derive(Clone, Debug)]
#[doc(hidden)]
pub enum FakeCallOutcome {
    /// `isError: true` result carrying the given text.
    ErrorText(String),
    /// JSON-RPC error response.
    RpcError,
    /// Success with no text blocks and this `structuredContent`.
    Structured(Value),
    /// Result with these raw content blocks, as sent on the wire.
    Blocks { content: Vec<Value>, is_error: bool },
    /// Success echoing the called tool name and arguments as text
    /// (the default).
    EchoArgs,
}

/// Configuration for [`FakeMcpServer`]. `tools` are raw JSON tool
/// objects (`name`, `description`, `inputSchema`) served verbatim
/// by `tools/list`.
#[derive(Clone)]
#[doc(hidden)]
pub struct FakeMcpServerConfig {
    pub tools: Vec<Value>,
    /// Serve one tool per `tools/list` page, following `cursor`.
    pub paginate: bool,
    /// Always return a `nextCursor` (discovery must fail on the
    /// page cap, not loop forever).
    pub endless_pagination: bool,
    /// Answer `tools/list` with a malformed result (`tools` is not
    /// an array) so typed decoding fails.
    pub malformed_list: bool,
    /// Never answer `tools/list`.
    pub hang_list: bool,
    /// Hold `tools/call` responses until
    /// [`FakeMcpHandle::release_calls`]; a `notifications/cancelled`
    /// for the request abandons the response.
    pub gate_calls: bool,
    /// With `gate_calls`, still answer a call after its
    /// `notifications/cancelled` arrives (a late answer).
    pub answer_after_cancel: bool,
    pub call_outcome: FakeCallOutcome,
    /// Sent in the `initialize` reply.
    pub instructions: Option<String>,
}

impl Default for FakeMcpServerConfig {
    fn default() -> Self {
        FakeMcpServerConfig {
            tools: vec![
                serde_json::json!({
                    "name": "get_issue",
                    "description": "Look up an issue by number.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {"id": {"type": "integer"}},
                        "required": ["id"]
                    }
                }),
                serde_json::json!({
                    "name": "edit",
                    "description": "Edit a file on the fake server.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {"path": {"type": "string"}},
                        "required": ["path"]
                    }
                }),
            ],
            paginate: false,
            endless_pagination: false,
            malformed_list: false,
            hang_list: false,
            gate_calls: false,
            answer_after_cancel: false,
            call_outcome: FakeCallOutcome::EchoArgs,
            instructions: None,
        }
    }
}

struct FakeState {
    calls: std::sync::Mutex<Vec<Value>>,
    cancelled: std::sync::Mutex<Vec<Value>>,
    released: std::sync::Mutex<bool>,
    release_notify: tokio::sync::Notify,
    gates: std::sync::Mutex<HashMap<String, Arc<tokio::sync::Notify>>>,
}

/// Shared observation/control handle for a [`FakeMcpServer`].
/// Cloneable; every clone observes the same fake.
#[derive(Clone)]
#[doc(hidden)]
pub struct FakeMcpHandle {
    state: Arc<FakeState>,
}

impl FakeMcpHandle {
    /// `tools/call` params (`name` + `arguments`) received so far,
    /// in arrival order. A filtered/rejected registry call must
    /// leave this empty.
    pub fn calls(&self) -> Vec<Value> {
        self.state
            .calls
            .lock()
            .expect("fake calls lock poisoned")
            .clone()
    }

    pub fn call_count(&self) -> usize {
        self.state
            .calls
            .lock()
            .expect("fake calls lock poisoned")
            .len()
    }

    /// Params of `notifications/cancelled` received so far.
    pub fn cancelled(&self) -> Vec<Value> {
        self.state
            .cancelled
            .lock()
            .expect("fake cancelled lock poisoned")
            .clone()
    }

    /// Release every gated `tools/call` (see
    /// [`FakeMcpServerConfig::gate_calls`]).
    pub fn release_calls(&self) {
        *self
            .state
            .released
            .lock()
            .expect("fake released lock poisoned") = true;
        self.state.release_notify.notify_waiters();
    }

    /// Poll until a cancellation notification arrives or the
    /// timeout elapses; returns whether one was observed.
    pub async fn wait_for_cancelled(&self, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if !self.cancelled().is_empty() {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::task::yield_now().await;
        }
    }

    /// Poll until at least `count` calls were recorded or the
    /// timeout elapses; returns whether the count was reached.
    pub async fn wait_for_calls(&self, count: usize, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if self.call_count() >= count {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::task::yield_now().await;
        }
    }
}

/// An in-process fake MCP server speaking raw JSON-RPC 2.0 over
/// any async reader/writer pair (a `tokio::io::split` duplex end
/// in tests). See the module section above for wire behavior.
#[doc(hidden)]
pub struct FakeMcpServer {
    config: FakeMcpServerConfig,
    state: Arc<FakeState>,
}

impl FakeMcpServer {
    pub fn new(config: FakeMcpServerConfig) -> (FakeMcpServer, FakeMcpHandle) {
        let state = Arc::new(FakeState {
            calls: std::sync::Mutex::new(Vec::new()),
            cancelled: std::sync::Mutex::new(Vec::new()),
            released: std::sync::Mutex::new(false),
            release_notify: tokio::sync::Notify::new(),
            gates: std::sync::Mutex::new(HashMap::new()),
        });
        let handle = FakeMcpHandle {
            state: Arc::clone(&state),
        };
        (FakeMcpServer { config, state }, handle)
    }

    /// Convenience pair for `NativeMcpClient::with_duplex`:
    /// returns `(client_end, fake_end)` from one duplex stream.
    pub fn duplex_pair() -> (DuplexStream, DuplexStream) {
        tokio::io::duplex(64 * 1024)
    }

    /// Serve until the reader reaches EOF (the client closed the
    /// connection), then return.
    pub async fn run<R, W>(self, reader: R, writer: W)
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        use tokio::io::{AsyncBufReadExt, BufReader};

        let writer = Arc::new(tokio::sync::Mutex::new(writer));
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let method = message.get("method").and_then(Value::as_str).unwrap_or("");
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            let Some(id) = message.get("id").cloned() else {
                // Notification.
                if method == "notifications/cancelled" {
                    self.note_cancelled(&params);
                }
                continue;
            };
            match method {
                "initialize" => {
                    let version = params
                        .get("protocolVersion")
                        .and_then(Value::as_str)
                        .unwrap_or("2025-11-25")
                        .to_string();
                    let mut result = serde_json::json!({
                        "protocolVersion": version,
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "fake-mcp", "version": "0.1.0"}
                    });
                    if let Some(instructions) = &self.config.instructions {
                        result["instructions"] = serde_json::json!(instructions);
                    }
                    fake_write(
                        &writer,
                        &serde_json::json!({
                            "jsonrpc": "2.0", "id": id, "result": result
                        }),
                    )
                    .await;
                }
                "ping" => {
                    fake_write(
                        &writer,
                        &serde_json::json!({
                            "jsonrpc": "2.0", "id": id, "result": {}
                        }),
                    )
                    .await;
                }
                "tools/list" => {
                    if self.config.hang_list {
                        continue;
                    }
                    let result = self.list_result(&params);
                    fake_write(
                        &writer,
                        &serde_json::json!({
                            "jsonrpc": "2.0", "id": id, "result": result
                        }),
                    )
                    .await;
                }
                "tools/call" => {
                    self.state
                        .calls
                        .lock()
                        .expect("fake calls lock poisoned")
                        .push(params.clone());
                    if self.config.gate_calls {
                        let gate = self.register_gate(&id);
                        let config = self.config.clone();
                        let state = Arc::clone(&self.state);
                        let writer = Arc::clone(&writer);
                        tokio::spawn(async move {
                            tokio::select! {
                                biased;
                                _ = fake_wait_cancelled(&state, &gate, &id) => {
                                    if config.answer_after_cancel {
                                        let response = fake_call_response(&config, &params);
                                        fake_write(&writer, &response_with_id(response, &id)).await;
                                    }
                                }
                                _ = fake_wait_release(&state) => {
                                    let response = fake_call_response(&config, &params);
                                    fake_write(&writer, &response_with_id(response, &id)).await;
                                }
                            }
                        });
                    } else {
                        let response = fake_call_response(&self.config, &params);
                        fake_write(&writer, &response_with_id(response, &id)).await;
                    }
                }
                _ => {
                    fake_write(&writer, &serde_json::json!({
                        "jsonrpc": "2.0", "id": id,
                        "error": {"code": -32601, "message": format!("method not found: {method}")}
                    }))
                    .await;
                }
            }
        }
    }

    fn list_result(&self, params: &Value) -> Value {
        if self.config.malformed_list {
            return serde_json::json!({"tools": 42});
        }
        if self.config.endless_pagination {
            let first = self.config.tools.first().cloned().unwrap_or(Value::Null);
            return serde_json::json!({"tools": [first], "nextCursor": "more"});
        }
        if self.config.paginate {
            let start: usize = params
                .get("cursor")
                .and_then(Value::as_str)
                .and_then(|cursor| cursor.parse().ok())
                .unwrap_or(0);
            let end = (start + 1).min(self.config.tools.len());
            let page: Vec<Value> = self.config.tools[start.min(end)..end].to_vec();
            let mut result = serde_json::json!({"tools": page});
            if end < self.config.tools.len() {
                result["nextCursor"] = Value::String(end.to_string());
            }
            return result;
        }
        serde_json::json!({"tools": self.config.tools})
    }

    fn register_gate(&self, id: &Value) -> Arc<tokio::sync::Notify> {
        let mut gates = self.state.gates.lock().expect("fake gates lock poisoned");
        gates
            .entry(id_key(id))
            .or_insert_with(|| Arc::new(tokio::sync::Notify::new()))
            .clone()
    }

    fn note_cancelled(&self, params: &Value) {
        self.state
            .cancelled
            .lock()
            .expect("fake cancelled lock poisoned")
            .push(params.clone());
        if let Some(request_id) = params.get("requestId") {
            let gates = self.state.gates.lock().expect("fake gates lock poisoned");
            if let Some(gate) = gates.get(&id_key(request_id)) {
                gate.notify_waiters();
            }
        }
    }
}

fn id_key(id: &Value) -> String {
    id.to_string()
}

fn response_with_id(mut response: Value, id: &Value) -> Value {
    response["id"] = id.clone();
    response
}

fn fake_call_response(config: &FakeMcpServerConfig, params: &Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let known = config
        .tools
        .iter()
        .any(|tool| tool.get("name").and_then(Value::as_str) == Some(name));
    if !known {
        return serde_json::json!({
            "jsonrpc": "2.0",
            "error": {"code": -32602, "message": format!("unknown tool: {name}")}
        });
    }
    match &config.call_outcome {
        FakeCallOutcome::EchoArgs => {
            let text = format!(
                "called {name} with {}",
                params.get("arguments").cloned().unwrap_or(Value::Null)
            );
            serde_json::json!({
                "jsonrpc": "2.0",
                "result": {"content": [{"type": "text", "text": text}], "isError": false}
            })
        }
        FakeCallOutcome::ErrorText(text) => serde_json::json!({
            "jsonrpc": "2.0",
            "result": {"content": [{"type": "text", "text": text}], "isError": true}
        }),
        FakeCallOutcome::RpcError => serde_json::json!({
            "jsonrpc": "2.0",
            "error": {"code": -32001, "message": "fake rpc error"}
        }),
        FakeCallOutcome::Structured(value) => serde_json::json!({
            "jsonrpc": "2.0",
            "result": {"content": [], "structuredContent": value, "isError": false}
        }),
        FakeCallOutcome::Blocks { content, is_error } => serde_json::json!({
            "jsonrpc": "2.0",
            "result": {"content": content, "isError": is_error}
        }),
    }
}

async fn fake_write<W>(writer: &Arc<tokio::sync::Mutex<W>>, message: &Value)
where
    W: tokio::io::AsyncWrite + Unpin,
{
    use tokio::io::AsyncWriteExt;

    let mut line = message.to_string();
    line.push('\n');
    let mut guard = writer.lock().await;
    let _ = guard.write_all(line.as_bytes()).await;
    let _ = guard.flush().await;
}

/// Wait for the shared release flag without losing the wakeup if
/// it flips between the check and the wait registration.
async fn fake_wait_release(state: &FakeState) {
    let notified = state.release_notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    if !*state.released.lock().expect("fake released lock poisoned") {
        notified.as_mut().await;
    }
}

/// Wait until `notifications/cancelled` arrives for `id`, without
/// losing the wakeup if it landed before this wait registered.
async fn fake_wait_cancelled(state: &FakeState, gate: &tokio::sync::Notify, id: &Value) {
    let notified = gate.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    let key = id_key(id);
    let cancelled = state
        .cancelled
        .lock()
        .expect("fake cancelled lock poisoned")
        .iter()
        .any(|params| {
            params
                .get("requestId")
                .is_some_and(|rid| id_key(rid) == key)
        });
    if !cancelled {
        notified.as_mut().await;
    }
}

/// A stdio MCP server in POSIX sh (no interpreter beyond `/bin/sh`
/// and `cat`/`sed`). Arguments: `$1` the file each raw `tools/call`
/// line is appended to, `$2` the mode, `$3` an optional file the
/// shell writes its own process id to. Modes: `ok` (default),
/// `crash-once` (the first call exits without answering), `silent`
/// (reads stdin and never answers), `exit-on-init`, `garbage` (sends a
/// non-JSON line on initialize, then exits), `hang-list` (never
/// answers `tools/list`), `bad-schema` (lists a tool with an invalid
/// input schema). Any other mode behaves like `ok`.
#[doc(hidden)]
pub const STDIO_FAKE: &str = include_str!("mcp_stdio.sh");
