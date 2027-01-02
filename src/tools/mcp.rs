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
//! (enforced by the registry in `src/tools/mod.rs`, before this module
//! is ever reached — a denied/filtered call produces zero server
//! invocations).
//!
//! Transport ([`NativeMcpClient`], rmcp 3.16): servers are local child
//! processes over stdio ([`McpTransport::Stdio`], rmcp's
//! `TokioChildProcess`) or remote ones over streamable HTTP
//! ([`McpTransport::Http`]); unit tests use
//! an in-process duplex (`tokio::io::duplex` +
//! [`McpTransport::LocalDuplex`]) driven by the reusable raw
//! JSON-RPC fake in `tests/support/mcp.rs` — never a hosted
//! service and never ambient network. Connections are cached per server name
//! (a stdio server is spawned once and reused until [`NativeMcpClient::close`], a
//! transport failure evicts it, or the client is dropped, which
//! cancels the rmcp service and kills the child). Call [`NativeMcpClient::close`]
//! to await cleanup instead of relying on drop.

pub mod config;
pub mod hub;
pub mod oauth;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{HeaderName, HeaderValue};
use rmcp::RoleClient;
use rmcp::model::{
    CallToolRequest, CallToolRequestParams, CallToolResult, ClientNotification, ClientRequest,
    ContentBlock, CustomNotification, RequestId, ResourceContents, ServerResult,
};
use rmcp::service::{Peer, PeerRequestOptions, RunningService, ServiceError, ServiceExt};
use rmcp::transport::async_rw::AsyncRwTransport;
use rmcp::transport::auth::{AuthClient, AuthError};
use rmcp::transport::child_process::{TokioChildProcess, process_wrap::tokio::CommandWrap};
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use serde_json::Value;
use tokio::io::DuplexStream;

use crate::agent::turn_loop::CANCEL_GRACE;
use crate::contracts::{
    Availability, CancelToken, Definition, Fault, Pending, ResultOf, schema_is_valid,
};

/// Separator between server name and original tool name in a
/// qualified MCP tool name.
pub const QUALIFIER: &str = "__";

/// Environment variables and HTTP headers, which often hold tokens. `Debug`
/// shows their names only.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secrets(pub BTreeMap<String, String>);

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.0.keys()).finish()
    }
}

/// A client secret. `Debug` hides it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("\"…\"")
    }
}

/// What a server's `oauth` object sets. All of it is optional: most servers
/// need none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OAuthSettings {
    /// For a server that does not let clients register themselves.
    pub client_id: Option<String>,
    pub client_secret: Option<Secret>,
    /// For a registered client with a fixed redirect address.
    pub callback_port: Option<u16>,
    /// Empty asks for what the server advertises.
    pub scopes: Vec<String>,
}

/// How to reach one MCP server. `Stdio` spawns a local child
/// process speaking MCP over its stdin/stdout. `LocalDuplex` is
/// for in-process fakes in tests: connect it by handing one end of
/// a `tokio::io::duplex` pair to [`NativeMcpClient::with_duplex`]
/// and running a fake server on the other end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        /// Added to the environment Mote has.
        env: Secrets,
        /// `None` is the directory Mote runs in.
        cwd: Option<PathBuf>,
    },
    Http {
        url: String,
        headers: Secrets,
        oauth: OAuthSettings,
    },
    LocalDuplex,
}

/// How the model reaches a server's tools.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Exposure {
    /// Through `codemode` scripts, which look them up. They are not declared
    /// to the model, except where `codemode` is not offered.
    #[default]
    CodeMode,
    /// Declared to the model, like the built-in tools.
    Direct,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerConfig {
    pub name: String,
    pub transport: McpTransport,
    pub exposure: Exposure,
    /// What the server is for, in the user's words.
    pub description: Option<String>,
}

/// A server-qualified MCP tool identity, kept separate from its
/// advertised (qualified) name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpToolRef {
    pub server: String,
    pub original_name: String,
}

impl McpToolRef {
    /// Every MCP tool is advertised everywhere; the registry narrows it.
    pub const AVAILABILITY: Availability = Availability::Everywhere;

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
            Self::AVAILABILITY,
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
    /// The server's own words, empty when it gave none.
    pub description: String,
    pub input_schema: Value,
}

/// Why [`McpClient::invoke`] returned no text.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum InvokeError {
    /// A failure, or a cancellation before the request was sent.
    #[error("{0:?}")]
    Fault(Fault),
    /// The request was sent and then cancelled, and the server did
    /// not answer within [`CANCEL_GRACE`]. It may still have run the
    /// tool.
    #[error("the call was cancelled, and the server did not say whether it ran")]
    Unresolved,
}

impl From<Fault> for InvokeError {
    fn from(fault: Fault) -> Self {
        InvokeError::Fault(fault)
    }
}

/// The `notifications/cancelled` telling a server to stop `id`. It is
/// sent as a custom notification with the same method: rmcp fails the
/// local waiter for any typed cancellation it sends, which would
/// discard the answer the grace period is waiting for.
fn cancel_notice(id: &RequestId) -> ClientNotification {
    ClientNotification::CustomNotification(CustomNotification::new(
        "notifications/cancelled",
        Some(serde_json::json!({
            "requestId": id,
            "reason": "cancelled by the caller",
        })),
    ))
}

/// A sent request whose caller stops waiting for it: dropping it
/// armed tells the server to stop, as rmcp does for an abandoned
/// `tools/call`. Disarmed once the answer arrives or the cancel is
/// sent explicitly.
struct AbandonedCall {
    peer: Peer<RoleClient>,
    id: Option<RequestId>,
}

impl AbandonedCall {
    fn disarm(&mut self) {
        self.id = None;
    }

    /// Disarm and return the cancellation for the caller to send.
    fn cancel_now(&mut self) -> ClientNotification {
        let id = self.id.take().expect("abandoned call cancelled once");
        cancel_notice(&id)
    }
}

impl Drop for AbandonedCall {
    fn drop(&mut self) {
        // Without a runtime there is no transport left to notify.
        if let (Some(id), Ok(handle)) = (self.id.take(), tokio::runtime::Handle::try_current()) {
            let peer = self.peer.clone();
            handle.spawn(async move {
                let _ = peer.send_notification(cancel_notice(&id)).await;
            });
        }
    }
}

/// The MCP client behind the registry. `discover` connects (or
/// reuses the cached connection) and lists tools, following
/// pagination; `invoke` calls one tool by its original server-side
/// name and returns the result content as text. Implementations
/// must honour `cancel` and surface connection/server/malformed-data
/// failures as `Err(..)` — never fabricate a success. A cancel
/// before the request is sent is `Fault(Cancelled)`. After it is
/// sent, the server is told to cancel and its answer is awaited for
/// at most [`CANCEL_GRACE`]. The registry has already applied
/// availability and Lua checks under the original Mote call id by
/// the time `invoke` runs, and keeps that id on the outcome.
pub trait McpClient: Send + Sync {
    fn discover<'a>(
        &'a self,
        server: &'a McpServerConfig,
    ) -> Pending<'a, ResultOf<Vec<DiscoveredTool>>>;

    /// What a connected server says about using it, if anything.
    fn instructions<'a>(&'a self, _server: &'a McpServerConfig) -> Pending<'a, Option<String>> {
        Box::pin(async { None })
    }

    fn invoke<'a>(
        &'a self,
        server: &'a McpServerConfig,
        reference: &'a McpToolRef,
        args: Value,
        cancel: &'a CancelToken,
    ) -> Pending<'a, Result<String, InvokeError>>;

    /// Drop every connection, stopping the servers this client started.
    fn close(&self) -> Pending<'_, ()> {
        Box::pin(async {})
    }
}

/// Page cap for tool discovery: a peer that never stops returning
/// a cursor fails after this many `tools/list` pages instead of
/// looping forever. Matches rmcp's `DEFAULT_LIST_ALL_MAX_PAGES`.
const MAX_LIST_PAGES: usize = 64;

/// Default bound on the MCP `initialize` handshake and on
/// `tools/list` (all pages together), so a child that never speaks
/// the protocol fails as a connection error instead of hanging the
/// caller. Clients can use another bound via [`NativeMcpClient::with_timeout`].
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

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

fn map_service_error(server: &str, operation: &str, error: &ServiceError) -> Fault {
    match error {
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
    /// Bound on `initialize` and on `tools/list` as a whole.
    timeout: Duration,
    /// Process ids of the stdio servers spawned and not yet closed.
    /// Each is also its process group id (rmcp leads one per child).
    spawned: std::sync::Mutex<Vec<libc::pid_t>>,
    /// Where the sign-ins of HTTP servers are kept.
    tokens: Option<PathBuf>,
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
            timeout: CONNECT_TIMEOUT,
            spawned: std::sync::Mutex::new(Vec::new()),
            tokens: None,
        }
    }

    /// Use `timeout` instead of [`CONNECT_TIMEOUT`] for `initialize`
    /// and for `tools/list`.
    pub fn with_timeout(mut self, timeout: Duration) -> NativeMcpClient {
        self.timeout = timeout;
        self
    }

    /// SIGKILL every stdio server this client started and has not
    /// closed. Unlike dropping the connections, which kills from a
    /// task that may never run once the runtime is shutting down,
    /// this has taken effect when it returns. Used when startup is
    /// interrupted.
    pub fn kill_spawned(&self) {
        let pids = self
            .spawned
            .lock()
            .expect("mcp spawned lock poisoned")
            .clone();
        for pid in pids {
            // SAFETY: signalling a process group we spawned; a group
            // that has already gone yields ESRCH and nothing happens.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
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
            timeout: CONNECT_TIMEOUT,
            spawned: std::sync::Mutex::new(Vec::new()),
            tokens: None,
        }
    }

    /// Sign in to HTTP servers with the tokens saved in `directory`.
    pub fn with_tokens(mut self, directory: PathBuf) -> NativeMcpClient {
        self.tokens = Some(directory);
        self
    }

    /// Close every cached connection, waiting (bounded by
    /// `CLOSE_TIMEOUT` per connection) for rmcp cleanup —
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
        self.spawned
            .lock()
            .expect("mcp spawned lock poisoned")
            .clear();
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
            McpTransport::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                if command.is_empty() {
                    return Err(Fault::Invalid(format!(
                        "mcp server {:?} has an empty command",
                        server.name
                    )));
                }
                let (args, env, cwd) = (args.clone(), env.clone(), cwd.clone());
                let command_wrap = CommandWrap::with_new(command.as_str(), move |cmd| {
                    cmd.args(&args).envs(&env.0);
                    if let Some(cwd) = &cwd {
                        cmd.current_dir(cwd);
                    }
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
                if let Some(pid) = transport.id() {
                    self.spawned
                        .lock()
                        .expect("mcp spawned lock poisoned")
                        .push(pid as libc::pid_t);
                }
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
                serve_initialized(transport, &server.name, self.timeout).await?
            }
            McpTransport::Http { url, headers, .. } => self
                .connect_http(&server.name, url, headers)
                .await
                .map_err(|fault| readable_http_fault(fault, url))?,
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
                serve_initialized(transport, &server.name, self.timeout).await?
            }
        };
        *guard = Some(connected);
        Ok(slot)
    }

    /// Connect over HTTP, with the saved sign-in when there is one. A header
    /// the user set for authorization wins over it.
    async fn connect_http(&self, name: &str, url: &str, headers: &Secrets) -> ResultOf<Connected> {
        let invalid =
            |what: String| Fault::Invalid(format!("mcp server {name:?} failed to sign in: {what}"));
        let config = http_config(name, url, headers)?;
        let store = self
            .tokens
            .as_ref()
            .map(|directory| oauth::TokenStore::new(directory, name, url))
            .filter(|store| store.exists() && !has_authorization(headers));
        if let Some(store) = store {
            let restore = async {
                let mut manager = oauth::manager(url, store).await?;
                let restored = manager.initialize_from_store().await?;
                Ok::<_, AuthError>((manager, restored))
            };
            let (manager, restored) = tokio::time::timeout(self.timeout, restore)
                .await
                .map_err(|_| invalid("no answer from the sign-in server".to_string()))?
                .map_err(|error| invalid(error.to_string()))?;
            if restored {
                let client = AuthClient::new(http_client()?, manager);
                let transport = StreamableHttpClientTransport::with_client(client, config);
                return serve_initialized(transport, name, self.timeout).await;
            }
        }
        let transport = StreamableHttpClientTransport::with_client(http_client()?, config);
        serve_initialized(transport, name, self.timeout).await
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
        // All pages share one bound, like `initialize`. On timeout the
        // caller closes the connection, which stops the server.
        let listed = tokio::time::timeout(
            self.timeout,
            peer.list_all_tools_with_max_pages(MAX_LIST_PAGES),
        )
        .await;
        let tools = match listed {
            Ok(Ok(merged)) => merged.items,
            Ok(Err(error)) => {
                self.evict_if_closed(&server.name).await;
                return Err(map_service_error(&server.name, "tools/list", &error));
            }
            Err(_) => {
                return Err(Fault::Invalid(format!(
                    "mcp server {:?} did not list its tools within {:?}",
                    server.name, self.timeout
                )));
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
            let input_schema = tool.schema_as_json_value();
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
            discovered.push(DiscoveredTool {
                reference: McpToolRef::new(server.name.clone(), original_name),
                description: tool.description.as_deref().unwrap_or_default().to_string(),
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
    ) -> Result<String, InvokeError> {
        validate_server_name(&server.name)?;
        if reference.server != server.name {
            return Err(Fault::Invalid(format!(
                "mcp tool {:?} belongs to server {:?}, not {:?}",
                reference.qualified_name(),
                reference.server,
                server.name
            ))
            .into());
        }
        if reference.original_name.is_empty() {
            return Err(Fault::Invalid(format!(
                "mcp server {:?} tool reference has an empty original name",
                server.name
            ))
            .into());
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
                ))
                .into());
            }
        };
        // Race connecting against the token as well: cancelling
        // while queued on the slot lock or mid-handshake must
        // settle promptly (dropping the connect future releases
        // the lock and tears down the half-open transport). Nothing
        // has been sent yet, so this stays a plain cancellation.
        let slot = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Fault::Cancelled.into()),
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
                    ))
                    .into());
                }
            }
        };
        cancel.check()?;
        let params =
            CallToolRequestParams::new(reference.original_name.clone()).with_arguments(arguments);
        let handle = match peer
            .send_cancellable_request(
                ClientRequest::CallToolRequest(CallToolRequest::new(params)),
                PeerRequestOptions::no_options(),
            )
            .await
        {
            Ok(handle) => handle,
            Err(error) => {
                self.evict_if_closed(&server.name).await;
                if cancel.is_cancelled() {
                    return Err(Fault::Cancelled.into());
                }
                return Err(map_service_error(
                    &server.name,
                    &format!("tools/call {:?}", reference.original_name),
                    &error,
                )
                .into());
            }
        };
        // The request is sent from here on. Cancelling now tells the
        // server to stop and keeps waiting for its real answer, for
        // half of CANCEL_GRACE. The agent loop allows CANCEL_GRACE for
        // the whole dispatch, Code Mode parents included, so the other
        // half is left for the caller to record its own outcome.
        let mut abandoned = AbandonedCall {
            peer: peer.clone(),
            id: Some(handle.id.clone()),
        };
        let mut response = std::pin::pin!(handle.await_response());
        let answer = tokio::select! {
            biased;
            answer = &mut response => Some(answer),
            _ = cancel.cancelled() => None,
        };
        let answer = match answer {
            Some(answer) => {
                abandoned.disarm();
                answer
            }
            None => {
                let stop = abandoned.cancel_now();
                let grace = async {
                    // A failed notification means the transport is
                    // gone, so the wait below ends in that error too.
                    let _ = peer.send_notification(stop).await;
                    (&mut response).await
                };
                match tokio::time::timeout(CANCEL_GRACE / 2, grace).await {
                    Ok(answer) => answer,
                    Err(_) => return Err(InvokeError::Unresolved),
                }
            }
        };
        let result = match answer {
            Ok(ServerResult::CallToolResult(result)) => result,
            // An empty result carries no content, as an empty tool result.
            Ok(ServerResult::EmptyResult(_)) => CallToolResult::default(),
            Ok(_) => {
                return Err(Fault::Invalid(format!(
                    "mcp server {:?} returned a non-final response for tool {:?}",
                    server.name, reference.original_name
                ))
                .into());
            }
            Err(error) => {
                self.evict_if_closed(&server.name).await;
                if cancel.is_cancelled() {
                    // Cancelled after the request was sent, and no
                    // answer arrived: the tool may have run.
                    return Err(InvokeError::Unresolved);
                }
                return Err(map_service_error(
                    &server.name,
                    &format!("tools/call {:?}", reference.original_name),
                    &error,
                )
                .into());
            }
        };
        Ok(translate_call_result(&result, &reference.original_name)?)
    }
}

impl McpClient for NativeMcpClient {
    fn close(&self) -> Pending<'_, ()> {
        Box::pin(NativeMcpClient::close(self))
    }

    fn discover<'a>(
        &'a self,
        server: &'a McpServerConfig,
    ) -> Pending<'a, ResultOf<Vec<DiscoveredTool>>> {
        Box::pin(self.discover_inner(server))
    }

    fn instructions<'a>(&'a self, server: &'a McpServerConfig) -> Pending<'a, Option<String>> {
        Box::pin(async move {
            let peer = self.peer_for(server).await.ok()?;
            let instructions = peer.peer_info()?.instructions.clone()?;
            Some(instructions).filter(|text| !text.trim().is_empty())
        })
    }

    fn invoke<'a>(
        &'a self,
        server: &'a McpServerConfig,
        reference: &'a McpToolRef,
        args: Value,
        cancel: &'a CancelToken,
    ) -> Pending<'a, Result<String, InvokeError>> {
        Box::pin(self.invoke_inner(server, reference, args, cancel))
    }
}

/// Whether the user set how to authorize, so that Mote does not sign in.
pub fn has_authorization(headers: &Secrets) -> bool {
    headers
        .0
        .keys()
        .any(|name| name.eq_ignore_ascii_case("authorization"))
}

/// The transport settings that send `headers` with every request.
fn http_config(
    server_name: &str,
    url: &str,
    headers: &Secrets,
) -> ResultOf<StreamableHttpClientTransportConfig> {
    let invalid = |what: String| Fault::Invalid(format!("mcp server {server_name:?} {what}"));
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(invalid("needs a URL that starts with http or https".into()));
    }
    let mut custom = HashMap::new();
    for (name, value) in &headers.0 {
        let header = name
            .parse::<HeaderName>()
            .map_err(|_| invalid(format!("has an invalid header name {name:?}")))?;
        let value = value
            .parse::<HeaderValue>()
            .map_err(|_| invalid(format!("has an invalid value for header {name:?}")))?;
        custom.insert(header, value);
    }
    Ok(StreamableHttpClientTransportConfig::with_uri(url).custom_headers(custom))
}

/// Redirects are followed within one origin only, so a header never reaches
/// another host.
fn http_client() -> ResultOf<reqwest::Client> {
    let same_origin = reqwest::redirect::Policy::custom(|attempt| {
        let keeps_body = matches!(attempt.status().as_u16(), 307 | 308);
        let same = attempt
            .previous()
            .first()
            .is_some_and(|first| first.origin() == attempt.url().origin());
        if keeps_body && same && attempt.previous().len() <= 10 {
            attempt.follow()
        } else {
            attempt.stop()
        }
    });
    reqwest::Client::builder()
        // As rmcp's own client: reusing a connection stalls on Linux.
        .pool_max_idle_per_host(0)
        .redirect(same_origin)
        .build()
        .map_err(|error| Fault::Invalid(format!("cannot make an HTTP client: {error}")))
}

/// rmcp names its transport's Rust types in an error, and reqwest the URL,
/// which may hold a token.
fn readable_http_fault(fault: Fault, url: &str) -> Fault {
    let Fault::Invalid(message) = fault else {
        return fault;
    };
    let message = match (
        message.split_once("Send message error"),
        message.split_once("] error: "),
    ) {
        (Some((start, _)), Some((_, cause))) => {
            let cause = cause.split(", when send ").next().unwrap_or(cause);
            format!("{start}{}", cause.trim_end_matches([':', ' ']))
        }
        _ => message,
    };
    Fault::Invalid(message.replace(url, "its URL"))
}

/// Run the `()` client handler's legacy `initialize` handshake
/// over a transport, bounded by [`CONNECT_TIMEOUT`]. `()` is the
/// default rmcp [`ClientHandler`](rmcp::ClientHandler): it answers
/// server pings and needs no sampling/elicitation support.
async fn serve_initialized<T, E>(
    transport: T,
    server_name: &str,
    timeout: Duration,
) -> ResultOf<Connected>
where
    T: rmcp::transport::IntoTransport<RoleClient, E, rmcp::transport::TransportAdapterIdentity>,
    E: std::error::Error + Send + Sync + 'static,
    T: Send + 'static,
{
    match tokio::time::timeout(timeout, ().serve(transport)).await {
        Ok(Ok(connected)) => Ok(connected),
        Ok(Err(error)) => Err(Fault::Invalid(format!(
            "mcp server {server_name:?} failed to initialize: {error}"
        ))),
        Err(_) => Err(Fault::Invalid(format!(
            "mcp server {server_name:?} did not finish initializing within {timeout:?}"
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

/// Size of a base64 payload once decoded, in whole kilobytes (at
/// least 1 for any payload), for the note that replaces it.
fn decoded_kilobytes(data: &str) -> usize {
    let padding = data.len() - data.trim_end_matches('=').len();
    let bytes = (data.len() * 3 / 4).saturating_sub(padding);
    bytes.div_ceil(1024).max(1)
}

/// The note sent to the model in place of a non-text block. The
/// payload itself is never passed on.
fn omitted_note(kind: &str, mime_type: &str, data: &str) -> String {
    format!(
        "[{kind} omitted: {mime_type}, {} KB]",
        decoded_kilobytes(data)
    )
}

/// The text the model sees for each content block, in order. Text
/// is kept as it is; every other block becomes a short note.
fn content_lines(content: &[ContentBlock]) -> Vec<String> {
    content
        .iter()
        .map(|block| match block {
            ContentBlock::Text(text) => text.text.clone(),
            ContentBlock::Image(image) => omitted_note("image", &image.mime_type, &image.data),
            ContentBlock::Audio(audio) => omitted_note("audio", &audio.mime_type, &audio.data),
            ContentBlock::Resource(embedded) => match &embedded.resource {
                ResourceContents::TextResourceContents { text, .. } => text.clone(),
                ResourceContents::BlobResourceContents {
                    uri,
                    mime_type,
                    blob,
                    ..
                } => format!(
                    "[binary resource omitted: {uri}, {}, {} KB]",
                    mime_type.as_deref().unwrap_or("unknown type"),
                    decoded_kilobytes(blob)
                ),
                _ => "[unsupported resource omitted]".to_string(),
            },
            ContentBlock::ResourceLink(link) => {
                format!("[resource link: {} ({})]", link.name, link.uri)
            }
            _ => "[unsupported content omitted]".to_string(),
        })
        .collect()
}

/// The text for a result: its content lines in order. With no text
/// block at all, the structured content (as JSON) comes first, then
/// the notes. `None` when the result carries nothing.
fn result_body(result: &CallToolResult) -> Option<String> {
    let lines = content_lines(&result.content);
    let has_text = result.content.iter().any(|block| {
        matches!(
            block,
            ContentBlock::Text(_)
                | ContentBlock::Resource(rmcp::model::EmbeddedResource {
                    resource: ResourceContents::TextResourceContents { .. },
                    ..
                })
        )
    });
    let mut parts = Vec::new();
    if !has_text && let Some(structured) = &result.structured_content {
        parts.push(structured.to_string());
    }
    parts.extend(lines);
    (!parts.is_empty()).then(|| parts.join("\n"))
}

/// Translate a completed `tools/call` result into the registry's
/// text outcome (see [`result_body`]). Non-text blocks never pass
/// their base64 payload on. An `isError` result is a server-reported
/// tool failure, surfaced as `Err` carrying the same text.
fn translate_call_result(result: &CallToolResult, original_name: &str) -> ResultOf<String> {
    let body = result_body(result);
    if result.is_error == Some(true) {
        let detail = body.unwrap_or_else(|| "server reported an error with no content".to_string());
        return Err(Fault::Invalid(format!(
            "mcp tool {original_name:?} returned an error: {detail}"
        )));
    }
    Ok(body.unwrap_or_default())
}

#[cfg(test)]
#[path = "../../tests/support/mcp.rs"]
mod fake;

#[cfg(test)]
mod tests {
    use super::fake::{
        FakeCallOutcome, FakeMcpHandle, FakeMcpServer, FakeMcpServerConfig, STDIO_FAKE,
    };
    use super::*;
    use serde_json::json;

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
            exposure: Default::default(),
            description: None,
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

    fn assert_invoke_invalid(error: &InvokeError, needle: &str) {
        match error {
            InvokeError::Fault(fault) => assert_invalid(fault, needle),
            InvokeError::Unresolved => panic!("expected a fault containing {needle:?}"),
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
        assert_eq!(get_issue.description, "Look up an issue by number.");
        assert_eq!(discovered[1].description, "Edit a file on the fake server.");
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
    async fn a_servers_description_is_apart_from_its_schema() {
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
        assert_eq!(discovered[0].description, "server alpha description");
        assert!(discovered[0].input_schema.get("description").is_none());
        assert_eq!(discovered[1].description, "server beta description");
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
                    env: Default::default(),
                    cwd: None,
                },
                exposure: Default::default(),
                description: None,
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
        assert_invoke_invalid(&error, "belongs to server");

        // Non-object arguments are rejected client-side; MCP
        // tool arguments are always a JSON object.
        let own = McpToolRef::new("github", "get_issue");
        let error = client
            .invoke(&server, &own, serde_json::json!([1, 2]), &cancel)
            .await;
        assert_invoke_invalid(&error.unwrap_err(), "must be a JSON object");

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
        assert_invoke_invalid(&error, "issue not found");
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
        assert_invoke_invalid(&error, "fake rpc error");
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

    fn result_from(value: Value) -> CallToolResult {
        serde_json::from_value(value).unwrap()
    }

    /// A result with nothing but an image is a note, never base64.
    #[test]
    fn image_only_result_becomes_a_note_without_its_payload() {
        let result = result_from(json!({
            "content": [{"type": "image", "data": "aGk=", "mimeType": "image/png"}],
        }));
        let text = translate_call_result(&result, "screenshot").unwrap();
        assert_eq!(text, "[image omitted: image/png, 1 KB]");
        assert!(!text.contains("aGk="));
    }

    /// Text and non-text blocks keep their order; the notes carry the
    /// decoded size, not the payload.
    #[test]
    fn blocks_keep_their_order_and_non_text_becomes_notes() {
        let big = "A".repeat(4096 * 4 / 3); // about 4096 bytes decoded
        let result = result_from(json!({
            "content": [
                {"type": "text", "text": "before"},
                {"type": "image", "data": big, "mimeType": "image/png"},
                {"type": "text", "text": "after"},
                {"type": "audio", "data": "aGk=", "mimeType": "audio/wav"},
            ],
        }));
        let text = translate_call_result(&result, "shot").unwrap();
        assert_eq!(
            text,
            "before\n[image omitted: image/png, 4 KB]\nafter\n[audio omitted: audio/wav, 1 KB]"
        );
        assert!(!text.contains(&big));
    }

    #[test]
    fn resources_and_links_are_described_without_binary_payloads() {
        let result = result_from(json!({
            "content": [
                {"type": "resource", "resource": {
                    "uri": "file:///notes.md", "mimeType": "text/markdown", "text": "# Notes"}},
                {"type": "resource", "resource": {
                    "uri": "file:///data.bin", "blob": "aGk="}},
                {"type": "resource_link", "name": "report", "uri": "file:///report.pdf"},
            ],
        }));
        let text = translate_call_result(&result, "read").unwrap();
        assert_eq!(
            text,
            "# Notes\n[binary resource omitted: file:///data.bin, unknown type, 1 KB]\n\
             [resource link: report (file:///report.pdf)]"
        );
    }

    /// Structured content stands in only when there is no text; with
    /// no text it comes first, followed by the notes.
    #[test]
    fn structured_content_is_used_with_notes_only_when_there_is_no_text() {
        let image_only = result_from(json!({
            "content": [{"type": "image", "data": "aGk=", "mimeType": "image/png"}],
            "structuredContent": {"ok": true},
        }));
        assert_eq!(
            translate_call_result(&image_only, "shot").unwrap(),
            "{\"ok\":true}\n[image omitted: image/png, 1 KB]"
        );
        let with_text = result_from(json!({
            "content": [
                {"type": "text", "text": "done"},
                {"type": "image", "data": "aGk=", "mimeType": "image/png"},
            ],
            "structuredContent": {"ok": true},
        }));
        assert_eq!(
            translate_call_result(&with_text, "shot").unwrap(),
            "done\n[image omitted: image/png, 1 KB]"
        );
    }

    #[test]
    fn error_results_keep_the_notes() {
        let result = result_from(json!({
            "content": [
                {"type": "text", "text": "render failed"},
                {"type": "image", "data": "aGk=", "mimeType": "image/png"},
            ],
            "isError": true,
        }));
        let error = translate_call_result(&result, "shot").unwrap_err();
        assert_eq!(
            error,
            Fault::Invalid(
                "mcp tool \"shot\" returned an error: render failed\n[image omitted: image/png, 1 KB]"
                    .to_string()
            )
        );
    }

    /// The wire path: an image beside text reaches the client as a note.
    #[tokio::test]
    async fn image_beside_text_is_kept_as_a_note_over_the_wire() {
        let mut config = FakeMcpServerConfig::default();
        config.call_outcome = FakeCallOutcome::Blocks {
            content: vec![
                json!({"type": "text", "text": "chart ready"}),
                json!({"type": "image", "data": "aGk=", "mimeType": "image/png"}),
            ],
            is_error: false,
        };
        let (client, _handle, fake_task) = client_and_fake(config);
        let server = duplex_server("github");
        let reference = McpToolRef::new("github", "get_issue");
        let cancel = CancelToken::new();
        let text = client
            .invoke(&server, &reference, json!({"id": 1}), &cancel)
            .await
            .unwrap();
        assert_eq!(text, "chart ready\n[image omitted: image/png, 1 KB]");
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    /// A server that never lists its tools fails discovery within the
    /// client's bound, and the caller can then close the connection.
    #[tokio::test]
    async fn hung_tools_list_fails_within_the_bound() {
        let mut config = FakeMcpServerConfig::default();
        config.hang_list = true;
        let (client_end, fake_end) = FakeMcpServer::duplex_pair();
        let (fake, _handle) = FakeMcpServer::new(config);
        let (read, write) = tokio::io::split(fake_end);
        let fake_task = tokio::spawn(fake.run(read, write));
        let client =
            NativeMcpClient::with_duplex(client_end).with_timeout(Duration::from_millis(200));
        let server = duplex_server("slow");
        let started = std::time::Instant::now();
        let outcome = tokio::time::timeout(Duration::from_secs(5), client.discover(&server))
            .await
            .expect("discovery was not bounded");
        assert_invalid(&outcome.unwrap_err(), "did not list its tools within");
        assert!(started.elapsed() < Duration::from_secs(5));
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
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
        assert_eq!(outcome.unwrap_err(), InvokeError::Fault(Fault::Cancelled));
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
        assert_eq!(error, InvokeError::Fault(Fault::Cancelled));
        assert_eq!(handle.call_count(), 0);
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    /// After the request is sent, cancelling asks the server to stop
    /// and reports the outcome as unknown once the grace has passed.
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
        assert_eq!(outcome.unwrap_err(), InvokeError::Unresolved);
        assert!(
            handle.wait_for_cancelled(Duration::from_secs(5)).await,
            "server never received notifications/cancelled"
        );
        handle.release_calls();
        client.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), fake_task).await;
    }

    /// A server that answers after being told to cancel has its
    /// real answer recorded, not an unknown outcome.
    #[tokio::test]
    async fn late_answer_after_cancel_is_taken_within_the_grace() {
        let mut config = FakeMcpServerConfig::default();
        config.gate_calls = true;
        config.answer_after_cancel = true;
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
                    .invoke(&server, &reference, serde_json::json!({"id": 9}), &cancel)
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
        assert_eq!(outcome.unwrap(), "called get_issue with {\"id\":9}");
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
                env: Default::default(),
                cwd: None,
            },
            exposure: Default::default(),
            description: None,
        };
        let error = client.discover(&server).await.unwrap_err();
        assert_invalid(&error, "failed to start");
    }

    #[tokio::test]
    async fn stdio_child_process_discover_and_invoke() {
        let dir = tempfile::tempdir().expect("tempdir");
        let script = dir.path().join("fake_mcp.sh");
        let record = dir.path().join("calls.jsonl");
        std::fs::write(&script, STDIO_FAKE).expect("write fake script");

        let client = NativeMcpClient::new();
        let server = McpServerConfig {
            name: "github".to_string(),
            transport: McpTransport::Stdio {
                command: "/bin/sh".to_string(),
                args: vec![
                    script.to_string_lossy().into_owned(),
                    record.to_string_lossy().into_owned(),
                ],
                env: Default::default(),
                cwd: None,
            },
            exposure: Default::default(),
            description: None,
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
        std::fs::write(&script, STDIO_FAKE).expect("write fake script");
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
                env: Default::default(),
                cwd: None,
            },
            exposure: Default::default(),
            description: None,
        };
        let reference = McpToolRef::new("github", "get_issue");
        let cancel = CancelToken::new();
        let recorded = || std::fs::read_to_string(&record).unwrap().lines().count();

        let error = client
            .invoke(&server, &reference, serde_json::json!({"id": 1}), &cancel)
            .await
            .unwrap_err();
        assert_invoke_invalid(&error, "tools/call");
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
