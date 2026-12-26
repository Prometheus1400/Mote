//! Native MCP client.
//!
//! Identity (Decision 0073): an MCP tool is exposed under the
//! qualified name `<server>__<original>` (e.g. `github__edit`), and
//! the server-qualified pair is kept separate from the advertised
//! name so a server tool can never shadow a native or plugin tool
//! of the same original name. Discovery translates each server tool
//! to a [`Definition`] under its qualified name; invocation parses
//! the qualified name back to `(server, original)` and calls the
//! server with the *original* name, under the caller's original
//! Mote call id. Configuration and dynamic Lua filters apply to
//! MCP definitions and dispatch exactly as to native/Lua tools
//! (enforced by the registry in `src/tools.rs`, before this module
//! is ever reached — a denied/filtered call produces zero server
//! invocations).
//!
//! Transport ([`NativeMcpClient`], rmcp 3.16): production servers
//! are local child processes over stdio
//! ([`McpTransport::Stdio`], rmcp's `TokioChildProcess`); tests use
//! an in-process duplex (`tokio::io::duplex` +
//! [`McpTransport::LocalDuplex`]) driven by the reusable raw
//! JSON-RPC fake in `tests/support/mcp.rs` — never a hosted
//! service and never ambient network. Connections are cached per server name
//! (a stdio server is spawned once and reused until [`close`], a
//! transport failure evicts it, or the client is dropped, which
//! cancels the rmcp service and kills the child). Call [`close`]
//! to await cleanup instead of relying on drop.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use rmcp::RoleClient;
use rmcp::model::{CallToolRequestParams, CallToolResponse};
use rmcp::service::{Peer, RunningService, ServiceError, ServiceExt};
use rmcp::transport::async_rw::AsyncRwTransport;
use rmcp::transport::child_process::{TokioChildProcess, process_wrap::tokio::CommandWrap};
use serde_json::Value;
use tokio::io::DuplexStream;

use crate::contracts::{
    Availability, CancelToken, Definition, Fault, Pending, ResultOf, schema_is_valid,
};

/// Separator between server name and original tool name in a
/// qualified MCP tool name.
pub const QUALIFIER: &str = "__";

/// How to reach one MCP server. `Stdio` spawns a local child
/// process speaking MCP over its stdin/stdout. `LocalDuplex` is
/// for in-process fakes in tests: connect it by handing one end of
/// a `tokio::io::duplex` pair to [`NativeMcpClient::with_duplex`]
/// and running a fake server on the other end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpTransport {
    Stdio { command: String, args: Vec<String> },
    LocalDuplex,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerConfig {
    pub name: String,
    pub transport: McpTransport,
}

/// A server-qualified MCP tool identity, kept separate from its
/// advertised (qualified) name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpToolRef {
    pub server: String,
    pub original_name: String,
}

impl McpToolRef {
    pub fn new(server: impl Into<String>, original_name: impl Into<String>) -> McpToolRef {
        McpToolRef {
            server: server.into(),
            original_name: original_name.into(),
        }
    }

    /// `<server>__<original>`, the name the registry advertises and
    /// the model/Lua/JS dispatches.
    pub fn qualified_name(&self) -> String {
        qualify(&self.server, &self.original_name)
    }

    /// Parse an advertised name back to its identity. Splits on the
    /// first `__`; server names must not contain `__` (validated at
    /// config/discovery time).
    pub fn parse(qualified: &str) -> Option<McpToolRef> {
        let (server, original) = qualified.split_once(QUALIFIER)?;
        if server.is_empty() || original.is_empty() {
            return None;
        }
        Some(McpToolRef {
            server: server.to_string(),
            original_name: original.to_string(),
        })
    }

    /// The [`Definition`] advertised for this tool: qualified name,
    /// server-supplied input schema as JSON text, everywhere
    /// (scope/filter decisions are the registry's, rechecked at
    /// listing and dispatch).
    pub fn definition(&self, input_schema: &Value) -> Definition {
        Definition::with_availability(
            self.qualified_name(),
            input_schema.to_string(),
            Availability::Everywhere,
        )
    }
}

pub fn qualify(server: &str, original: &str) -> String {
    format!("{server}{QUALIFIER}{original}")
}

/// One discovered server tool, before registry filtering.
#[derive(Clone, Debug, PartialEq)]
pub struct DiscoveredTool {
    pub reference: McpToolRef,
    pub input_schema: Value,
}

/// The MCP client behind the registry. `discover` connects (or
/// reuses the cached connection) and lists tools, following
/// pagination; `invoke` calls one tool by its original server-side
/// name and returns the result content as text. Implementations
/// must honour `cancel` (rmcp request cancellation) and surface
/// connection/server/malformed-data failures as `Err(..)` — never
/// fabricate a success. The registry has already applied
/// availability and Lua checks under the original Mote call id by
/// the time `invoke` runs, and keeps that id on the outcome.
pub trait McpClient: Send + Sync {
    fn discover<'a>(
        &'a self,
        server: &'a McpServerConfig,
    ) -> Pending<'a, ResultOf<Vec<DiscoveredTool>>>;

    fn invoke<'a>(
        &'a self,
        server: &'a McpServerConfig,
        reference: &'a McpToolRef,
        args: Value,
        cancel: &'a CancelToken,
    ) -> Pending<'a, ResultOf<String>>;
}

/// Page cap for tool discovery: a peer that never stops returning
/// a cursor fails after this many `tools/list` pages instead of
/// looping forever. Matches rmcp's `DEFAULT_LIST_ALL_MAX_PAGES`.
const MAX_LIST_PAGES: usize = 64;

/// Bound on the MCP `initialize` handshake so a child that never
/// speaks the protocol fails as a connection error instead of
/// hanging the caller.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Bound on each connection's graceful close in
/// [`NativeMcpClient::close`]; rmcp still kills the child process
/// when the transport is dropped after the timeout.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

type Connected = RunningService<RoleClient, ()>;
type ConnectionSlot = Arc<tokio::sync::Mutex<Option<Connected>>>;

/// Reject server names whose qualified form would not round-trip
/// through [`McpToolRef::parse`] (which splits on the first `__`):
/// empty names, names containing the qualifier, and names ending
/// in `_` (which would merge with the qualifier — `github_` +
/// `edit` and `github` + `_edit` qualify to the same string).
fn validate_server_name(name: &str) -> ResultOf<()> {
    if name.is_empty() || name.contains(QUALIFIER) || name.ends_with('_') {
        return Err(Fault::Invalid(format!(
            "ambiguous mcp server name {name:?}: must be non-empty, \
             contain no {QUALIFIER:?}, and not end with '_'"
        )));
    }
    Ok(())
}

/// Whether a cached connection can still carry requests. rmcp's
/// `is_closed` only covers a local close or cancel; a server that exits
/// ends the service task and shows up as a closed peer channel.
fn is_dead(connected: &Connected) -> bool {
    connected.is_closed() || connected.peer().is_transport_closed()
}

fn map_service_error(server: &str, operation: &str, error: ServiceError) -> Fault {
    match &error {
        ServiceError::ResponseDecode { .. } => Fault::Invalid(format!(
            "mcp server {server:?} returned malformed {operation} response: {error}"
        )),
        _ => Fault::Invalid(format!("mcp server {server:?} {operation} failed: {error}")),
    }
}

/// The production MCP client. One cached rmcp connection per
/// server name: stdio servers are spawned lazily on first use and
/// reused; a closed/failed connection is evicted and the next
/// operation reconnects. Dropping the client cancels every
/// connection (rmcp's drop guard; dropping the child-process
/// transport kills the child) — prefer [`Self::close`] to await
/// that cleanup.
pub struct NativeMcpClient {
    connections: std::sync::Mutex<HashMap<String, ConnectionSlot>>,
    /// One pending duplex end for tests, taken by the first
    /// `LocalDuplex` connection. A duplex pair has exactly two
    /// ends, so it cannot be reconnected after `close`.
    duplex: std::sync::Mutex<Option<DuplexStream>>,
}

impl Default for NativeMcpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeMcpClient {
    /// Production client: serves `Stdio` servers by spawning them
    /// as child processes. A `LocalDuplex` config used with this
    /// constructor fails closed (see [`Self::with_duplex`]).
    pub fn new() -> NativeMcpClient {
        NativeMcpClient {
            connections: std::sync::Mutex::new(HashMap::new()),
            duplex: std::sync::Mutex::new(None),
        }
    }

    /// Test constructor: serve `LocalDuplex` servers over one end
    /// of an in-process duplex pair. Pass one end of
    /// `tokio::io::duplex(capacity)` and run a fake MCP server
    /// (e.g. the test-support fake in `tests/support/mcp.rs`) on
    /// the other end:
    ///
    /// ```text
    /// let (client_end, fake_end) = tokio::io::duplex(64 * 1024);
    /// let client = NativeMcpClient::with_duplex(client_end);
    /// // spawn the fake server's `run` over the split halves of fake_end
    /// ```
    ///
    /// The end is consumed by the first connection; after
    /// [`close`](Self::close) a `LocalDuplex` server fails with an
    /// `Invalid` error rather than silently reconnecting.
    pub fn with_duplex(client_end: DuplexStream) -> NativeMcpClient {
        NativeMcpClient {
            connections: std::sync::Mutex::new(HashMap::new()),
            duplex: std::sync::Mutex::new(Some(client_end)),
        }
    }

    /// Close every cached connection, waiting (bounded by
    /// [`CLOSE_TIMEOUT`] per connection) for rmcp cleanup —
    /// including killing stdio child processes — and drop any
    /// unused duplex end. Safe to call more than once.
    pub async fn close(&self) {
        let slots: Vec<ConnectionSlot> = {
            let mut connections = self
                .connections
                .lock()
                .expect("mcp connections lock poisoned");
            connections.drain().map(|(_, slot)| slot).collect()
        };
        for slot in slots {
            let mut guard = slot.lock().await;
            if let Some(mut connected) = guard.take() {
                let _ = connected.close_with_timeout(CLOSE_TIMEOUT).await;
            }
        }
        let _ = self.duplex.lock().expect("mcp duplex lock poisoned").take();
    }

    fn slot_for(&self, server_name: &str) -> ConnectionSlot {
        let mut connections = self
            .connections
            .lock()
            .expect("mcp connections lock poisoned");
        connections
            .entry(server_name.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(None)))
            .clone()
    }

    /// Return the cached connection slot for `server`, connecting
    /// if needed. The slot's mutex serializes connect/close per
    /// server only; requests run on a cloned
    /// [`Peer`](rmcp::service::Peer) after the lock is released,
    /// so concurrent calls on one server never block each other.
    async fn connect(&self, server: &McpServerConfig) -> ResultOf<ConnectionSlot> {
        validate_server_name(&server.name)?;
        let slot = self.slot_for(&server.name);
        // Lock through a clone so the guard does not borrow the
        // `slot` returned to callers.
        let guard_slot = Arc::clone(&slot);
        let mut guard = guard_slot.lock().await;
        if let Some(connected) = guard.as_ref() {
            if !is_dead(connected) {
                return Ok(slot);
            }
            // Evict the dead connection; dropping it cancels the
            // service task and closes the transport.
            *guard = None;
        }
        let connected = match &server.transport {
            McpTransport::Stdio { command, args } => {
                if command.is_empty() {
                    return Err(Fault::Invalid(format!(
                        "mcp server {:?} has an empty command",
                        server.name
                    )));
                }
                let args = args.clone();
                let command_wrap = CommandWrap::with_new(command.as_str(), move |cmd| {
                    cmd.args(&args);
                });
                // Pipe stderr instead of inheriting the terminal:
                // a chatty server must not corrupt the inline UI,
                // and the drained pipe cannot fill up and stall
                // the child.
                let (transport, stderr) = TokioChildProcess::builder(command_wrap)
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .map_err(|error| {
                        Fault::Invalid(format!(
                            "failed to start mcp server {:?} command {command:?}: {error}",
                            server.name
                        ))
                    })?;
                if let Some(mut stderr) = stderr {
                    tokio::spawn(async move {
                        use tokio::io::AsyncReadExt;
                        let mut buf = [0u8; 1024];
                        loop {
                            match stderr.read(&mut buf).await {
                                Ok(0) | Err(_) => break,
                                Ok(_) => {}
                            }
                        }
                    });
                }
                serve_initialized(transport, &server.name).await?
            }
            McpTransport::LocalDuplex => {
                let client_end = {
                    let mut pending = self.duplex.lock().expect("mcp duplex lock poisoned");
                    pending.take()
                };
                let Some(client_end) = client_end else {
                    return Err(Fault::Invalid(format!(
                        "mcp server {:?} uses a local duplex transport, which needs \
                         NativeMcpClient::with_duplex(...)",
                        server.name
                    )));
                };
                let (read, write) = tokio::io::split(client_end);
                let transport = AsyncRwTransport::<RoleClient, _, _>::new_client(read, write);
                serve_initialized(transport, &server.name).await?
            }
        };
        *guard = Some(connected);
        Ok(slot)
    }

    /// Clone the cached connection's peer handle under the slot
    /// lock, then release the lock for the request itself. The
    /// returned peer keeps working independently of (and
    /// concurrently with) other clones.
    async fn peer_for(&self, server: &McpServerConfig) -> ResultOf<Peer<RoleClient>> {
        let slot = self.connect(server).await?;
        let guard = slot.lock().await;
        match guard.as_ref() {
            Some(connected) if !is_dead(connected) => Ok(connected.peer().clone()),
            _ => Err(Fault::Invalid(format!(
                "mcp server {:?} connection is closed",
                server.name
            ))),
        }
    }

    /// Drop the cached connection for `server_name` if it has
    /// closed, so the next operation reconnects. A healthy
    /// replacement connection installed meanwhile is left alone.
    async fn evict_if_closed(&self, server_name: &str) {
        let slot = self.slot_for(server_name);
        let mut guard = slot.lock().await;
        if guard.as_ref().is_some_and(is_dead) {
            *guard = None;
        }
    }

    async fn discover_inner(&self, server: &McpServerConfig) -> ResultOf<Vec<DiscoveredTool>> {
        let peer = self.peer_for(server).await?;
        let listed = peer.list_all_tools_with_max_pages(MAX_LIST_PAGES).await;
        let tools = match listed {
            Ok(merged) => merged.items,
            Err(error) => {
                self.evict_if_closed(&server.name).await;
                return Err(map_service_error(&server.name, "tools/list", error));
            }
        };
        let mut seen: HashSet<String> = HashSet::new();
        let mut discovered = Vec::with_capacity(tools.len());
        for tool in &tools {
            let original_name: &str = &tool.name;
            if original_name.is_empty() {
                return Err(Fault::Invalid(format!(
                    "mcp server {:?} returned a tool with an empty name",
                    server.name
                )));
            }
            if !seen.insert(original_name.to_string()) {
                return Err(Fault::Invalid(format!(
                    "mcp server {:?} returned duplicate tool {original_name:?}",
                    server.name
                )));
            }
            let mut input_schema = tool.schema_as_json_value();
            // rmcp guarantees a JSON object here, but not a valid
            // JSON Schema (`{"type": "nonsense"}` parses fine):
            // validate with the same checker the registry uses
            // for definitions, and fail discovery on bad data.
            if !schema_is_valid(&input_schema.to_string()) {
                return Err(Fault::Invalid(format!(
                    "mcp server {:?} returned an invalid input schema for \
                     tool {original_name:?}",
                    server.name
                )));
            }
            // `Definition` carries only name + schema, so the
            // server's tool description survives discovery as the
            // schema's top-level `description` — unless the schema
            // already has one, which is never overwritten.
            if let (Some(description), Value::Object(schema)) =
                (&tool.description, &mut input_schema)
            {
                if !description.is_empty() && !schema.contains_key("description") {
                    schema.insert(
                        "description".to_string(),
                        Value::String(description.to_string()),
                    );
                }
            }
            discovered.push(DiscoveredTool {
                reference: McpToolRef::new(server.name.clone(), original_name),
                input_schema,
            });
        }
        Ok(discovered)
    }

    async fn invoke_inner(
        &self,
        server: &McpServerConfig,
        reference: &McpToolRef,
        args: Value,
        cancel: &CancelToken,
    ) -> ResultOf<String> {
        validate_server_name(&server.name)?;
        if reference.server != server.name {
            return Err(Fault::Invalid(format!(
                "mcp tool {:?} belongs to server {:?}, not {:?}",
                reference.qualified_name(),
                reference.server,
                server.name
            )));
        }
        if reference.original_name.is_empty() {
            return Err(Fault::Invalid(format!(
                "mcp server {:?} tool reference has an empty original name",
                server.name
            )));
        }
        // A pre-cancelled call must not reach the server at all:
        // check before connecting (never spawning a child for a
        // call that will not run) and again after the handshake.
        cancel.check()?;
        let arguments = match args {
            Value::Object(arguments) => arguments,
            other => {
                return Err(Fault::Invalid(format!(
                    "mcp tool {:?} arguments must be a JSON object, got {}",
                    reference.qualified_name(),
                    value_kind(&other)
                )));
            }
        };
        // Race connecting against the token as well: cancelling
        // while queued on the slot lock or mid-handshake must
        // settle promptly (dropping the connect future releases
        // the lock and tears down the half-open transport).
        let slot = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Fault::Cancelled),
            slot = self.connect(server) => slot?,
        };
        cancel.check()?;
        let peer = {
            let guard = slot.lock().await;
            match guard.as_ref() {
                Some(connected) if !is_dead(connected) => connected.peer().clone(),
                _ => {
                    return Err(Fault::Invalid(format!(
                        "mcp server {:?} connection is closed",
                        server.name
                    )));
                }
            }
        };
        cancel.check()?;
        let params =
            CallToolRequestParams::new(reference.original_name.clone()).with_arguments(arguments);
        // Racing the token drops the `call_tool_once` future on
        // cancellation, and rmcp's abandoned-request guard then
        // sends `notifications/cancelled` for this request id.
        // Dropping the whole invoke future (the caller abandoning
        // the call) takes the same path through the guard.
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                return Err(Fault::Cancelled);
            }
            result = peer.call_tool_once(params) => result,
        };
        match result {
            Ok(CallToolResponse::Complete(result)) => {
                translate_call_result(&result, &reference.original_name)
            }
            Ok(_) => Err(Fault::Invalid(format!(
                "mcp server {:?} returned a non-final response for tool {:?}",
                server.name, reference.original_name
            ))),
            Err(error) => {
                self.evict_if_closed(&server.name).await;
                if cancel.is_cancelled() {
                    Err(Fault::Cancelled)
                } else {
                    Err(map_service_error(
                        &server.name,
                        &format!("tools/call {:?}", reference.original_name),
                        error,
                    ))
                }
            }
        }
    }
}

impl McpClient for NativeMcpClient {
    fn discover<'a>(
        &'a self,
        server: &'a McpServerConfig,
    ) -> Pending<'a, ResultOf<Vec<DiscoveredTool>>> {
        Box::pin(self.discover_inner(server))
    }

    fn invoke<'a>(
        &'a self,
        server: &'a McpServerConfig,
        reference: &'a McpToolRef,
        args: Value,
        cancel: &'a CancelToken,
    ) -> Pending<'a, ResultOf<String>> {
        Box::pin(self.invoke_inner(server, reference, args, cancel))
    }
}

/// Run the `()` client handler's legacy `initialize` handshake
/// over a transport, bounded by [`CONNECT_TIMEOUT`]. `()` is the
/// default rmcp [`ClientHandler`](rmcp::ClientHandler): it answers
/// server pings and needs no sampling/elicitation support.
async fn serve_initialized<T, E>(transport: T, server_name: &str) -> ResultOf<Connected>
where
    T: rmcp::transport::IntoTransport<RoleClient, E, rmcp::transport::TransportAdapterIdentity>,
    E: std::error::Error + Send + Sync + 'static,
    T: Send + 'static,
{
    match tokio::time::timeout(CONNECT_TIMEOUT, ().serve(transport)).await {
        Ok(Ok(connected)) => Ok(connected),
        Ok(Err(error)) => Err(Fault::Invalid(format!(
            "mcp server {server_name:?} failed to initialize: {error}"
        ))),
        Err(_) => Err(Fault::Invalid(format!(
            "mcp server {server_name:?} did not finish initializing within \
             {CONNECT_TIMEOUT:?}"
        ))),
    }
}

fn value_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Translate a completed `tools/call` result into the registry's
/// text outcome: text blocks joined by newlines; with no text
/// blocks, the structured content as JSON; non-text-only content
/// serialized as JSON (lossless within the `String` contract).
/// An `isError` result is a server-reported tool failure, surfaced
/// as `Err` carrying its text (or an empty-error marker).
fn translate_call_result(
    result: &rmcp::model::CallToolResult,
    original_name: &str,
) -> ResultOf<String> {
    let texts: Vec<&str> = result
        .content
        .iter()
        .filter_map(|block| block.as_text())
        .map(|text| text.text.as_str())
        .collect();
    if result.is_error == Some(true) {
        let detail = if !texts.is_empty() {
            texts.join("\n")
        } else if let Some(structured) = &result.structured_content {
            structured.to_string()
        } else {
            "server reported an error with no content".to_string()
        };
        return Err(Fault::Invalid(format!(
            "mcp tool {original_name:?} returned an error: {detail}"
        )));
    }
    if !texts.is_empty() {
        return Ok(texts.join("\n"));
    }
    if let Some(structured) = &result.structured_content {
        return Ok(structured.to_string());
    }
    if result.content.is_empty() {
        return Ok(String::new());
    }
    Ok(serde_json::to_string(&result.content).map_err(|error| {
        Fault::Invalid(format!(
            "mcp tool {original_name:?} returned unserializable content: {error}"
        ))
    })?)
}

#[cfg(test)]
#[path = "../../tests/support/mcp.rs"]
mod fake;

#[cfg(test)]
mod tests {
    use super::fake::{FakeCallOutcome, FakeMcpHandle, FakeMcpServer, FakeMcpServerConfig};
    use super::*;

    #[test]
    fn only_a_fully_qualified_name_parses_back_to_its_identity() {
        let reference = McpToolRef::new("github", "edit");
        assert_eq!(reference.qualified_name(), "github__edit");
        assert_eq!(McpToolRef::parse("github__edit"), Some(reference));
        for name in ["edit", "__edit", "github__"] {
            assert_eq!(McpToolRef::parse(name), None, "{name}");
        }
    }

    fn duplex_server(name: &str) -> McpServerConfig {
        McpServerConfig {
            name: name.to_string(),
            transport: McpTransport::LocalDuplex,
        }
    }

    /// Wire a duplex client to a fake server and spawn the fake.
    fn client_and_fake(
        config: FakeMcpServerConfig,
    ) -> (NativeMcpClient, FakeMcpHandle, tokio::task::JoinHandle<()>) {
        let (client_end, fake_end) = FakeMcpServer::duplex_pair();
        let (fake, handle) = FakeMcpServer::new(config);
        let (read, write) = tokio::io::split(fake_end);
        let task = tokio::spawn(fake.run(read, write));
        (NativeMcpClient::with_duplex(client_end), handle, task)
    }

    fn assert_invalid(error: &Fault, needle: &str) {
        match error {
            Fault::Invalid(message) => assert!(
                message.contains(needle),
                "expected {needle:?} in {message:?}"
            ),
            other => panic!("expected Fault::Invalid containing {needle:?}, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn duplex_discover_and_invoke_preserve_server_and_original_names() {
        let (client, handle, fake_task) = client_and_fake(FakeMcpServerConfig::default());
        let server = duplex_server("github");

        let discovered = client.discover(&server).await.unwrap();
        assert_eq!(discovered.len(), 2);
        let get_issue = &discovered[0];
        assert_eq!(get_issue.reference.server, "github");
        assert_eq!(get_issue.reference.original_name, "get_issue");
        assert_eq!(get_issue.reference.qualified_name(), "github__get_issue");
        assert!(get_issue.input_schema.is_object());
        // The server's tool description is preserved as the
        // schema's top-level `description` (the schema has none).
        assert_eq!(
            get_issue.input_schema["description"],
            "Look up an issue by number."
        );
        assert_eq!(
            discovered[1].input_schema["description"],
            "Edit a file on the fake server."
        );
        // The collision case: the server's `edit` advertises as
        // `github__edit`, never replacing the native `edit`.
        assert_eq!(discovered[1].reference.original_name, "edit");
        assert_eq!(
            discovered[1]
                .reference
                .definition(&discovered[1].input_schema)
                .name,
            "github__edit"
        );

        let cancel = CancelToken::new();
        let text = client
            .invoke(
                &server,
                &get_issue.reference,
                serde_json::json!({"id": 42}),
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(text, "called get_issue with {\"id\":42}");

        // The server saw the original (unqualified) name and the
        // exact arguments, exactly once.
        let calls = handle.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["name"], "get_issue");
        assert_eq!(calls[0]["arguments"], serde_json::json!({"id": 42}));

        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    #[tokio::test]
    async fn duplex_discover_follows_pagination() {
        let mut config = FakeMcpServerConfig::default();
        config.paginate = true;
        config.tools = vec![
            serde_json::json!({"name": "one", "inputSchema": {"type": "object"}}),
            serde_json::json!({"name": "two", "inputSchema": {"type": "object"}}),
            serde_json::json!({"name": "three", "inputSchema": {"type": "object"}}),
        ];
        let (client, _handle, fake_task) = client_and_fake(config);
        let server = duplex_server("paged");
        let discovered = client.discover(&server).await.unwrap();
        let names: Vec<String> = discovered
            .iter()
            .map(|tool| tool.reference.original_name.clone())
            .collect();
        assert_eq!(names, ["one", "two", "three"]);
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    #[tokio::test]
    async fn endless_pagination_is_rejected() {
        let mut config = FakeMcpServerConfig::default();
        config.endless_pagination = true;
        let (client, _handle, fake_task) = client_and_fake(config);
        let server = duplex_server("loopy");
        let error = client.discover(&server).await.unwrap_err();
        assert_invalid(&error, "tools/list");
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    #[tokio::test]
    async fn malformed_list_response_is_rejected() {
        let mut config = FakeMcpServerConfig::default();
        config.malformed_list = true;
        let (client, _handle, fake_task) = client_and_fake(config);
        let server = duplex_server("broken");
        let error = client.discover(&server).await.unwrap_err();
        assert_invalid(&error, "malformed");
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    #[tokio::test]
    async fn duplicate_tool_names_are_rejected() {
        let mut config = FakeMcpServerConfig::default();
        config.tools = vec![
            serde_json::json!({"name": "get_issue", "inputSchema": {"type": "object"}}),
            serde_json::json!({"name": "get_issue", "inputSchema": {"type": "object"}}),
        ];
        let (client, _handle, fake_task) = client_and_fake(config);
        let server = duplex_server("dupe");
        let error = client.discover(&server).await.unwrap_err();
        assert_invalid(&error, "duplicate");
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    #[tokio::test]
    async fn discovery_keeps_existing_schema_description() {
        let mut config = FakeMcpServerConfig::default();
        config.tools = vec![
            serde_json::json!({
                "name": "alpha",
                "description": "server alpha description",
                "inputSchema": {"type": "object", "properties": {"id": {"type": "integer"}}}
            }),
            serde_json::json!({
                "name": "beta",
                "description": "server beta description",
                "inputSchema": {
                    "type": "object",
                    "description": "schema beta description",
                    "properties": {"id": {"type": "integer"}}
                }
            }),
        ];
        let (client, _handle, fake_task) = client_and_fake(config);
        let server = duplex_server("github");
        let discovered = client.discover(&server).await.unwrap();
        assert_eq!(discovered.len(), 2);
        // Absent in the schema: the server description fills it in.
        assert_eq!(
            discovered[0].input_schema["description"],
            "server alpha description"
        );
        // Present in the schema: never overwritten by the server's.
        assert_eq!(
            discovered[1].input_schema["description"],
            "schema beta description"
        );
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    #[tokio::test]
    async fn invalid_input_schema_is_rejected() {
        let mut config = FakeMcpServerConfig::default();
        config.tools = vec![serde_json::json!({
            "name": "get_issue",
            "inputSchema": {"type": "nonsense"}
        })];
        let (client, _handle, fake_task) = client_and_fake(config);
        let server = duplex_server("github");
        let error = client.discover(&server).await.unwrap_err();
        assert_invalid(&error, "invalid input schema");
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    #[tokio::test]
    async fn ambiguous_server_names_are_rejected_before_connecting() {
        // Production client (no duplex end): validation must fire
        // before any spawn/connect is attempted.
        let client = NativeMcpClient::new();
        for name in ["", "git__hub", "github_"] {
            let server = McpServerConfig {
                name: name.to_string(),
                transport: McpTransport::Stdio {
                    command: "/nonexistent/mote-mcp-never-spawned".to_string(),
                    args: Vec::new(),
                },
            };
            let error = client.discover(&server).await.unwrap_err();
            assert_invalid(&error, "ambiguous");
        }
    }

    #[tokio::test]
    async fn invoke_rejects_mismatched_reference_and_non_object_args() {
        let (client, handle, fake_task) = client_and_fake(FakeMcpServerConfig::default());
        let server = duplex_server("github");
        let cancel = CancelToken::new();

        // A reference for another server must not be dispatched
        // to this one.
        let foreign = McpToolRef::new("gitlab", "get_issue");
        let error = client
            .invoke(&server, &foreign, serde_json::json!({"id": 1}), &cancel)
            .await
            .unwrap_err();
        assert_invalid(&error, "belongs to server");

        // Non-object arguments are rejected client-side; MCP
        // tool arguments are always a JSON object.
        let own = McpToolRef::new("github", "get_issue");
        let error = client
            .invoke(&server, &own, serde_json::json!([1, 2]), &cancel)
            .await;
        assert_invalid(&error.unwrap_err(), "must be a JSON object");

        // Neither rejection reached the server.
        assert_eq!(handle.call_count(), 0);
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    #[tokio::test]
    async fn server_error_result_surfaces_as_error() {
        let mut config = FakeMcpServerConfig::default();
        config.call_outcome = FakeCallOutcome::ErrorText("issue not found".to_string());
        let (client, _handle, fake_task) = client_and_fake(config);
        let server = duplex_server("github");
        let reference = McpToolRef::new("github", "get_issue");
        let cancel = CancelToken::new();
        let error = client
            .invoke(&server, &reference, serde_json::json!({"id": 404}), &cancel)
            .await
            .unwrap_err();
        assert_invalid(&error, "issue not found");
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    #[tokio::test]
    async fn rpc_error_surfaces_as_error() {
        let mut config = FakeMcpServerConfig::default();
        config.call_outcome = FakeCallOutcome::RpcError;
        let (client, _handle, fake_task) = client_and_fake(config);
        let server = duplex_server("github");
        let reference = McpToolRef::new("github", "get_issue");
        let cancel = CancelToken::new();
        let error = client
            .invoke(&server, &reference, serde_json::json!({"id": 1}), &cancel)
            .await
            .unwrap_err();
        assert_invalid(&error, "fake rpc error");
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    #[tokio::test]
    async fn structured_content_without_text_is_returned_as_json() {
        let mut config = FakeMcpServerConfig::default();
        config.call_outcome =
            FakeCallOutcome::Structured(serde_json::json!({"id": 42, "title": "Bug"}));
        let (client, _handle, fake_task) = client_and_fake(config);
        let server = duplex_server("github");
        let reference = McpToolRef::new("github", "get_issue");
        let cancel = CancelToken::new();
        let text = client
            .invoke(&server, &reference, serde_json::json!({"id": 42}), &cancel)
            .await
            .unwrap();
        assert_eq!(text, "{\"id\":42,\"title\":\"Bug\"}");
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    /// A result with nothing but an image must not read as empty output.
    #[test]
    fn non_text_content_is_kept_as_json() {
        let result: rmcp::model::CallToolResult = serde_json::from_value(serde_json::json!({
            "content": [{"type": "image", "data": "aGk=", "mimeType": "image/png"}],
        }))
        .unwrap();
        let text = translate_call_result(&result, "screenshot").unwrap();
        let blocks: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(blocks[0]["type"], "image");
        assert_eq!(blocks[0]["data"], "aGk=");
        assert_eq!(blocks[0]["mimeType"], "image/png");
    }

    #[tokio::test]
    async fn cancelling_a_hung_handshake_settles_without_waiting_for_the_timeout() {
        use tokio::io::{AsyncBufReadExt, BufReader};

        let (client_end, server_end) = FakeMcpServer::duplex_pair();
        let client = NativeMcpClient::with_duplex(client_end);
        let server = duplex_server("silent");
        let reference = McpToolRef::new("silent", "anything");
        let cancel = CancelToken::new();
        // The server reads `initialize` and never answers it.
        let cancel_after_hello = async {
            let mut hello = String::new();
            let mut lines = BufReader::new(server_end);
            lines.read_line(&mut hello).await.unwrap();
            assert!(hello.contains("initialize"), "{hello}");
            cancel.cancel();
            lines
        };
        let started = tokio::time::Instant::now();
        let (outcome, _server_end) = tokio::join!(
            client.invoke(&server, &reference, serde_json::json!({}), &cancel),
            cancel_after_hello
        );
        assert_eq!(outcome.unwrap_err(), Fault::Cancelled);
        assert!(started.elapsed() < CONNECT_TIMEOUT / 2);
    }

    #[tokio::test]
    async fn pre_cancelled_invoke_never_reaches_server() {
        let (client, handle, fake_task) = client_and_fake(FakeMcpServerConfig::default());
        let server = duplex_server("github");
        let reference = McpToolRef::new("github", "get_issue");
        let cancel = CancelToken::new();
        cancel.cancel();
        let error = client
            .invoke(&server, &reference, serde_json::json!({"id": 1}), &cancel)
            .await
            .unwrap_err();
        assert_eq!(error, Fault::Cancelled);
        assert_eq!(handle.call_count(), 0);
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    #[tokio::test]
    async fn cancellation_while_in_flight_notifies_server() {
        let mut config = FakeMcpServerConfig::default();
        config.gate_calls = true;
        let (client, handle, fake_task) = client_and_fake(config);
        let client = Arc::new(client);
        let server = duplex_server("github");
        let reference = McpToolRef::new("github", "get_issue");
        let cancel = Arc::new(CancelToken::new());

        let running = {
            let client = Arc::clone(&client);
            let cancel = Arc::clone(&cancel);
            tokio::spawn(async move {
                client
                    .invoke(&server, &reference, serde_json::json!({"id": 7}), &cancel)
                    .await
            })
        };
        assert!(
            handle.wait_for_calls(1, Duration::from_secs(5)).await,
            "fake server never saw the gated call"
        );
        cancel.cancel();
        let outcome = tokio::time::timeout(Duration::from_secs(5), running)
            .await
            .expect("invoke did not settle after cancellation")
            .expect("invoke task panicked");
        assert_eq!(outcome.unwrap_err(), Fault::Cancelled);
        assert!(
            handle.wait_for_cancelled(Duration::from_secs(5)).await,
            "server never received notifications/cancelled"
        );
        handle.release_calls();
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    #[tokio::test]
    async fn dropping_in_flight_invoke_notifies_server() {
        let mut config = FakeMcpServerConfig::default();
        config.gate_calls = true;
        let (client, handle, fake_task) = client_and_fake(config);
        let client = Arc::new(client);
        let server = duplex_server("github");
        let reference = McpToolRef::new("github", "get_issue");
        let cancel = Arc::new(CancelToken::new());

        let running = {
            let client = Arc::clone(&client);
            let cancel = Arc::clone(&cancel);
            tokio::spawn(async move {
                client
                    .invoke(&server, &reference, serde_json::json!({"id": 8}), &cancel)
                    .await
            })
        };
        assert!(
            handle.wait_for_calls(1, Duration::from_secs(5)).await,
            "fake server never saw the gated call"
        );
        // Abandon the call entirely: dropping the future must
        // still tell the server via rmcp's abandoned-request
        // guard.
        running.abort();
        assert!(
            handle.wait_for_cancelled(Duration::from_secs(5)).await,
            "server never received notifications/cancelled after drop"
        );
        handle.release_calls();
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    /// Two concurrent calls on one server must both reach the
    /// server while gated (no slot lock is held across a
    /// request) and then settle independently.
    #[tokio::test]
    async fn concurrent_calls_on_same_server_settle_independently() {
        let mut config = FakeMcpServerConfig::default();
        config.gate_calls = true;
        let (client, handle, fake_task) = client_and_fake(config);
        let client = Arc::new(client);
        let server = Arc::new(duplex_server("github"));
        let reference = Arc::new(McpToolRef::new("github", "get_issue"));

        let mut calls = Vec::new();
        for id in [1u64, 2] {
            let client = Arc::clone(&client);
            let server = Arc::clone(&server);
            let reference = Arc::clone(&reference);
            calls.push(tokio::spawn(async move {
                let cancel = CancelToken::new();
                client
                    .invoke(&server, &reference, serde_json::json!({"id": id}), &cancel)
                    .await
            }));
        }
        assert!(
            handle.wait_for_calls(2, Duration::from_secs(5)).await,
            "second concurrent call never reached the server (slot lock held across a request?)"
        );
        handle.release_calls();
        let mut texts = Vec::new();
        for call in calls {
            texts.push(call.await.unwrap().unwrap());
        }
        assert!(texts[0].contains("\"id\":1"), "unexpected: {texts:?}");
        assert!(texts[1].contains("\"id\":2"), "unexpected: {texts:?}");
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    #[tokio::test]
    async fn duplex_end_is_consumed_after_close() {
        let (client, _handle, fake_task) = client_and_fake(FakeMcpServerConfig::default());
        let server = duplex_server("github");
        assert!(client.discover(&server).await.is_ok());
        client.close().await;
        // A duplex pair cannot be reconnected: the client end was
        // consumed by the first connection.
        let error = client.discover(&server).await.unwrap_err();
        assert_invalid(&error, "with_duplex");
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    #[tokio::test]
    async fn missing_stdio_command_is_a_connection_error() {
        let client = NativeMcpClient::new();
        let server = McpServerConfig {
            name: "ghost".to_string(),
            transport: McpTransport::Stdio {
                command: "/nonexistent/mote-mcp-no-such-server-xyz".to_string(),
                args: Vec::new(),
            },
        };
        let error = client.discover(&server).await.unwrap_err();
        assert_invalid(&error, "failed to start");
    }

    /// A minimal stdio MCP fake in POSIX sh (no interpreter
    /// beyond `/bin/sh` + `sed`, so CI needs no Python). It
    /// answers `initialize`/`tools/list`/`tools/call` on stdio
    /// and appends each raw `tools/call` request line to the
    /// record file given as `$1`, so the test can verify what
    /// the real child-process transport sent.
    const SHELL_FAKE: &str = r#"#!/bin/sh
record=$1
while IFS= read -r line; do
    case $line in
        *notifications/initialized*) continue ;;
    esac
    head=$(printf %s "$line" | sed 's/"arguments".*//')
    mid=$(printf %s "$head" | sed -n 's/.*"id"\s*:\s*\([0-9][0-9]*\).*/\1/p')
    [ -n "$mid" ] || continue
    case $line in
        *initialize*)
            version=$(printf %s "$line" | sed -n 's/.*"protocolVersion"\s*:\s*"\([^"]*\)".*/\1/p')
            [ -n "$version" ] || version="2025-11-25"
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"%s","capabilities":{"tools":{}},"serverInfo":{"name":"sh-fake","version":"0.1.0"}}}\n' "$mid" "$version"
            ;;
        *ping*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$mid"
            ;;
        *tools/list*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"get_issue","description":"Look up an issue by number.","inputSchema":{"type":"object","properties":{"id":{"type":"integer"}},"required":["id"]}}]}}\n' "$mid"
            ;;
        *tools/call*)
            printf '%s\n' "$line" >> "$record"
            if [ "$2" = crash-once ] && [ ! -f "$record.crashed" ]; then
                : > "$record.crashed"
                exit 1
            fi
            argid=$(printf %s "$line" | sed -n 's/.*"arguments"[^}]*"id"\s*:\s*\([0-9][0-9]*\).*/\1/p')
            [ -n "$argid" ] || argid=0
            printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"issue %s"}],"isError":false}}\n' "$mid" "$argid"
            ;;
        *)
            printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"method not found"}}\n' "$mid"
            ;;
    esac
done
"#;

    #[tokio::test]
    async fn stdio_child_process_discover_and_invoke() {
        let dir = tempfile::tempdir().expect("tempdir");
        let script = dir.path().join("fake_mcp.sh");
        let record = dir.path().join("calls.jsonl");
        std::fs::write(&script, SHELL_FAKE).expect("write fake script");

        let client = NativeMcpClient::new();
        let server = McpServerConfig {
            name: "github".to_string(),
            transport: McpTransport::Stdio {
                command: "/bin/sh".to_string(),
                args: vec![
                    script.to_string_lossy().into_owned(),
                    record.to_string_lossy().into_owned(),
                ],
            },
        };

        let discovered = client.discover(&server).await.unwrap();
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].reference.original_name, "get_issue");
        assert_eq!(
            discovered[0].reference.qualified_name(),
            "github__get_issue"
        );

        let cancel = CancelToken::new();
        let text = client
            .invoke(
                &server,
                &discovered[0].reference,
                serde_json::json!({"id": 42}),
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(text, "issue 42");

        client.close().await;

        // The child process received the original tool name and
        // arguments exactly once, over real stdio.
        let recorded = std::fs::read_to_string(&record).expect("read record file");
        let lines: Vec<&str> = recorded
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        assert_eq!(lines.len(), 1, "recorded calls: {recorded}");
        let call: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(call["params"]["name"], "get_issue");
        assert_eq!(call["params"]["arguments"], serde_json::json!({"id": 42}));
    }

    /// The crashed call may have taken effect, so it fails once and is not
    /// repeated. The next call starts a fresh server.
    #[tokio::test]
    async fn crashed_stdio_server_fails_that_call_and_is_restarted_for_the_next() {
        let dir = tempfile::tempdir().expect("tempdir");
        let script = dir.path().join("fake_mcp.sh");
        let record = dir.path().join("calls.jsonl");
        std::fs::write(&script, SHELL_FAKE).expect("write fake script");
        let client = NativeMcpClient::new();
        let server = McpServerConfig {
            name: "github".to_string(),
            transport: McpTransport::Stdio {
                command: "/bin/sh".to_string(),
                args: vec![
                    script.to_string_lossy().into_owned(),
                    record.to_string_lossy().into_owned(),
                    "crash-once".to_string(),
                ],
            },
        };
        let reference = McpToolRef::new("github", "get_issue");
        let cancel = CancelToken::new();
        let recorded = || std::fs::read_to_string(&record).unwrap().lines().count();

        let error = client
            .invoke(&server, &reference, serde_json::json!({"id": 1}), &cancel)
            .await
            .unwrap_err();
        assert_invalid(&error, "tools/call");
        assert_eq!(recorded(), 1, "a crashed call is never repeated");

        let text = client
            .invoke(&server, &reference, serde_json::json!({"id": 2}), &cancel)
            .await
            .unwrap();
        assert_eq!(text, "issue 2");
        assert_eq!(recorded(), 2);
        client.close().await;
    }
}
