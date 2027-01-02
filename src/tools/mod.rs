use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use serde_json::{Value, json};
use tokio::sync::watch;
use tracing::Instrument;
use tracing::field::Empty;

use crate::contracts::{
    Appender, Availability, Call, CallReport, CancelToken, Definition, DirectModel, Fault,
    Generation, HistoryView, JsonValue, Namespace, Outcome, OutcomeData, Pending, Status,
    TokenEstimator, ToolContext, ToolScope, Tools, child_call_id,
};
use crate::extensions::host::{ToolCheckRef, ToolDef, ToolFilterRef};
use crate::extensions::runtime::{CallbackKind, HostHandle, HostServices, InvokeRequest};
use crate::tools::codemode::CodeModeEngine;
use crate::tools::mcp::{
    DiscoveredTool, Exposure, InvokeError, McpClient, McpServerConfig, McpToolRef,
};

pub mod codemode;
pub mod discovery;
pub mod files;
mod head_tail;
pub mod mcp;
pub mod shell;

pub use files::NativeTools;

/// Embedder-configured tool availability and external tool
/// sources, handed to the registry at construction
/// (`LocalClient::new_with_tools`). Plain data plus
/// `Arc` clients: callers discover MCP tools themselves
/// (`McpClient::discover().await`) and pass the results in.
#[derive(Clone, Default)]
pub struct ToolOptions {
    /// Advertised-name → availability. A **restriction only**:
    /// a name is available in a scope only when both its
    /// definition's availability and this override allow that
    /// scope, so configuration can narrow but never widen.
    pub availability: std::collections::HashMap<String, Availability>,
    /// Advertised names excluded from listing and dispatch
    /// entirely (dispatch still resolves to a rejection, never
    /// a fall-through to another source).
    pub hidden: std::collections::HashSet<String>,
    /// MCP servers with their pre-discovered tools. Dispatch
    /// matches the advertised qualified name exactly against
    /// these entries; the registry never guesses a source by
    /// splitting a name.
    pub mcp_servers: McpServers,
    /// Code Mode engine. `None` installs the production
    /// default (`codemode::QuickJsEngine`); tests inject a
    /// double.
    pub codemode_engine: Option<Arc<dyn CodeModeEngine>>,
}

/// The connected MCP servers, shared by every registry. Changing them
/// changes the tools of the next step.
#[derive(Clone, Default)]
pub struct McpServers(Arc<SharedServers>);

#[derive(Default)]
struct SharedServers {
    list: RwLock<Vec<Arc<McpServerEntry>>>,
    /// Whether more servers are on the way. Sent at every change.
    connecting: watch::Sender<bool>,
}

impl McpServers {
    pub fn set(&self, servers: Vec<Arc<McpServerEntry>>, connecting: bool) {
        *self.0.list.write().unwrap() = servers;
        self.0.connecting.send_replace(connecting);
    }

    pub(crate) fn snapshot(&self) -> Vec<Arc<McpServerEntry>> {
        self.0.list.read().unwrap().clone()
    }

    /// Wait until no server is connecting.
    pub(crate) async fn settled(&self) {
        let mut connecting = self.0.connecting.subscribe();
        // The sender lives as long as `self`, so this cannot fail.
        let _ = connecting.wait_for(|connecting| !connecting).await;
    }

    /// Told of every change.
    pub(crate) fn changes(&self) -> watch::Receiver<bool> {
        self.0.connecting.subscribe()
    }
}

impl From<Vec<McpServerEntry>> for McpServers {
    fn from(servers: Vec<McpServerEntry>) -> McpServers {
        McpServers(Arc::new(SharedServers {
            list: RwLock::new(servers.into_iter().map(Arc::new).collect()),
            connecting: Default::default(),
        }))
    }
}

/// One MCP server plus the tools discovered from it.
#[derive(Clone)]
pub struct McpServerEntry {
    pub config: McpServerConfig,
    pub client: Arc<dyn McpClient>,
    pub tools: Vec<DiscoveredTool>,
    /// What the server says about using it.
    pub instructions: Option<String>,
}

/// Where a resolved tool comes from, with what running it takes. It is
/// reported to dynamic Lua filters and used for routing (never derived by
/// parsing the advertised name at dispatch).
#[derive(Clone)]
enum ToolSource {
    Native,
    /// The selected Lua definition.
    Lua(ToolDef),
    /// The server and the original server-side name, kept separate from the
    /// advertised qualified name.
    Mcp(Arc<McpServerEntry>, McpToolRef),
    CodeMode,
}

/// One entry of the registry's resolved tool index (see
/// `CheckedTools::resolved_tools`).
#[derive(Clone)]
struct ResolvedTool {
    name: String,
    description: String,
    schema: String,
    /// The definition's own availability, before configured
    /// overrides/hidden restrictions are applied.
    availability: Availability,
    source: ToolSource,
}

impl ToolSource {
    fn as_str(&self) -> &'static str {
        match self {
            ToolSource::Native => "native",
            ToolSource::Lua(_) => "lua",
            ToolSource::Mcp(..) => "mcp",
            ToolSource::CodeMode => "code_mode",
        }
    }
}

/// Metadata-only span/outcome for one tool dispatch. Dropping the dispatch
/// future before it settles records `unresolved` when its cancellation token
/// fired, else `cancelled`.
struct ToolTrace {
    span: tracing::Span,
    call_id: String,
    parent_call_id: String,
    tool: String,
    cancel: CancelToken,
    dispatched: Arc<AtomicBool>,
    started: Instant,
    done: bool,
}

impl ToolTrace {
    fn begin(call: &Call, ctx: &ToolContext, dispatched: Arc<AtomicBool>) -> ToolTrace {
        let parent_call_id = ctx.parent.clone().unwrap_or_default();
        let scope = ctx.scope.as_str();
        let span = tracing::debug_span!(
            target: "mote::tools",
            "tool",
            call_id = %call.id,
            parent_call_id = %parent_call_id,
            tool = %call.name,
            source = Empty,
            scope = scope,
            dispatched = false,
            outcome = Empty,
            elapsed_ms = Empty
        );
        ToolTrace {
            span,
            call_id: call.id.clone(),
            parent_call_id,
            tool: call.name.clone(),
            cancel: ctx.cancel.clone(),
            dispatched,
            started: Instant::now(),
            done: false,
        }
    }

    fn finish(&mut self, status: &Status) {
        if self.done {
            return;
        }
        self.emit(status.as_str());
    }

    fn emit(&mut self, label: &'static str) {
        self.done = true;
        let elapsed_ms = self.started.elapsed().as_millis() as u64;
        self.span.record("outcome", label);
        self.span.record("elapsed_ms", elapsed_ms);
        tracing::event!(
            name: "tool.finished",
            target: "mote::tools",
            parent: &self.span,
            tracing::Level::DEBUG,
            call_id = %self.call_id,
            parent_call_id = %self.parent_call_id,
            tool = %self.tool,
            outcome = label,
            elapsed_ms = elapsed_ms
        );
    }
}

impl Drop for ToolTrace {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let label = if self.dispatched.load(Ordering::SeqCst) {
            // An implementation may already have taken effect; never
            // downgrade a dropped dispatched call to a plain cancellation.
            Status::Unresolved.as_str()
        } else if self.cancel.is_cancelled() {
            Status::Cancelled.as_str()
        } else {
            "incomplete"
        };
        self.emit(label);
    }
}

/// Tool routing with independent pre-dispatch checks and plugin
/// tools. Every dispatch — top-level from the agent loop and nested
/// from a Lua callback through `mote.tools.call` — runs the exact
/// and wildcard checks for the tool name first; a rejected or failed
/// check becomes a recorded outcome and the tool never runs. Names
/// registered by plugins (`tool_defs`, export `tool.<name>`) route to
/// Lua; everything else goes to the inner (native) tools. Check and
/// plugin callbacks receive the live history view and this router as
/// their nested-call service, so nested calls are checked too and
/// carry the parent call id in their [`ToolContext`].
#[derive(Clone)]
pub struct CheckedTools {
    shared: Arc<CheckedShared>,
}

struct CheckedShared {
    inner: Arc<dyn Tools>,
    host: Option<HostHandle>,
    /// Generation and cancellation token captured when this router
    /// was built. A handle still resolves the host's *current*
    /// generation after a bump, so a router captured for a retired
    /// generation must be recognised from these captured values and
    /// refuse every dispatch — native tools included.
    generation: Option<Generation>,
    cancel: Option<CancelToken>,
    checks: Vec<ToolCheckRef>,
    /// Dynamic read-only exposure filters, run fail-closed at
    /// every scoped listing and every dispatch. Separate from
    /// `checks` (action checks): filters decide visibility and
    /// receive no tool-invocation authority.
    filters: Vec<ToolFilterRef>,
    plugin_tools: Vec<ToolDef>,
    /// `(tool name, owner)` pairs the host actually selected for
    /// `tool.<name>` roles. Only a definition whose owner matches the
    /// selection for its name is exposed or dispatched; an
    /// unselected candidate never shadows the native tool.
    selected_plugin_tools: Vec<(String, String)>,
    history: Mutex<Option<Arc<dyn HistoryView>>>,
    appender: Mutex<Option<Arc<dyn Appender>>>,
    direct_model: Option<Arc<dyn DirectModel>>,
    estimator: Arc<dyn TokenEstimator>,
    /// Sequence for Rust-assigned child call ids (`<parent>:<seq>`)
    /// minted by `invoke_child`. Scoped to this router, so ids are
    /// deterministic within a turn's checked dispatch.
    child_seq: AtomicU64,
    availability_overrides: std::collections::HashMap<String, Availability>,
    hidden: std::collections::HashSet<String>,
    mcp_servers: McpServers,
    codemode_engine: Arc<dyn CodeModeEngine>,
}

impl CheckedTools {
    pub fn new(
        inner: Arc<dyn Tools>,
        host: Option<HostHandle>,
        checks: Vec<ToolCheckRef>,
        plugin_tools: Vec<ToolDef>,
        selected_plugin_tools: Vec<(String, String)>,
    ) -> CheckedTools {
        CheckedTools::new_with_options(
            inner,
            host,
            checks,
            Vec::new(),
            plugin_tools,
            selected_plugin_tools,
            ToolOptions::default(),
        )
    }

    /// Full registry construction: action `checks`, dynamic
    /// exposure `filters`, selected plugin tools, and embedder
    /// [`ToolOptions`] (configured availability/hidden names,
    /// discovered MCP servers, Code Mode engine).
    pub fn new_with_options(
        inner: Arc<dyn Tools>,
        host: Option<HostHandle>,
        checks: Vec<ToolCheckRef>,
        filters: Vec<ToolFilterRef>,
        plugin_tools: Vec<ToolDef>,
        selected_plugin_tools: Vec<(String, String)>,
        options: ToolOptions,
    ) -> CheckedTools {
        let (generation, cancel) = host.as_ref().map(|host| host.generation_scope()).unzip();
        let codemode_engine = options
            .codemode_engine
            .unwrap_or_else(|| Arc::new(codemode::QuickJsEngine) as Arc<dyn CodeModeEngine>);
        CheckedTools {
            shared: Arc::new(CheckedShared {
                inner,
                host,
                generation,
                cancel,
                checks,
                filters,
                plugin_tools,
                selected_plugin_tools,
                history: Mutex::new(None),
                appender: Mutex::new(None),
                direct_model: None,
                estimator: Arc::new(crate::contracts::CharEstimator),
                child_seq: AtomicU64::new(1),
                availability_overrides: options.availability,
                hidden: options.hidden,
                mcp_servers: options.mcp_servers,
                codemode_engine,
            }),
        }
    }

    /// True when the router's VM generation has been retired: the
    /// context belongs to another generation, its token was
    /// cancelled by a retirement bump, or the router itself was
    /// captured for a generation the host has moved past.
    fn retired(&self, generation: Generation, cancel: &CancelToken) -> bool {
        let Some(host) = &self.shared.host else {
            return false;
        };
        cancel.is_cancelled()
            || host.generation() != generation
            || self.shared.generation != Some(generation)
            || self
                .shared
                .cancel
                .as_ref()
                .is_some_and(|token| token.is_cancelled())
    }

    pub fn with_direct_model(mut self, direct_model: Arc<dyn DirectModel>) -> CheckedTools {
        Arc::get_mut(&mut self.shared)
            .expect("direct model must be set before CheckedTools is shared")
            .direct_model = Some(direct_model);
        self
    }

    /// Set (or clear, with `None`) the history view exposed to check
    /// and plugin-tool callbacks. The headless host sets the live
    /// session view for the duration of a turn.
    pub fn set_history(&self, view: Option<Arc<dyn HistoryView>>) {
        *self.shared.history.lock().unwrap() = view;
    }

    /// Set (or clear, with `None`) the appender exposed to check and
    /// plugin-tool callbacks for the current turn.
    pub fn set_appender(&self, appender: Option<Arc<dyn Appender>>) {
        *self.shared.appender.lock().unwrap() = appender;
    }

    fn services_for(&self, ctx: &ToolContext) -> HostServices {
        let mut services = HostServices::new(
            ctx.generation,
            ctx.cancel.clone(),
            Arc::clone(&self.shared.estimator),
        );
        services.history = self.shared.history.lock().unwrap().clone();
        services.appender = self.shared.appender.lock().unwrap().clone();
        services.tools = Some(Arc::new(CheckedTools {
            shared: Arc::clone(&self.shared),
        }) as Arc<dyn Tools>);
        services.direct_model = self.shared.direct_model.clone();
        services.tool_context = Some(ctx.clone());
        services
    }

    /// Effective availability predicate: the definition's own
    /// availability AND any configured override for the name
    /// (restriction only — overrides never widen), and never
    /// for hidden names. `codemode` inside Code Mode is handled
    /// by a hard rule at listing/dispatch, on top of this.
    fn effective_allows(&self, availability: Availability, name: &str, scope: ToolScope) -> bool {
        if self.shared.hidden.contains(name) {
            return false;
        }
        if !availability.allows(scope) {
            return false;
        }
        match self.shared.availability_overrides.get(name) {
            Some(override_) => override_.allows(scope),
            None => true,
        }
    }

    /// The restricted [`Availability`] to advertise, or `None`
    /// when the tool is available in neither scope (hidden, or
    /// definition/override restrictions exclude both).
    fn effective_availability(
        &self,
        availability: Availability,
        name: &str,
    ) -> Option<Availability> {
        let outside = self.effective_allows(availability, name, ToolScope::OutsideCodeMode);
        let inside = self.effective_allows(availability, name, ToolScope::InsideCodeMode);
        match (outside, inside) {
            (true, true) => Some(Availability::Everywhere),
            (true, false) => Some(Availability::OutsideCodeModeOnly),
            (false, true) => Some(Availability::CodeModeOnly),
            (false, false) => None,
        }
    }

    /// The full resolved tool index, in advertisement order:
    /// native inner definitions, selected plugin definitions
    /// (replacing a same-name native entry, as before),
    /// discovered MCP tools (never shadowing an existing name),
    /// and the `codemode` entry (a selected Lua replacement
    /// keeps the Lua source; otherwise the engine owns the
    /// name). Source is tracked structurally — dispatch never
    /// parses or guesses from the advertised name.
    fn resolved_tools(&self) -> Vec<ResolvedTool> {
        let mut resolved: Vec<ResolvedTool> = self
            .shared
            .inner
            .definitions()
            .into_iter()
            .map(|def| ResolvedTool {
                name: def.name,
                description: def.description,
                schema: def.schema,
                availability: def.availability,
                source: ToolSource::Native,
            })
            .collect();
        // Claimed name → its position in `resolved`. The first entry
        // with a name keeps it, as a linear `find` did.
        let mut position: HashMap<String, usize> = HashMap::new();
        for (index, entry) in resolved.iter().enumerate() {
            position.entry(entry.name.clone()).or_insert(index);
        }
        for def in self.shared.plugin_tools.iter().filter(|def| {
            self.plugin_def(&def.name)
                .is_some_and(|d| d.owner == def.owner)
        }) {
            let entry = ResolvedTool {
                name: def.name.clone(),
                description: def.description.clone(),
                schema: def.schema.clone(),
                availability: def.availability,
                source: ToolSource::Lua(def.clone()),
            };
            match position.get(&entry.name).copied() {
                Some(index) => resolved[index] = entry,
                None => {
                    position.insert(entry.name.clone(), resolved.len());
                    resolved.push(entry);
                }
            }
        }
        for server in self.shared.mcp_servers.snapshot() {
            for discovered in &server.tools {
                let reference = discovered.reference.clone();
                let name = reference.qualified_name();
                if position.contains_key(&name) {
                    continue;
                }
                position.insert(name.clone(), resolved.len());
                resolved.push(ResolvedTool {
                    name,
                    description: discovered.description.clone(),
                    schema: discovered.input_schema.to_string(),
                    availability: McpToolRef::AVAILABILITY,
                    source: ToolSource::Mcp(Arc::clone(&server), reference),
                });
            }
        }
        let codemode_name = codemode::CODEMODE_TOOL_NAME;
        match position.get(codemode_name).copied() {
            Some(index) if matches!(resolved[index].source, ToolSource::Lua(_)) => {}
            Some(index) => {
                let existing = &mut resolved[index];
                existing.source = ToolSource::CodeMode;
                let def = codemode::definition();
                existing.description = def.description;
                existing.schema = def.schema;
                existing.availability = def.availability;
            }
            None => {
                let def = codemode::definition();
                resolved.push(ResolvedTool {
                    name: def.name,
                    description: def.description,
                    schema: def.schema,
                    availability: def.availability,
                    source: ToolSource::CodeMode,
                });
            }
        }
        resolved
    }

    /// The tools of `resolved` that `ctx`'s scope offers: available
    /// there, and allowed by every filter.
    async fn listed(&self, resolved: Vec<ResolvedTool>, ctx: &ToolContext) -> Vec<Definition> {
        let mut listed = Vec::new();
        for entry in resolved {
            if entry.name == codemode::CODEMODE_TOOL_NAME && ctx.scope.inside_code_mode() {
                continue;
            }
            let Some(availability) = self.effective_availability(entry.availability, &entry.name)
            else {
                continue;
            };
            if !availability.allows(ctx.scope) {
                continue;
            }
            if !self.filters_allow(&entry, ctx).await {
                continue;
            }
            listed.push(Definition {
                availability,
                name: entry.name,
                description: entry.description,
                schema: entry.schema,
            });
        }
        listed
    }

    /// Run one dynamic exposure filter for `resolved`. Read-only:
    /// the callback's services carry no tools, direct model, or
    /// appender, so a filter cannot invoke tools. Fail-closed:
    /// anything but an explicit `true` (including no host, an
    /// error, or cancellation) hides the tool.
    async fn invoke_filter(
        &self,
        filter: &ToolFilterRef,
        resolved: &ResolvedTool,
        ctx: &ToolContext,
    ) -> bool {
        let Some(host) = &self.shared.host else {
            return false;
        };
        let (server, original_name) = match &resolved.source {
            ToolSource::Mcp(server, reference) => (
                Some(server.config.name.clone()),
                Some(reference.original_name.clone()),
            ),
            ToolSource::Native | ToolSource::Lua(_) | ToolSource::CodeMode => (None, None),
        };
        let mut services = self.services_for(ctx);
        services.tools = None;
        services.direct_model = None;
        services.appender = None;
        let req = InvokeRequest::new(
            ctx.generation,
            ctx.cancel.clone(),
            filter.owner.clone(),
            filter.export.clone(),
            CallbackKind::ToolFilter,
            vec![json!({
                "name": resolved.name,
                "source": resolved.source.as_str(),
                "scope": ctx.scope.as_str(),
                "server": server,
                "original_name": original_name,
            })],
        )
        .with_services(services);
        matches!(host.invoke(req).await, Ok(JsonValue::Bool(true)))
    }

    /// True when every dynamic filter allows `resolved` under
    /// `ctx` (see [`Self::invoke_filter`]).
    async fn filters_allow(&self, resolved: &ResolvedTool, ctx: &ToolContext) -> bool {
        for filter in &self.shared.filters {
            if !self.invoke_filter(filter, resolved, ctx).await {
                return false;
            }
        }
        true
    }

    async fn invoke_check(
        &self,
        check: &ToolCheckRef,
        call: &Call,
        ctx: &ToolContext,
    ) -> Result<bool, Outcome> {
        let Some(host) = &self.shared.host else {
            return Ok(true);
        };
        let args = parse_args(&call.args);
        let req = InvokeRequest::new(
            ctx.generation,
            ctx.cancel.clone(),
            check.owner.clone(),
            check.export.clone(),
            CallbackKind::ToolCheck,
            vec![json!({
                "tool": { "id": call.id, "name": call.name, "args": args },
                "context": {
                    "call_id": ctx.call_id,
                    "generation": ctx.generation,
                    "parent": ctx.parent,
                },
            })],
        )
        .with_services(self.services_for(ctx));
        match host.invoke(req).await {
            Ok(value) => match &value {
                JsonValue::Bool(true) | JsonValue::Null => Ok(true),
                JsonValue::Bool(false) => Ok(false),
                JsonValue::String(reason) => Err(Outcome {
                    children: Vec::new(),
                    images: Vec::new(),
                    id: call.id.clone(),
                    status: Status::Rejected,
                    content: reason.clone(),
                }),
                // A field that does not exist could have been the refusal, so
                // the call does not run.
                JsonValue::Object(object) if unknown_verdict_field(object).is_some() => {
                    Err(Outcome {
                        children: Vec::new(),
                        images: Vec::new(),
                        id: call.id.clone(),
                        status: Status::Failed,
                        content: format!(
                            "tool check {}.{} returned an invalid verdict: {}",
                            check.owner,
                            check.export,
                            unknown_verdict_field(object).unwrap_or_default()
                        ),
                    })
                }
                JsonValue::Object(object)
                    if object.get("rejected").and_then(Value::as_bool) == Some(true)
                        || object.get("allowed").and_then(Value::as_bool) == Some(false)
                        || object.get("status").and_then(Value::as_str)
                            == Some(Status::Rejected.as_str()) =>
                {
                    let reason = object
                        .get("content")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            format!("rejected by tool check {}.{}", check.owner, check.export)
                        });
                    Err(Outcome {
                        children: Vec::new(),
                        images: Vec::new(),
                        id: call.id.clone(),
                        status: Status::Rejected,
                        content: reason,
                    })
                }
                JsonValue::Object(object)
                    if object.get("allowed").and_then(Value::as_bool) == Some(true)
                        || object.get("status").and_then(Value::as_str)
                            == Some(Status::Succeeded.as_str()) =>
                {
                    Ok(true)
                }
                _ => Err(Outcome {
                    children: Vec::new(),
                    images: Vec::new(),
                    id: call.id.clone(),
                    status: Status::Failed,
                    content: format!(
                        "tool check {}.{} returned an invalid verdict: {value}",
                        check.owner, check.export
                    ),
                }),
            },
            Err(Fault::Cancelled) => Err(Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id.clone(),
                status: Status::Cancelled,
                content: "cancelled".to_string(),
            }),
            Err(fault) => Err(Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id.clone(),
                status: Status::Failed,
                content: format!(
                    "tool check {}.{} failed: {fault:?}",
                    check.owner, check.export
                ),
            }),
        }
    }
}

/// What is wrong with the fields of a check's verdict.
fn unknown_verdict_field(verdict: &serde_json::Map<String, Value>) -> Option<String> {
    let known = ["rejected", "allowed", "status", "content"];
    crate::fields::only(verdict.keys().map(String::as_str), "the verdict", &known)
        .err()
        .map(|error| error.to_string())
}

fn parse_args(args: &str) -> JsonValue {
    serde_json::from_str(args).unwrap_or_else(|_| JsonValue::String(args.to_string()))
}

impl Tools for CheckedTools {
    fn ready(&self) -> Pending<'_, ()> {
        Box::pin(self.shared.mcp_servers.settled())
    }

    fn namespaces(&self) -> Vec<Namespace> {
        self.shared
            .mcp_servers
            .snapshot()
            .into_iter()
            .map(|server| Namespace {
                name: server.config.name.clone(),
                description: server.config.description.clone(),
                instructions: server.instructions.clone(),
            })
            .collect()
    }

    fn definitions(&self) -> Vec<Definition> {
        // Synchronous advertisement: resolved index with configured
        // restrictions applied, hidden/excluded names omitted.
        // Dynamic filters are async and only applied by
        // `definitions_scoped`; preparation/compaction use that.
        self.resolved_tools()
            .into_iter()
            .filter_map(|entry| {
                self.effective_availability(entry.availability, &entry.name)
                    .map(|availability| Definition {
                        availability,
                        name: entry.name,
                        description: entry.description,
                        schema: entry.schema,
                    })
            })
            .collect()
    }

    fn definitions_scoped<'a>(&'a self, ctx: &'a ToolContext) -> Pending<'a, Vec<Definition>> {
        let this = CheckedTools {
            shared: Arc::clone(&self.shared),
        };
        let ctx = ctx.clone();
        let scope = ctx.scope.as_str();
        let started = Instant::now();
        let span = tracing::debug_span!(
            target: "mote::tools",
            "tool.list",
            scope = scope,
            count = Empty,
            elapsed_ms = Empty
        );
        let span_for_future = span.clone();
        Box::pin(
            async move {
                let listed = async {
                    if this.retired(ctx.generation, &ctx.cancel) {
                        return Vec::new();
                    }
                    // Listing is a pure read with respect to tools: it
                    // must never invoke ordinary action checks (they may
                    // prompt, edit, or validate arguments). Dynamic
                    // exposure filters are the separate read-only
                    // mechanism: each runs fail-closed per definition,
                    // with no tool-invocation authority, and a denied or
                    // failed verdict omits the definition.
                    if ctx.cancel.is_cancelled() {
                        return Vec::new();
                    }
                    let resolved = this.resolved_tools();
                    // A `codemode` that a plugin replaced describes itself,
                    // and looks up no tools, so every tool stays declared.
                    let engine_owns_codemode = resolved.iter().any(|entry| {
                        entry.name == codemode::CODEMODE_TOOL_NAME
                            && matches!(entry.source, ToolSource::CodeMode)
                    });
                    let through_scripts: HashSet<String> = resolved
                        .iter()
                        .filter(|entry| {
                            matches!(&entry.source, ToolSource::Mcp(server, _)
                                if server.config.exposure == Exposure::CodeMode)
                        })
                        .map(|entry| entry.name.clone())
                        .collect();
                    let mut listed = this.listed(resolved, &ctx).await;
                    let codemode_listed = listed
                        .iter()
                        .any(|def| def.name == codemode::CODEMODE_TOOL_NAME);
                    if !ctx.scope.inside_code_mode() && engine_owns_codemode && codemode_listed {
                        let inside = ToolContext {
                            scope: ToolScope::InsideCodeMode,
                            ..ctx.clone()
                        };
                        let mut script_only = this.listed(this.resolved_tools(), &inside).await;
                        // A tool that scripts cannot call stays declared.
                        let in_scripts: HashSet<&str> =
                            script_only.iter().map(|tool| tool.name.as_str()).collect();
                        listed.retain(|def| {
                            !through_scripts.contains(&def.name)
                                || !in_scripts.contains(def.name.as_str())
                        });
                        let declared: HashSet<&str> =
                            listed.iter().map(|def| def.name.as_str()).collect();
                        script_only.retain(|tool| !declared.contains(tool.name.as_str()));
                        if let Some(section) = discovery::section(&script_only, &this.namespaces())
                            && let Some(codemode) = listed
                                .iter_mut()
                                .find(|def| def.name == codemode::CODEMODE_TOOL_NAME)
                        {
                            codemode.description.push_str("\n\n");
                            codemode.description.push_str(&section);
                        }
                    }
                    listed
                }
                .instrument(span_for_future.clone())
                .await;
                let count = listed.len();
                let elapsed_ms = started.elapsed().as_millis() as u64;
                span_for_future.record("count", count);
                span_for_future.record("elapsed_ms", elapsed_ms);
                tracing::event!(
                    name: "tool.list.finished",
                    target: "mote::tools",
                    parent: &span_for_future,
                    tracing::Level::DEBUG,
                    scope = scope,
                    count = count,
                    elapsed_ms = elapsed_ms
                );
                listed
            }
            .instrument(span),
        )
    }

    fn invoke_child(
        &self,
        parent: ToolContext,
        name: String,
        args: String,
    ) -> Pending<'_, Outcome> {
        let seq = self.shared.child_seq.fetch_add(1, Ordering::SeqCst);
        let call_id = child_call_id(&parent.call_id, seq);
        let ctx = parent.child_context(call_id.clone());
        self.run_ctx(
            Call {
                id: call_id,
                name,
                args,
            },
            ctx,
        )
    }

    fn run(&self, call: Call) -> Pending<'_, Outcome> {
        // Dispatch under the generation captured at construction,
        // never the host's current one: after a retirement bump a
        // stale handle resolves the *new* generation and would
        // otherwise look fresh. `run_ctx` refuses retired contexts
        // before any check or tool runs.
        let generation = self.shared.generation.unwrap_or(0);
        let cancel = self.shared.cancel.clone().unwrap_or_default();
        let ctx = ToolContext {
            scope: crate::contracts::ToolScope::OutsideCodeMode,
            call_id: call.id.clone(),
            generation,
            cancel,
            parent: None,
            report: None,
        };
        self.run_ctx(call, ctx)
    }

    fn run_ctx(&self, call: Call, ctx: ToolContext) -> Pending<'_, Outcome> {
        let this = CheckedTools {
            shared: Arc::clone(&self.shared),
        };
        let reporter = ctx.report.clone();
        let report = move |report: CallReport| {
            if let Some(reporter) = &reporter {
                reporter(report);
            }
        };
        let dispatched = Arc::new(AtomicBool::new(false));
        let mut trace = ToolTrace::begin(&call, &ctx, Arc::clone(&dispatched));
        let span = trace.span.clone();
        Box::pin(
            async move {
                // Nested calls report provisional then settled activity
                // to the active turn; top-level calls are already named
                // by the accepted assistant entry, so only their settled
                // outcome is reported.
                let parent = ctx.parent.clone();
                if parent.is_some() {
                    report(CallReport::Provisional {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        parent: parent.clone(),
                        preview: String::new(),
                    });
                }
                let dispatch_span = trace.span.clone();
                let outcome = this
                    .dispatch_checked(call, ctx, &dispatch_span, &dispatched)
                    .await;
                trace.finish(&outcome.status);
                report(CallReport::Settled {
                    outcome: outcome.clone(),
                    parent,
                });
                outcome
            }
            .instrument(span),
        )
    }

    fn context_for(&self, call_id: &str, cancel: CancelToken) -> ToolContext {
        // Link the turn token with the host retirement token so one
        // cancellation signal reaches this dispatch and every nested
        // callback below it, while retirement is still honoured.
        let linked = match &self.shared.cancel {
            Some(host_token) => CancelToken::linked([host_token.clone(), cancel]),
            None => cancel,
        };
        ToolContext {
            scope: crate::contracts::ToolScope::OutsideCodeMode,
            call_id: call_id.to_string(),
            generation: self.shared.generation.unwrap_or(0),
            cancel: linked,
            parent: None,
            report: None,
        }
    }
}

impl CheckedTools {
    async fn dispatch_checked(
        &self,
        mut call: Call,
        mut ctx: ToolContext,
        span: &tracing::Span,
        dispatched: &AtomicBool,
    ) -> Outcome {
        // A retired generation (top-level stale handle or a nested
        // call from a stale callback) refuses before any check runs
        // and before native or plugin dispatch.
        if self.retired(ctx.generation, &ctx.cancel) || ctx.cancel.is_cancelled() {
            return Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id.clone(),
                status: Status::Cancelled,
                content: "cancelled".to_string(),
            };
        }
        // Resolve source structurally from registry index. Unknown
        // names are refused; dispatch never guesses by splitting name.
        let resolved = match self
            .resolved_tools()
            .into_iter()
            .find(|e| e.name == call.name)
        {
            Some(entry) => entry,
            None => {
                span.record("source", "unknown");
                return Outcome {
                    children: Vec::new(),
                    images: Vec::new(),
                    id: call.id.clone(),
                    status: Status::Rejected,
                    content: format!("unknown tool `{}`", call.name),
                };
            }
        };
        span.record("source", resolved.source.as_str());
        // Hard rule: codemode never available inside Code Mode, any source.
        if call.name == codemode::CODEMODE_TOOL_NAME && ctx.scope.inside_code_mode() {
            return Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id.clone(),
                status: Status::Rejected,
                content: "tool `codemode` is not available inside code mode".to_string(),
            };
        }
        // Availability recheck (definition AND configured restriction, never hidden).
        if !self.effective_allows(resolved.availability, &call.name, ctx.scope) {
            let where_ = if ctx.scope.inside_code_mode() {
                "inside code mode"
            } else {
                "outside code mode"
            };
            return Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id.clone(),
                status: Status::Rejected,
                content: format!("tool `{}` is not available {where_}", call.name),
            };
        }
        // Validate args BEFORE filters/checks/work — including
        // `{}` schemas, so malformed JSON is rejected. The one
        // exception is the existing Lua nil convention: an empty
        // args text (host `mote.tools.call(name)` with no args)
        // means `{}`, for validation and for every later consumer.
        if call.args.trim().is_empty() {
            call.args = "{}".to_string();
        }
        if !resolved.schema.trim().is_empty()
            && let Err(error) =
                crate::contracts::validate_against_schema(&resolved.schema, &call.args)
        {
            return Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id.clone(),
                status: Status::Rejected,
                content: format!("{error:#}"),
            };
        }
        // Dynamic filters rechecked at dispatch; denial runs no check/tool.
        if !self.filters_allow(&resolved, &ctx).await {
            if self.retired(ctx.generation, &ctx.cancel) || ctx.cancel.is_cancelled() {
                return Outcome {
                    children: Vec::new(),
                    images: Vec::new(),
                    id: call.id.clone(),
                    status: Status::Cancelled,
                    content: "cancelled".to_string(),
                };
            }
            return Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id.clone(),
                status: Status::Rejected,
                content: format!("tool `{}` is not currently available", call.name),
            };
        }
        // The codemode tool's own descendants (engine children,
        // a Lua replacement's nested calls, and the checks for
        // this call) run inside Code Mode — but only after the
        // filters above have seen the caller's scope, exactly as
        // scoped listing presents it, so listing and dispatch
        // agree. (Already rejected above when the call itself
        // came from inside Code Mode.)
        if call.name == codemode::CODEMODE_TOOL_NAME {
            ctx.scope = ToolScope::InsideCodeMode;
        }
        // Independent checks first: exact-name checks in registration
        // order, then wildcard checks.
        let mut refs: Vec<&ToolCheckRef> = self
            .shared
            .checks
            .iter()
            .filter(|check| check.tool == call.name)
            .collect();
        refs.extend(self.shared.checks.iter().filter(|check| check.tool == "*"));
        for check in refs {
            match self.invoke_check(check, &call, &ctx).await {
                Ok(true) => {}
                Ok(false) => {
                    return Outcome {
                        children: Vec::new(),
                        images: Vec::new(),
                        id: call.id.clone(),
                        status: Status::Rejected,
                        content: format!("rejected by tool check {}.{}", check.owner, check.export),
                    };
                }
                Err(outcome) => return outcome,
            }
        }

        // Re-check after the checks: retirement may have landed while
        // a check callback was running.
        if self.retired(ctx.generation, &ctx.cancel) {
            return Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id.clone(),
                status: Status::Cancelled,
                content: "cancelled".to_string(),
            };
        }
        // From here the selected implementation may take effect. A dropped
        // future beyond this point is unresolved, never simply cancelled.
        dispatched.store(true, Ordering::SeqCst);
        span.record("dispatched", true);
        // Route by the structurally resolved source.
        match resolved.source {
            ToolSource::Lua(def) => self.run_plugin_tool(&def, &call, &ctx).await,
            ToolSource::Mcp(entry, reference) => {
                self.run_mcp_tool(&entry, &reference, &call, &ctx).await
            }
            ToolSource::CodeMode => {
                let tools: Arc<dyn Tools> = Arc::new(CheckedTools {
                    shared: Arc::clone(&self.shared),
                });
                codemode::execute(self.shared.codemode_engine.as_ref(), tools, &ctx, &call).await
            }
            ToolSource::Native => self.shared.inner.run_ctx(call, ctx).await,
        }
    }

    /// Invoke one MCP tool on its server under the original
    /// server-side name. The registry has already applied
    /// availability, schema validation, filters, and action
    /// checks under this call's original id; server failures
    /// surface as `Failed`, never fabricated success.
    async fn run_mcp_tool(
        &self,
        entry: &McpServerEntry,
        reference: &McpToolRef,
        call: &Call,
        ctx: &ToolContext,
    ) -> Outcome {
        let args: Value = serde_json::from_str(&call.args).unwrap_or(Value::Null);
        match entry
            .client
            .invoke(&entry.config, reference, args, &ctx.cancel)
            .await
        {
            Ok(text) => Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id.clone(),
                status: Status::Succeeded,
                content: text,
            },
            Err(InvokeError::Fault(Fault::Cancelled)) => Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id.clone(),
                status: Status::Cancelled,
                content: "cancelled".to_string(),
            },
            Err(InvokeError::Unresolved) => Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id.clone(),
                status: Status::Unresolved,
                content: format!(
                    "outcome unknown: mcp tool {} was cancelled after its request was sent; the server may still have carried it out",
                    call.name
                ),
            },
            Err(InvokeError::Fault(fault)) => Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id.clone(),
                status: Status::Failed,
                content: format!("mcp tool {} failed: {fault:?}", call.name),
            },
        }
    }

    fn plugin_def(&self, name: &str) -> Option<&ToolDef> {
        let selected_owner = self
            .shared
            .selected_plugin_tools
            .iter()
            .find(|(tool, _)| tool == name)
            .map(|(_, owner)| owner);
        self.shared
            .plugin_tools
            .iter()
            .find(|def| def.name == name && Some(&def.owner) == selected_owner)
    }

    /// True when the VM generation a context belongs to has been
    /// retired (host moved past it, or its retirement token fired),
    /// regardless of any turn-level cancellation linked into `ctx`.
    fn vm_retired(&self, generation: Generation) -> bool {
        let Some(host) = &self.shared.host else {
            return false;
        };
        host.generation() != generation
            || self.shared.generation != Some(generation)
            || self
                .shared
                .cancel
                .as_ref()
                .is_some_and(|token| token.is_cancelled())
    }

    async fn run_plugin_tool(&self, def: &ToolDef, call: &Call, ctx: &ToolContext) -> Outcome {
        let Some(host) = &self.shared.host else {
            return Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id.clone(),
                status: Status::Failed,
                content: format!("plugin tool {} has no host", call.name),
            };
        };
        let req = InvokeRequest::new(
            ctx.generation,
            ctx.cancel.clone(),
            def.owner.clone(),
            format!("tool.{}", def.name),
            CallbackKind::Tool,
            vec![json!({
                "id": call.id,
                "name": call.name,
                "args": parse_args(&call.args),
                "context": {
                    "call_id": ctx.call_id,
                    "generation": ctx.generation,
                    "parent": ctx.parent,
                },
            })],
        )
        .with_services(self.services_for(ctx));
        match host.invoke(req).await {
            Ok(JsonValue::String(text)) => Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id.clone(),
                status: Status::Succeeded,
                content: text,
            },
            Ok(value) => match serde_json::from_value::<OutcomeData>(value.clone()) {
                Ok(data) => Outcome {
                    children: Vec::new(),
                    images: data.images,
                    id: call.id.clone(),
                    status: data.status,
                    content: data.content,
                },
                Err(_) => Outcome {
                    children: Vec::new(),
                    images: Vec::new(),
                    id: call.id.clone(),
                    status: Status::Succeeded,
                    content: value.to_string(),
                },
            },
            Err(Fault::Cancelled) if self.vm_retired(ctx.generation) => Outcome {
                children: Vec::new(),
                images: Vec::new(),
                // Stale VM generation: the callback belonged to a
                // retired generation, so its cancellation is a plain
                // cancellation, as for any refused stale dispatch.
                id: call.id.clone(),
                status: Status::Cancelled,
                content: "cancelled".to_string(),
            },
            Err(Fault::Cancelled) => Outcome {
                children: Vec::new(),
                images: Vec::new(),
                // The callback was in flight when cancellation landed
                // (the turn token). It may already have taken effect;
                // never report it as simply cancelled or rolled back.
                id: call.id.clone(),
                status: Status::Unresolved,
                content: "outcome unknown: plugin tool cancelled in flight; the operation may have taken effect".to_string(),
            },
            Err(fault) => Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id.clone(),
                status: Status::Failed,
                content: format!("plugin tool {} failed: {fault:?}", call.name),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::CallReporter;
    use tempfile::tempdir;

    fn call(id: &str, name: &str, args: &Value) -> Call {
        Call {
            id: id.to_string(),
            name: name.to_string(),
            args: args.to_string(),
        }
    }

    /// Owner that answers every invoke with one preset verdict.
    struct VerdictOwner(JsonValue);

    impl crate::extensions::runtime::VmOwner for VerdictOwner {
        fn invoke(
            &mut self,
            _req: InvokeRequest,
        ) -> Pending<'static, crate::contracts::ResultOf<JsonValue>> {
            let verdict = self.0.clone();
            Box::pin(async move { Ok(verdict) })
        }
    }

    fn checked_native(
        dir: &tempfile::TempDir,
        host: Option<HostHandle>,
        checks: Vec<ToolCheckRef>,
    ) -> CheckedTools {
        CheckedTools::new(
            Arc::new(NativeTools::new(dir.path().to_path_buf())) as Arc<dyn Tools>,
            host,
            checks,
            vec![],
            vec![],
        )
    }

    #[tokio::test]
    async fn retired_router_refuses_top_level_and_nested_dispatch() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("README.md"), "alpha\n").unwrap();
        let host = crate::extensions::runtime::spawn_owner(VerdictOwner(JsonValue::Null));
        let tools = checked_native(&dir, Some(host.clone()), vec![]);

        let read = tools
            .run(call("r1", "read", &json!({"path": "README.md"})))
            .await;
        assert_eq!(read.status, Status::Succeeded);
        assert_eq!(read.content, "alpha\n");

        let stale_generation = host.generation();
        let stale_cancel = host.cancel_token();
        host.bump_generation();

        // A stale top-level handle resolves the host's new
        // generation, but the router captured the retired one: the
        // native edit must not run.
        let edit = tools
            .run(call(
                "e1",
                "edit",
                &json!({"path": "README.md", "old": "alpha", "new": "omega"}),
            ))
            .await;
        assert_eq!(edit.status, Status::Cancelled);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("README.md")).unwrap(),
            "alpha\n"
        );

        // A nested call from a stale callback (old generation and
        // token) is refused the same way, before any dispatch.
        let ctx = ToolContext {
            scope: crate::contracts::ToolScope::OutsideCodeMode,
            call_id: "nested".to_string(),
            generation: stale_generation,
            cancel: stale_cancel,
            parent: None,
            report: None,
        };
        let nested = tools
            .run_ctx(
                call(
                    "e2",
                    "edit",
                    &json!({"path": "README.md", "old": "alpha", "new": "omega"}),
                ),
                ctx,
            )
            .await;
        assert_eq!(nested.status, Status::Cancelled);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("README.md")).unwrap(),
            "alpha\n"
        );
    }

    #[tokio::test]
    async fn tool_check_rejection_message_is_preserved() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("secret.txt"), "shh\n").unwrap();
        for verdict in [
            json!("blocked: secret.txt"),
            json!({"rejected": true, "content": "blocked: secret.txt"}),
        ] {
            let host = crate::extensions::runtime::spawn_owner(VerdictOwner(verdict));
            let tools = checked_native(
                &dir,
                Some(host),
                vec![ToolCheckRef {
                    owner: "./guard.lua".to_string(),
                    tool: "read".to_string(),
                    export: "check_tool".to_string(),
                }],
            );
            let outcome = tools
                .run(call("c3", "read", &json!({"path": "secret.txt"})))
                .await;
            assert_eq!(outcome.status, Status::Rejected);
            assert_eq!(outcome.content, "blocked: secret.txt");
        }
        assert_eq!(
            std::fs::read_to_string(dir.path().join("secret.txt")).unwrap(),
            "shh\n"
        );
    }

    /// Owner whose plugin callback always reports cancellation, as a
    /// callback interrupted mid-flight by the turn token does.
    struct CancelledOwner;

    impl crate::extensions::runtime::VmOwner for CancelledOwner {
        fn invoke(
            &mut self,
            _req: InvokeRequest,
        ) -> Pending<'static, crate::contracts::ResultOf<JsonValue>> {
            Box::pin(async move { Err(Fault::Cancelled) })
        }
    }

    #[tokio::test]
    async fn plugin_cancelled_in_flight_is_unresolved_not_cancelled() {
        let dir = tempdir().unwrap();
        let host = crate::extensions::runtime::spawn_owner(CancelledOwner);
        let tools = CheckedTools::new(
            Arc::new(NativeTools::new(dir.path().to_path_buf())) as Arc<dyn Tools>,
            Some(host.clone()),
            vec![],
            vec![ToolDef {
                description: String::new(),
                owner: "plug".to_string(),
                name: "write".to_string(),
                schema: "{}".to_string(),
                availability: crate::contracts::Availability::Everywhere,
            }],
            vec![("write".to_string(), "plug".to_string())],
        );

        // In-flight cancellation in the current generation: the
        // callback may have taken effect, so the outcome is
        // unresolved rather than cancelled.
        let outcome = tools
            .run(call("w1", "write", &json!({"path": "x.txt"})))
            .await;
        assert_eq!(
            outcome.status,
            Status::Unresolved,
            "content: {} (host generation {})",
            outcome.content,
            host.generation()
        );
        assert!(
            outcome.content.contains("may have taken effect"),
            "{}",
            outcome.content
        );

        // A retired generation is refused before dispatch as a plain
        // cancellation, exactly as stale native dispatches are.
        host.bump_generation();
        let stale = tools
            .run(call("w2", "write", &json!({"path": "x.txt"})))
            .await;
        assert_eq!(stale.status, Status::Cancelled);
    }

    /// A reporter, and what it has been told.
    fn collector() -> (CallReporter, Arc<Mutex<Vec<CallReport>>>) {
        let reports = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&reports);
        let reporter: CallReporter = Arc::new(move |report| kept.lock().unwrap().push(report));
        (reporter, reports)
    }

    #[tokio::test]
    async fn nested_call_reports_provisional_and_settled_to_its_reporter() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("README.md"), "alpha\n").unwrap();
        let tools = checked_native(&dir, None, vec![]);
        let (reporter, reports) = collector();

        // Nested calls (parent set, as `mote.tools.call` builds them
        // through the shared services tools) report provisional then
        // settled activity to the reporter they inherit.
        let ctx = ToolContext {
            scope: crate::contracts::ToolScope::OutsideCodeMode,
            call_id: "n1".to_string(),
            generation: 0,
            cancel: CancelToken::new(),
            parent: Some("parent-1".to_string()),
            report: Some(Arc::clone(&reporter)),
        };
        let outcome = tools
            .run_ctx(call("n1", "read", &json!({"path": "README.md"})), ctx)
            .await;
        assert_eq!(outcome.status, Status::Succeeded);
        assert_eq!(
            *reports.lock().unwrap(),
            vec![
                CallReport::Provisional {
                    id: "n1".to_string(),
                    name: "read".to_string(),
                    parent: Some("parent-1".to_string()),
                    preview: String::new(),
                },
                CallReport::Settled {
                    outcome: outcome.clone(),
                    parent: Some("parent-1".to_string()),
                },
            ]
        );

        // Top-level calls report only their settled outcome.
        reports.lock().unwrap().clear();
        let top = tools
            .run_ctx(
                call("t1", "read", &json!({"path": "README.md"})),
                ToolContext {
                    report: Some(reporter),
                    ..tools.context_for("t1", CancelToken::new())
                },
            )
            .await;
        assert_eq!(top.status, Status::Succeeded);
        assert_eq!(
            *reports.lock().unwrap(),
            vec![CallReport::Settled {
                outcome: top,
                parent: None,
            }]
        );
    }

    /// Inner native tool double that streams progress to the reporter of its
    /// `run_ctx` context, capturing id/name/parent exactly like `NativeTools`
    /// does.
    struct StreamingInner;

    impl Tools for StreamingInner {
        fn definitions(&self) -> Vec<Definition> {
            vec![Definition {
                description: String::new(),
                availability: crate::contracts::Availability::Everywhere,
                name: "shell".to_string(),
                schema: "{}".to_string(),
            }]
        }

        fn run(&self, call: Call) -> Pending<'_, Outcome> {
            let ctx = ToolContext {
                scope: crate::contracts::ToolScope::OutsideCodeMode,
                call_id: call.id.clone(),
                generation: 0,
                cancel: CancelToken::new(),
                parent: None,
                report: None,
            };
            self.run_ctx(call, ctx)
        }

        fn run_ctx(&self, call: Call, ctx: ToolContext) -> Pending<'_, Outcome> {
            Box::pin(async move {
                if let Some(report) = &ctx.report {
                    for chunk in ["chunk-1", "chunk-2"] {
                        report(CallReport::Provisional {
                            id: ctx.call_id.clone(),
                            name: call.name.clone(),
                            parent: ctx.parent.clone(),
                            preview: chunk.to_string(),
                        });
                    }
                }
                Outcome {
                    children: Vec::new(),
                    images: Vec::new(),
                    id: call.id,
                    status: Status::Succeeded,
                    content: "done".to_string(),
                }
            })
        }
    }

    #[tokio::test]
    async fn streamed_native_progress_reaches_the_dispatch_reporter_as_provisional_reports() {
        let tools = CheckedTools::new(Arc::new(StreamingInner), None, vec![], vec![], vec![]);
        let (reporter, reports) = collector();

        let ctx = ToolContext {
            report: Some(reporter),
            ..tools.context_for("s1", CancelToken::new())
        };
        let outcome = tools.run_ctx(call("s1", "shell", &json!({})), ctx).await;
        assert_eq!(outcome.status, Status::Succeeded);
        assert_eq!(
            *reports.lock().unwrap(),
            vec![
                CallReport::Provisional {
                    id: "s1".to_string(),
                    name: "shell".to_string(),
                    parent: None,
                    preview: "chunk-1".to_string(),
                },
                CallReport::Provisional {
                    id: "s1".to_string(),
                    name: "shell".to_string(),
                    parent: None,
                    preview: "chunk-2".to_string(),
                },
                CallReport::Settled {
                    outcome: outcome.clone(),
                    parent: None,
                },
            ]
        );

        // A call dispatched without a reporter reaches no earlier one.
        reports.lock().unwrap().clear();
        let again = tools.run(call("s2", "shell", &json!({}))).await;
        assert_eq!(again.status, Status::Succeeded);
        assert!(reports.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn dropping_router_releases_inner_after_a_reported_call() {
        let inner: Arc<dyn Tools> = Arc::new(StreamingInner);
        let weak_inner = Arc::downgrade(&inner);
        let tools = CheckedTools::new(inner, None, vec![], vec![], vec![]);
        let ctx = ToolContext {
            report: Some(collector().0),
            ..tools.context_for("s1", CancelToken::new())
        };
        let outcome = tools.run_ctx(call("s1", "shell", &json!({})), ctx).await;
        assert_eq!(outcome.status, Status::Succeeded);
        drop(tools);
        assert!(
            weak_inner.upgrade().is_none(),
            "inner must drop with the router: a dispatch keeps nothing alive"
        );
    }

    /// Load a real Lua extension (through the host loader) whose
    /// `mote.tools.register_check` rejects one tool by name, and build the
    /// checked router over the native tools with its live checks.
    async fn checked_with_lua_check(
        dir: &tempfile::TempDir,
        tool: &str,
        reason: &str,
    ) -> (CheckedTools, crate::extensions::host::Loaded) {
        let source = format!(
            "return {{ setup = function() mote.tools.register_check(\"{tool}\", function(_call) return \"{reason}\" end) end }}"
        );
        let loaded = crate::extensions::host::load(None, vec![("guard".to_string(), source)])
            .await
            .unwrap();
        let tools = CheckedTools::new(
            Arc::new(NativeTools::new(dir.path().to_path_buf())) as Arc<dyn Tools>,
            Some(loaded.host.clone()),
            loaded.tool_checks().to_vec(),
            vec![],
            vec![],
        );
        (tools, loaded)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn real_lua_check_blocks_only_its_tool_before_any_side_effect() {
        for (blocked, args, marker) in [
            ("shell", json!({"command": "touch made.txt"}), "made.txt"),
            (
                "write",
                json!({"path": "made.txt", "content": "data"}),
                "made.txt",
            ),
        ] {
            let dir = tempdir().unwrap();
            std::fs::write(dir.path().join("seen.txt"), "ok").unwrap();
            let reason = format!("blocked: {blocked} is disabled");
            let (tools, _loaded) = checked_with_lua_check(&dir, blocked, &reason).await;
            let rejected = tools.run(call("b1", blocked, &args)).await;
            assert_eq!(rejected.status, Status::Rejected);
            assert_eq!(rejected.content, reason);
            assert!(!dir.path().join(marker).exists(), "{blocked} still ran");

            let read = tools
                .run(call("r1", "read", &json!({"path": "seen.txt"})))
                .await;
            assert_eq!(
                read.status,
                Status::Succeeded,
                "{blocked}: {}",
                read.content
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn overlapping_shell_progress_stays_attributed_per_call() {
        // Two gated shell calls overlap through one router. The
        // second is released first; its streamed chunk must carry
        // its own id/name/parent. Dropping the first (still gated)
        // must not misattribute anything or leak a stale chunk.
        let dir = tempdir().unwrap();
        let tools = Arc::new(checked_native(&dir, None, vec![]));
        let reports = Arc::new(Mutex::new(Vec::<CallReport>::new()));
        let signalled = Arc::new(tokio::sync::Notify::new());
        let reporter: CallReporter = Arc::new({
            let reports = Arc::clone(&reports);
            let signalled = Arc::clone(&signalled);
            move |report| {
                reports.lock().unwrap().push(report);
                signalled.notify_one();
            }
        });
        let spawn_gated = |id: &'static str,
                           parent: &'static str,
                           gate: &'static str,
                           text: &'static str| {
            let tools = Arc::clone(&tools);
            let reporter = Arc::clone(&reporter);
            tokio::spawn(async move {
                let ctx = ToolContext {
                    scope: crate::contracts::ToolScope::OutsideCodeMode,
                    call_id: id.to_string(),
                    generation: 0,
                    cancel: CancelToken::new(),
                    parent: Some(parent.to_string()),
                    report: Some(reporter),
                };
                tools
                    .run_ctx(
                        call(
                            id,
                            "shell",
                            &json!({"command": format!("until [ -f {gate} ]; do sleep 0.02; done; printf {text}")}),
                        ),
                        ctx,
                    )
                    .await
            })
        };
        let a = spawn_gated("a1", "pa", "gate-a", "A");
        let b = spawn_gated("b1", "pb", "gate-b", "B");
        std::fs::write(dir.path().join("gate-b"), "").unwrap();

        // Wait until B's streamed chunk arrives (synchronized on the
        // reporter, never on time).
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let seen = reports.lock().unwrap().iter().any(|report| {
                matches!(report, CallReport::Provisional { preview, .. } if preview == "B")
            });
            if seen {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "B chunk never arrived: {:?}",
                reports.lock().unwrap()
            );
            signalled.notified().await;
        }
        {
            let reports = reports.lock().unwrap();
            let streamed: Vec<_> = reports
                .iter()
                .filter_map(|report| match report {
                    CallReport::Provisional {
                        id,
                        name,
                        parent,
                        preview,
                    } if !preview.is_empty() => Some((id, name, parent, preview)),
                    _ => None,
                })
                .collect();
            assert_eq!(streamed.len(), 1, "{reports:?}");
            let (id, name, parent, preview) = streamed[0];
            assert_eq!(
                (
                    id.as_str(),
                    name.as_str(),
                    parent.as_deref(),
                    preview.as_str()
                ),
                ("b1", "shell", Some("pb"), "B")
            );
        }

        // Drop A mid-flight, then open its gate: nothing from A may
        // ever be reported, and B settles normally.
        a.abort();
        assert!(a.await.is_err());
        std::fs::write(dir.path().join("gate-a"), "").unwrap();
        let b_outcome = b.await.unwrap();
        assert_eq!(b_outcome.status, Status::Succeeded);
        let previews: Vec<String> = reports
            .lock()
            .unwrap()
            .iter()
            .filter_map(|report| match report {
                CallReport::Provisional { preview, .. } if !preview.is_empty() => {
                    Some(preview.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            previews,
            vec!["B".to_string()],
            "{:?}",
            reports.lock().unwrap()
        );
    }

    struct DispatchedCall {
        call: Call,
        parent: Option<String>,
        scope: crate::contracts::ToolScope,
    }

    /// Inner double advertising one definition per availability and
    /// recording every dispatch (call + inherited parent/scope).
    struct ScopedInner {
        dispatched: Arc<Mutex<Vec<DispatchedCall>>>,
    }

    impl Tools for ScopedInner {
        fn definitions(&self) -> Vec<Definition> {
            vec![
                Definition::new("read", "{}"),
                Definition::with_availability(
                    "codemode",
                    "{}",
                    crate::contracts::Availability::OutsideCodeModeOnly,
                ),
                Definition::with_availability(
                    "js_only",
                    "{}",
                    crate::contracts::Availability::CodeModeOnly,
                ),
            ]
        }

        fn run(&self, call: Call) -> Pending<'_, Outcome> {
            self.run_ctx(
                call,
                ToolContext {
                    scope: crate::contracts::ToolScope::OutsideCodeMode,
                    call_id: "x".to_string(),
                    generation: 0,
                    cancel: CancelToken::new(),
                    parent: None,
                    report: None,
                },
            )
        }

        fn run_ctx(&self, call: Call, ctx: ToolContext) -> Pending<'_, Outcome> {
            self.dispatched.lock().unwrap().push(DispatchedCall {
                call: call.clone(),
                parent: ctx.parent.clone(),
                scope: ctx.scope,
            });
            let id = call.id;
            Box::pin(async move {
                Outcome {
                    children: Vec::new(),
                    images: Vec::new(),
                    id,
                    status: Status::Succeeded,
                    content: "ok".to_string(),
                }
            })
        }
    }

    fn scoped_tools() -> (CheckedTools, Arc<Mutex<Vec<DispatchedCall>>>) {
        let dispatched = Arc::new(Mutex::new(Vec::new()));
        let inner = ScopedInner {
            dispatched: dispatched.clone(),
        };
        (
            CheckedTools::new(
                Arc::new(inner) as Arc<dyn Tools>,
                None,
                vec![],
                vec![],
                vec![],
            ),
            dispatched,
        )
    }

    fn ctx_for(id: &str, scope: crate::contracts::ToolScope) -> ToolContext {
        ToolContext {
            scope,
            call_id: id.to_string(),
            generation: 0,
            cancel: CancelToken::new(),
            parent: None,
            report: None,
        }
    }

    #[tokio::test]
    async fn scoped_listing_filters_by_availability() {
        use crate::contracts::ToolScope;
        let (tools, _) = scoped_tools();
        let outside = tools
            .definitions_scoped(&ctx_for("t1", ToolScope::OutsideCodeMode))
            .await
            .into_iter()
            .map(|def| def.name)
            .collect::<Vec<_>>();
        assert_eq!(outside, vec!["read", "codemode"]);
        let inside = tools
            .definitions_scoped(&ctx_for("t1", ToolScope::InsideCodeMode))
            .await
            .into_iter()
            .map(|def| def.name)
            .collect::<Vec<_>>();
        assert_eq!(inside, vec!["read", "js_only"]);
    }

    #[tokio::test]
    async fn invoke_child_assigns_ids_inherits_scope_and_reports() {
        use crate::contracts::ToolScope;
        let (tools, dispatched) = scoped_tools();
        let (reporter, reports) = collector();
        let parent = ToolContext {
            report: Some(reporter),
            ..ctx_for("p1", ToolScope::InsideCodeMode)
        };
        let first = tools
            .invoke_child(parent.clone(), "js_only".to_string(), "{}".to_string())
            .await;
        let second = tools
            .invoke_child(parent, "read".to_string(), "{}".to_string())
            .await;
        assert_eq!((first.id.as_str(), second.id.as_str()), ("p1:1", "p1:2"));
        let seen = dispatched.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].call.id, first.id);
        assert_eq!(seen[0].parent.as_deref(), Some("p1"));
        assert_eq!(seen[0].scope, ToolScope::InsideCodeMode);
        assert_eq!(seen[1].call.id, second.id);
        assert_eq!(seen[1].parent.as_deref(), Some("p1"));
        assert_eq!(seen[1].scope, ToolScope::InsideCodeMode);
        drop(seen);
        let settled: Vec<String> = reports
            .lock()
            .unwrap()
            .iter()
            .filter_map(|report| match report {
                CallReport::Settled { outcome, parent } => {
                    assert_eq!(parent.as_deref(), Some("p1"));
                    Some(outcome.id.clone())
                }
                CallReport::Provisional { .. } => None,
            })
            .collect();
        // Provisional + settled per child, through the existing path.
        assert_eq!(settled, vec!["p1:1", "p1:2"]);
        assert_eq!(
            reports
                .lock()
                .unwrap()
                .iter()
                .filter(|report| matches!(report, CallReport::Provisional { .. }))
                .count(),
            2
        );
    }

    /// Inner double whose dispatch waits on a gate the test opens,
    /// so a child can be held in flight while another is dispatched.
    struct GatedInner {
        entered: Arc<tokio::sync::Notify>,
        gate: tokio::sync::watch::Receiver<bool>,
    }

    impl Tools for GatedInner {
        fn definitions(&self) -> Vec<Definition> {
            vec![Definition::new("read", "{}")]
        }

        fn run(&self, call: Call) -> Pending<'_, Outcome> {
            self.run_ctx(
                call,
                ToolContext {
                    scope: crate::contracts::ToolScope::OutsideCodeMode,
                    call_id: "x".to_string(),
                    generation: 0,
                    cancel: CancelToken::new(),
                    parent: None,
                    report: None,
                },
            )
        }

        fn run_ctx(&self, call: Call, _ctx: ToolContext) -> Pending<'_, Outcome> {
            let entered = Arc::clone(&self.entered);
            let mut gate = self.gate.clone();
            let id = call.id;
            Box::pin(async move {
                entered.notify_one();
                let _ = gate.wait_for(|open| *open).await;
                Outcome {
                    children: Vec::new(),
                    images: Vec::new(),
                    id,
                    status: Status::Succeeded,
                    content: "ok".to_string(),
                }
            })
        }
    }

    #[tokio::test]
    async fn held_child_reports_to_its_own_dispatch_not_a_later_one() {
        use crate::contracts::ToolScope;
        let entered = Arc::new(tokio::sync::Notify::new());
        let (gate_tx, gate_rx) = tokio::sync::watch::channel(false);
        let tools = CheckedTools::new(
            Arc::new(GatedInner {
                entered: Arc::clone(&entered),
                gate: gate_rx,
            }) as Arc<dyn Tools>,
            None,
            vec![],
            vec![],
            vec![],
        );
        let (first_reporter, first_reports) = collector();

        // Dispatch a child under the first reporter and hold it gated.
        let drive = tools.clone();
        let parent = ToolContext {
            report: Some(first_reporter),
            ..ctx_for("p1", ToolScope::InsideCodeMode)
        };
        let task = tokio::spawn(async move {
            drive
                .invoke_child(parent, "read".to_string(), "{}".to_string())
                .await
        });
        entered.notified().await;
        assert_eq!(first_reports.lock().unwrap().len(), 1, "provisional only");

        // A later turn dispatches while the child is held.
        let (second_reporter, second_reports) = collector();
        let parent = ToolContext {
            report: Some(second_reporter),
            ..ctx_for("p1", ToolScope::InsideCodeMode)
        };
        gate_tx.send(true).unwrap();
        let outcome = task.await.unwrap();
        assert_eq!(outcome.id, "p1:1");
        assert_eq!(outcome.status, Status::Succeeded);
        assert!(
            second_reports.lock().unwrap().is_empty(),
            "held child leaked into the later reporter"
        );
        let settled: Vec<String> = first_reports
            .lock()
            .unwrap()
            .iter()
            .filter_map(|report| match report {
                CallReport::Settled { outcome, .. } => Some(outcome.id.clone()),
                CallReport::Provisional { .. } => None,
            })
            .collect();
        assert_eq!(settled, vec!["p1:1"]);

        let fresh = tools
            .invoke_child(parent, "read".to_string(), "{}".to_string())
            .await;
        assert_eq!(fresh.id, "p1:2");
        let second = second_reports.lock().unwrap();
        assert_eq!(second.len(), 2, "fresh provisional + settled");
        assert!(matches!(
            &second[1],
            CallReport::Settled { outcome, .. } if outcome.id == "p1:2"
        ));
    }

    // -- Phase 5A registry tests -------------------------------------

    /// Owner double multiplexing filter/check/tool exports for the
    /// registry tests: `filter_tool` verdicts come from a mutable
    /// allow-set keyed by the info table's `name`, `check_tool`
    /// always allows, `tool.*` returns `"ran"`. Every invoke is
    /// recorded with the services it was offered.
    struct RegistryOwner {
        filter_allow: Arc<Mutex<std::collections::HashSet<String>>>,
        calls: Arc<Mutex<Vec<Value>>>,
    }

    impl crate::extensions::runtime::VmOwner for RegistryOwner {
        fn invoke(
            &mut self,
            req: InvokeRequest,
        ) -> Pending<'static, crate::contracts::ResultOf<JsonValue>> {
            let info = req.args.first().unwrap_or(&Value::Null);
            self.calls.lock().unwrap().push(json!({
                "owner": req.owner,
                "export": req.export,
                "info": info,
                "tools": req.services.tools.is_some(),
                "direct": req.services.direct_model.is_some(),
                "appender": req.services.appender.is_some(),
                "scope": req.services.tool_context.as_ref().map(|c| {
                    c.scope.as_str()
                }),
            }));
            let verdict = if req.export == "filter_tool" {
                let name = info["name"].as_str().unwrap_or("");
                JsonValue::Bool(self.filter_allow.lock().unwrap().contains(name))
            } else if req.export == "check_tool" {
                JsonValue::Bool(true)
            } else {
                JsonValue::String("ran".to_string())
            };
            Box::pin(async move { Ok(verdict) })
        }
    }

    struct RegistryFixture {
        host: HostHandle,
        filter_allow: Arc<Mutex<std::collections::HashSet<String>>>,
        calls: Arc<Mutex<Vec<Value>>>,
    }

    fn registry_host() -> RegistryFixture {
        let allow = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let host = crate::extensions::runtime::spawn_owner(RegistryOwner {
            filter_allow: allow.clone(),
            calls: calls.clone(),
        });
        RegistryFixture {
            host,
            filter_allow: allow,
            calls,
        }
    }

    fn filter_ref() -> ToolFilterRef {
        ToolFilterRef {
            owner: "filter-owner".to_string(),
            export: "filter_tool".to_string(),
        }
    }

    struct FakeMcpClient {
        calls: Arc<Mutex<Vec<(String, String, Value)>>>,
    }

    impl McpClient for FakeMcpClient {
        fn discover<'a>(
            &'a self,
            _server: &'a McpServerConfig,
        ) -> Pending<'a, crate::contracts::ResultOf<Vec<DiscoveredTool>>> {
            Box::pin(async move { Ok(Vec::new()) })
        }

        fn invoke<'a>(
            &'a self,
            server: &'a McpServerConfig,
            reference: &'a McpToolRef,
            args: Value,
            _cancel: &'a CancelToken,
        ) -> Pending<'a, Result<String, crate::tools::mcp::InvokeError>> {
            self.calls.lock().unwrap().push((
                server.name.clone(),
                reference.original_name.clone(),
                args,
            ));
            Box::pin(async move { Ok("mcp-result".to_string()) })
        }
    }

    fn mcp_entry(client: Arc<FakeMcpClient>) -> McpServerEntry {
        McpServerEntry {
            config: McpServerConfig {
                name: "srv".to_string(),
                transport: crate::tools::mcp::McpTransport::LocalDuplex,
                // Declared, so that listing tests see the server's tool.
                exposure: Exposure::Direct,
                description: None,
            },
            client: client as Arc<dyn McpClient>,
            tools: vec![DiscoveredTool {
                description: String::new(),
                reference: McpToolRef::new("srv", "edit"),
                input_schema: json!({
                    "type": "object",
                    "required": ["path"],
                    "properties": { "path": { "type": "string" } },
                    "additionalProperties": false
                }),
            }],
            instructions: None,
        }
    }

    fn options_with_mcp(client: Arc<FakeMcpClient>) -> ToolOptions {
        ToolOptions {
            mcp_servers: vec![mcp_entry(client)].into(),
            ..ToolOptions::default()
        }
    }

    /// An MCP client whose every invoke settles with one fixed result.
    struct FixedMcpClient(Result<String, InvokeError>);

    impl McpClient for FixedMcpClient {
        fn discover<'a>(
            &'a self,
            _server: &'a McpServerConfig,
        ) -> Pending<'a, crate::contracts::ResultOf<Vec<DiscoveredTool>>> {
            Box::pin(async move { Ok(Vec::new()) })
        }

        fn invoke<'a>(
            &'a self,
            _server: &'a McpServerConfig,
            _reference: &'a McpToolRef,
            _args: Value,
            _cancel: &'a CancelToken,
        ) -> Pending<'a, Result<String, InvokeError>> {
            let result = self.0.clone();
            Box::pin(async move { result })
        }
    }

    #[tokio::test]
    async fn mcp_invoke_errors_map_to_their_outcomes() {
        let cases = [
            (
                Err(InvokeError::Fault(Fault::Cancelled)),
                Status::Cancelled,
                "cancelled",
            ),
            (
                Err(InvokeError::Unresolved),
                Status::Unresolved,
                "outcome unknown: mcp tool srv__edit was cancelled after its request was sent; the server may still have carried it out",
            ),
            (
                Err(InvokeError::Fault(Fault::Invalid("boom".to_string()))),
                Status::Failed,
                "mcp tool srv__edit failed: Invalid(\"boom\")",
            ),
        ];
        for (result, status, content) in cases {
            let mut options = ToolOptions::default();
            let mut entry = mcp_entry(Arc::new(FakeMcpClient {
                calls: Arc::new(Mutex::new(Vec::new())),
            }));
            entry.client = Arc::new(FixedMcpClient(result)) as Arc<dyn McpClient>;
            options.mcp_servers = vec![entry].into();
            let tools = CheckedTools::new_with_options(
                Arc::new(ScopedInner {
                    dispatched: Arc::new(Mutex::new(Vec::new())),
                }) as Arc<dyn Tools>,
                None,
                vec![],
                vec![],
                vec![],
                vec![],
                options,
            );
            let outcome = tools
                .run(call("m1", "srv__edit", &json!({"path": "x"})))
                .await;
            assert_eq!(outcome.status, status);
            assert_eq!(outcome.content, content);
        }
    }

    #[tokio::test]
    async fn mcp_tools_are_declared_only_when_asked_or_when_scripts_cannot_reach_them() {
        use crate::contracts::{Availability, ToolScope};
        let calls = Arc::new(Mutex::new(Vec::new()));
        let client = Arc::new(FakeMcpClient {
            calls: calls.clone(),
        });
        let registry = |exposure, hidden: &[&str], overrides: &[(&str, Availability)]| {
            let mut entry = mcp_entry(client.clone());
            entry.config.exposure = exposure;
            let mut options = ToolOptions::default();
            options.mcp_servers = vec![entry].into();
            options.hidden = hidden.iter().map(|name| name.to_string()).collect();
            options.availability = overrides
                .iter()
                .map(|(name, availability)| (name.to_string(), *availability))
                .collect();
            CheckedTools::new_with_options(
                Arc::new(ScopedInner {
                    dispatched: Arc::new(Mutex::new(Vec::new())),
                }) as Arc<dyn Tools>,
                None,
                vec![],
                vec![],
                vec![],
                vec![],
                options,
            )
        };
        async fn declared(tools: &CheckedTools) -> (Vec<String>, String) {
            let listed = tools
                .definitions_scoped(&ctx_for("t", ToolScope::OutsideCodeMode))
                .await;
            let description = listed
                .iter()
                .find(|def| def.name == "codemode")
                .map(|def| def.description.clone())
                .unwrap_or_default();
            (
                listed.into_iter().map(|def| def.name).collect(),
                description,
            )
        }

        let tools = registry(Exposure::CodeMode, &[], &[]);
        let (names, description) = declared(&tools).await;
        assert_eq!(names, ["read", "codemode"]);
        assert!(description.contains("\n- srv (1 tool)"), "{description}");
        assert!(description.contains("\nTools:\n- js_only"), "{description}");
        assert!(!description.contains("srv__edit"), "{description}");
        // Not declared, yet callable by plugins and by name.
        let outcome = tools
            .run(call("m1", "srv__edit", &json!({"path": "x"})))
            .await;
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);

        let (names, description) = declared(&registry(Exposure::Direct, &[], &[])).await;
        assert_eq!(names, ["read", "codemode", "srv__edit"]);
        assert!(!description.contains("- srv"), "{description}");

        let (names, _) = declared(&registry(Exposure::CodeMode, &["codemode"], &[])).await;
        assert_eq!(names, ["read", "srv__edit"]);

        let outside = [("srv__edit", Availability::OutsideCodeModeOnly)];
        let (names, _) = declared(&registry(Exposure::CodeMode, &[], &outside)).await;
        assert_eq!(names, ["read", "codemode", "srv__edit"]);
    }

    /// A selected plugin definition replaces the native entry where it
    /// stands; a plugin addition follows the natives.
    #[tokio::test]
    async fn plugin_replacement_keeps_the_native_position() {
        use crate::contracts::ToolScope;
        let plugin = |name: &str| ToolDef {
            description: format!("plugin {name}"),
            owner: "plug".to_string(),
            name: name.to_string(),
            schema: "{}".to_string(),
            availability: crate::contracts::Availability::Everywhere,
        };
        let tools = CheckedTools::new(
            Arc::new(ScopedInner {
                dispatched: Arc::new(Mutex::new(Vec::new())),
            }) as Arc<dyn Tools>,
            None,
            vec![],
            vec![plugin("read"), plugin("extra")],
            vec![
                ("read".to_string(), "plug".to_string()),
                ("extra".to_string(), "plug".to_string()),
            ],
        );
        let listed = tools
            .definitions_scoped(&ctx_for("t", ToolScope::OutsideCodeMode))
            .await;
        let names = listed
            .iter()
            .map(|def| def.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["read", "codemode", "extra"]);
        assert_eq!(listed[0].description, "plugin read");
    }

    /// Inner double with one native tool named like an MCP tool.
    struct NativeNamedTool;

    impl Tools for NativeNamedTool {
        fn definitions(&self) -> Vec<Definition> {
            vec![Definition::new("srv__edit", "{}")]
        }

        fn run(&self, call: Call) -> Pending<'_, Outcome> {
            Box::pin(async move {
                Outcome {
                    children: Vec::new(),
                    images: Vec::new(),
                    id: call.id,
                    status: Status::Succeeded,
                    content: "native".to_string(),
                }
            })
        }
    }

    /// An MCP tool never takes a name a native or plugin tool holds, in
    /// listing or dispatch, and of two equal MCP tools the first keeps it.
    #[tokio::test]
    async fn mcp_tools_never_take_a_claimed_name() {
        use crate::contracts::ToolScope;
        let RegistryFixture {
            host,
            filter_allow: _allow,
            calls: plugin_calls,
        } = registry_host();
        let generation = host.generation();
        let first_calls = Arc::new(Mutex::new(Vec::new()));
        let second_calls = Arc::new(Mutex::new(Vec::new()));
        let mut first = mcp_entry(Arc::new(FakeMcpClient {
            calls: first_calls.clone(),
        }));
        first.tools[0].description = "first MCP tool".to_string();
        let options = ToolOptions {
            mcp_servers: vec![
                first,
                mcp_entry(Arc::new(FakeMcpClient {
                    calls: second_calls.clone(),
                })),
            ]
            .into(),
            ..ToolOptions::default()
        };
        let plugin = ToolDef {
            description: "plugin srv__edit".to_string(),
            owner: "plug".to_string(),
            name: "srv__edit".to_string(),
            schema: "{}".to_string(),
            availability: crate::contracts::Availability::Everywhere,
        };
        let native = CheckedTools::new_with_options(
            Arc::new(NativeNamedTool) as Arc<dyn Tools>,
            None,
            vec![],
            vec![],
            vec![],
            vec![],
            options.clone(),
        );
        let planned = CheckedTools::new_with_options(
            Arc::new(ScopedInner {
                dispatched: Arc::new(Mutex::new(Vec::new())),
            }) as Arc<dyn Tools>,
            Some(host),
            vec![],
            vec![],
            vec![plugin],
            vec![("srv__edit".to_string(), "plug".to_string())],
            options.clone(),
        );

        // Native: the listing keeps one entry, and dispatch runs the native.
        let listed = native
            .definitions_scoped(&ctx_for("t", ToolScope::OutsideCodeMode))
            .await;
        assert_eq!(
            listed.iter().filter(|def| def.name == "srv__edit").count(),
            1
        );
        let outcome = native.run(call("n1", "srv__edit", &json!({}))).await;
        assert_eq!(outcome.content, "native");
        assert!(first_calls.lock().unwrap().is_empty());

        // Plugin: the listing shows the plugin's entry, and dispatch runs it.
        let mut listing_ctx = ctx_for("t", ToolScope::OutsideCodeMode);
        listing_ctx.generation = generation;
        let listed = planned.definitions_scoped(&listing_ctx).await;
        let edits = listed
            .iter()
            .filter(|def| def.name == "srv__edit")
            .collect::<Vec<_>>();
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].description, "plugin srv__edit");
        let outcome = planned.run(call("p1", "srv__edit", &json!({}))).await;
        assert_eq!(outcome.content, "ran");
        assert_eq!(plugin_calls.lock().unwrap().len(), 1);
        assert!(first_calls.lock().unwrap().is_empty());
        assert!(second_calls.lock().unwrap().is_empty());

        let mcp_only = CheckedTools::new_with_options(
            Arc::new(ScopedInner {
                dispatched: Arc::new(Mutex::new(Vec::new())),
            }),
            None,
            vec![],
            vec![],
            vec![],
            vec![],
            options,
        );
        let listed = mcp_only
            .definitions_scoped(&ctx_for("t", ToolScope::OutsideCodeMode))
            .await;
        let descriptions: Vec<_> = listed
            .iter()
            .filter(|def| def.name == "srv__edit")
            .map(|def| def.description.as_str())
            .collect();
        assert_eq!(descriptions, ["first MCP tool"]);
        let outcome = mcp_only
            .run(call("m1", "srv__edit", &json!({"path": "x"})))
            .await;
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_eq!(first_calls.lock().unwrap().len(), 1);
        assert!(second_calls.lock().unwrap().is_empty());
    }

    /// MCP tools discovered after the registry was built appear in the
    /// next listing, and dispatch to them.
    #[tokio::test]
    async fn mcp_tools_discovered_later_appear_on_the_next_listing() {
        use crate::contracts::ToolScope;
        let client_calls = Arc::new(Mutex::new(Vec::new()));
        let servers = McpServers::default();
        let options = ToolOptions {
            mcp_servers: servers.clone(),
            ..ToolOptions::default()
        };
        let tools = CheckedTools::new_with_options(
            Arc::new(ScopedInner {
                dispatched: Arc::new(Mutex::new(Vec::new())),
            }) as Arc<dyn Tools>,
            None,
            vec![],
            vec![],
            vec![],
            vec![],
            options,
        );
        async fn listed_names(tools: &CheckedTools) -> Vec<String> {
            tools
                .definitions_scoped(&ctx_for("t", ToolScope::OutsideCodeMode))
                .await
                .into_iter()
                .map(|def| def.name)
                .collect()
        }
        assert_eq!(listed_names(&tools).await, ["read", "codemode"]);
        servers.set(
            vec![Arc::new(mcp_entry(Arc::new(FakeMcpClient {
                calls: client_calls.clone(),
            })))],
            false,
        );
        assert_eq!(
            listed_names(&tools).await,
            ["read", "codemode", "srv__edit"]
        );
        let outcome = tools
            .run(call("m1", "srv__edit", &json!({"path": "x"})))
            .await;
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_eq!(client_calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn dynamic_filters_gate_listing_fail_closed_without_authority() {
        use crate::contracts::ToolScope;
        let RegistryFixture {
            host,
            filter_allow: allow,
            calls,
        } = registry_host();
        let generation = host.generation();
        allow.lock().unwrap().extend([
            "read".to_string(),
            "codemode".to_string(),
            "srv__edit".to_string(),
        ]);
        let client = Arc::new(FakeMcpClient {
            calls: Arc::new(Mutex::new(Vec::new())),
        });
        let dispatched = Arc::new(Mutex::new(Vec::new()));
        let tools = CheckedTools::new_with_options(
            Arc::new(ScopedInner {
                dispatched: dispatched.clone(),
            }) as Arc<dyn Tools>,
            Some(host),
            vec![],
            vec![filter_ref()],
            vec![],
            vec![],
            options_with_mcp(client),
        );
        let mut listing_ctx = ctx_for("t1", ToolScope::OutsideCodeMode);
        listing_ctx.generation = generation;
        let listed = tools
            .definitions_scoped(&listing_ctx)
            .await
            .into_iter()
            .map(|def| def.name)
            .collect::<Vec<_>>();
        assert_eq!(listed, vec!["read", "codemode", "srv__edit"]);
        // Every filter/serving invoke carried no tool authority.
        {
            let seen = calls.lock().unwrap();
            assert!(seen.iter().all(|c| !c["tools"].as_bool().unwrap_or(true)));
            assert!(seen.iter().all(|c| !c["direct"].as_bool().unwrap_or(true)));
            assert!(
                seen.iter()
                    .all(|c| !c["appender"].as_bool().unwrap_or(true))
            );
            let info_for = |name: &str| {
                seen.iter()
                    .find(|c| c["info"]["name"].as_str() == Some(name))
                    .map(|c| c["info"].clone())
            };
            assert_eq!(info_for("read").unwrap()["source"], "native");
            assert_eq!(info_for("codemode").unwrap()["source"], "code_mode");
            let mcp_info = info_for("srv__edit").unwrap();
            assert_eq!(mcp_info["source"], "mcp");
            assert_eq!(mcp_info["server"], "srv");
            assert_eq!(mcp_info["original_name"], "edit");
            assert_eq!(mcp_info["scope"], "outside_code_mode");
        }
        // Denying the name afterwards re-gates dispatch: no tool runs.
        allow.lock().unwrap().remove("read");
        let denied = tools.run(call("d1", "read", &json!({}))).await;
        assert_eq!(denied.status, Status::Rejected);
        assert!(denied.content.contains("not currently available"));
        assert!(dispatched.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn action_checks_run_only_for_calls_the_filter_allows() {
        let RegistryFixture {
            host,
            filter_allow: allow,
            calls,
        } = registry_host();
        let generation = host.generation();
        allow.lock().unwrap().insert("read".to_string());
        let dispatched = Arc::new(Mutex::new(Vec::new()));
        let tools = CheckedTools::new_with_options(
            Arc::new(ScopedInner {
                dispatched: dispatched.clone(),
            }) as Arc<dyn Tools>,
            Some(host),
            vec![ToolCheckRef {
                owner: "check-owner".to_string(),
                tool: "read".to_string(),
                export: "check_tool".to_string(),
            }],
            vec![filter_ref()],
            vec![],
            vec![],
            ToolOptions::default(),
        );
        // Listing asks the filter only: action checks see real calls.
        let mut listing = ctx_for("t1", crate::contracts::ToolScope::OutsideCodeMode);
        listing.generation = generation;
        let listed = tools.definitions_scoped(&listing).await;
        assert_eq!(listed.len(), 1);
        assert!(
            calls
                .lock()
                .unwrap()
                .iter()
                .all(|c| c["export"] == "filter_tool")
        );
        assert!(dispatched.lock().unwrap().is_empty());
        let first = tools.run(call("d1", "read", &json!({}))).await;
        assert_eq!(first.status, Status::Succeeded);
        assert_eq!(dispatched.lock().unwrap().len(), 1);
        allow.lock().unwrap().remove("read");
        let second = tools.run(call("d2", "read", &json!({}))).await;
        assert_eq!(second.status, Status::Rejected);
        assert_eq!(dispatched.lock().unwrap().len(), 1);
        // The action check ran only for the allowed dispatch.
        let check_calls = calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c["export"] == "check_tool")
            .count();
        assert_eq!(check_calls, 1);
    }

    #[tokio::test]
    async fn configured_availability_restricts_never_widens_and_hidden_hides() {
        use crate::contracts::ToolScope;
        let dispatched = Arc::new(Mutex::new(Vec::new()));
        let mut availability = std::collections::HashMap::new();
        availability.insert(
            "read".to_string(),
            crate::contracts::Availability::OutsideCodeModeOnly,
        );
        availability.insert(
            "js_only".to_string(),
            crate::contracts::Availability::Everywhere,
        );
        let tools = CheckedTools::new_with_options(
            Arc::new(ScopedInner {
                dispatched: dispatched.clone(),
            }) as Arc<dyn Tools>,
            None,
            vec![],
            vec![],
            vec![],
            vec![],
            ToolOptions {
                availability,
                ..ToolOptions::default()
            },
        );
        let names =
            |defs: Vec<Definition>| defs.into_iter().map(|def| def.name).collect::<Vec<_>>();
        assert_eq!(
            names(
                tools
                    .definitions_scoped(&ctx_for("t", ToolScope::OutsideCodeMode))
                    .await
            ),
            vec!["read", "codemode"]
        );
        assert_eq!(
            names(
                tools
                    .definitions_scoped(&ctx_for("t", ToolScope::InsideCodeMode))
                    .await
            ),
            vec!["js_only"]
        );
        // Restriction and non-expansion both hold at dispatch too.
        let widened = tools.run(call("d1", "js_only", &json!({}))).await;
        assert_eq!(widened.status, Status::Rejected);
        let narrowed = tools
            .run_ctx(
                call("d2", "read", &json!({})),
                ctx_for("d2", ToolScope::InsideCodeMode),
            )
            .await;
        assert_eq!(narrowed.status, Status::Rejected);
        assert!(dispatched.lock().unwrap().is_empty());

        let hidden_tools = CheckedTools::new_with_options(
            Arc::new(ScopedInner {
                dispatched: dispatched.clone(),
            }) as Arc<dyn Tools>,
            None,
            vec![],
            vec![],
            vec![],
            vec![],
            ToolOptions {
                hidden: ["read".to_string()].into_iter().collect(),
                ..ToolOptions::default()
            },
        );
        assert_eq!(
            names(
                hidden_tools
                    .definitions_scoped(&ctx_for("t", ToolScope::OutsideCodeMode))
                    .await
            ),
            vec!["codemode"]
        );
        let hidden = hidden_tools.run(call("d3", "read", &json!({}))).await;
        assert_eq!(hidden.status, Status::Rejected);
        assert!(dispatched.lock().unwrap().is_empty());
    }

    struct StrictInner {
        dispatched: Arc<Mutex<Vec<String>>>,
    }

    impl Tools for StrictInner {
        fn definitions(&self) -> Vec<Definition> {
            vec![Definition::new(
                "strict",
                r#"{"type":"object","required":["path"],"properties":{"path":{"type":"string"}},"additionalProperties":false}"#,
            )]
        }

        fn run(&self, call: Call) -> Pending<'_, Outcome> {
            self.run_ctx(
                call,
                ctx_for("x", crate::contracts::ToolScope::OutsideCodeMode),
            )
        }

        fn run_ctx(&self, call: Call, _ctx: ToolContext) -> Pending<'_, Outcome> {
            self.dispatched.lock().unwrap().push(call.name);
            let id = call.id;
            Box::pin(async move {
                Outcome {
                    children: Vec::new(),
                    images: Vec::new(),
                    id,
                    status: Status::Succeeded,
                    content: "ok".to_string(),
                }
            })
        }
    }

    #[tokio::test]
    async fn validation_precedes_filters_and_checks_and_rejects_malformed() {
        let RegistryFixture {
            host,
            filter_allow: allow,
            calls,
        } = registry_host();
        allow.lock().unwrap().insert("strict".to_string());
        let dispatched = Arc::new(Mutex::new(Vec::new()));
        let tools = CheckedTools::new_with_options(
            Arc::new(StrictInner {
                dispatched: dispatched.clone(),
            }) as Arc<dyn Tools>,
            Some(host),
            vec![ToolCheckRef {
                owner: "check-owner".to_string(),
                tool: "strict".to_string(),
                export: "check_tool".to_string(),
            }],
            vec![filter_ref()],
            vec![],
            vec![],
            ToolOptions::default(),
        );
        // Missing required property: rejected before filter/check/work.
        let missing = tools.run(call("v1", "strict", &json!({}))).await;
        assert_eq!(missing.status, Status::Rejected);
        assert!(
            missing.content.contains("invalid arguments"),
            "{}",
            missing.content
        );
        // Malformed JSON: rejected the same way.
        let malformed = tools
            .run(Call {
                id: "v2".to_string(),
                name: "strict".to_string(),
                args: "{oops".to_string(),
            })
            .await;
        assert_eq!(malformed.status, Status::Rejected);
        assert!(calls.lock().unwrap().is_empty());
        assert!(dispatched.lock().unwrap().is_empty());
        let ok = tools.run(call("v3", "strict", &json!({"path": "x"}))).await;
        assert_eq!(ok.status, Status::Succeeded);
        assert_eq!(*dispatched.lock().unwrap(), vec!["strict".to_string()]);
        // `{}` schemas still reject malformed JSON, but the Lua nil
        // convention (empty args text) stays valid.
        let (tools2, dispatched2) = scoped_tools();
        let bad = tools2
            .run(Call {
                id: "v4".to_string(),
                name: "read".to_string(),
                args: "{oops".to_string(),
            })
            .await;
        assert_eq!(bad.status, Status::Rejected);
        let nil = tools2
            .run(Call {
                id: "v5".to_string(),
                name: "read".to_string(),
                args: String::new(),
            })
            .await;
        assert_eq!(nil.status, Status::Succeeded);
        assert_eq!(dispatched2.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn mcp_dispatch_by_qualified_name_with_original_reference() {
        let client_calls = Arc::new(Mutex::new(Vec::new()));
        let client = Arc::new(FakeMcpClient {
            calls: client_calls.clone(),
        });
        let dispatched = Arc::new(Mutex::new(Vec::new()));
        let tools = CheckedTools::new_with_options(
            Arc::new(ScopedInner {
                dispatched: dispatched.clone(),
            }) as Arc<dyn Tools>,
            None,
            vec![],
            vec![],
            vec![],
            vec![],
            options_with_mcp(client),
        );
        let ok = tools
            .run(call("m1", "srv__edit", &json!({"path": "x"})))
            .await;
        assert_eq!(ok.status, Status::Succeeded);
        assert_eq!(ok.content, "mcp-result");
        assert_eq!(
            *client_calls.lock().unwrap(),
            vec![("srv".to_string(), "edit".to_string(), json!({"path": "x"}))]
        );
        // Schema violations never reach the server.
        let invalid = tools.run(call("m2", "srv__edit", &json!({}))).await;
        assert_eq!(invalid.status, Status::Rejected);
        assert_eq!(client_calls.lock().unwrap().len(), 1);
        // Unknown names are refused structurally — never by parsing.
        for name in ["srv__nope", "edit", "srv_edit"] {
            let unknown = tools.run(call("m3", name, &json!({"path": "x"}))).await;
            assert_eq!(unknown.status, Status::Rejected, "{name}");
        }
        assert_eq!(client_calls.lock().unwrap().len(), 1);
        assert!(dispatched.lock().unwrap().is_empty());
    }

    /// `mote.tools.call(name)` without arguments sends empty text. It
    /// validates as `{}`, so the server and plugin callbacks must get `{}`.
    #[tokio::test]
    async fn call_without_arguments_reaches_mcp_and_plugins_as_an_empty_object() {
        let no_args = |id: &str, name: &str| Call {
            id: id.to_string(),
            name: name.to_string(),
            args: String::new(),
        };
        let client_calls = Arc::new(Mutex::new(Vec::new()));
        let mut entry = mcp_entry(Arc::new(FakeMcpClient {
            calls: client_calls.clone(),
        }));
        entry.tools[0].input_schema = json!({"type": "object"});
        let RegistryFixture {
            host,
            filter_allow: _allow,
            calls: plugin_calls,
        } = registry_host();
        let tools = CheckedTools::new_with_options(
            Arc::new(ScopedInner {
                dispatched: Arc::new(Mutex::new(Vec::new())),
            }) as Arc<dyn Tools>,
            Some(host),
            vec![],
            vec![],
            vec![ToolDef {
                description: String::new(),
                owner: "plug".to_string(),
                name: "ping".to_string(),
                schema: "{}".to_string(),
                availability: crate::contracts::Availability::Everywhere,
            }],
            vec![("ping".to_string(), "plug".to_string())],
            ToolOptions {
                mcp_servers: vec![entry].into(),
                ..ToolOptions::default()
            },
        );
        let mcp = tools.run(no_args("m1", "srv__edit")).await;
        assert_eq!(mcp.status, Status::Succeeded, "{}", mcp.content);
        assert_eq!(client_calls.lock().unwrap()[0].2, json!({}));

        let plugin = tools.run(no_args("p1", "ping")).await;
        assert_eq!(plugin.status, Status::Succeeded, "{}", plugin.content);
        assert_eq!(plugin_calls.lock().unwrap()[0]["info"]["args"], json!({}));
    }

    /// Engine double that tries to re-enter `codemode` from inside
    /// the script, like a JS `tools.call("codemode", ...)` would.
    struct RecursiveEngine {
        codes: Arc<Mutex<Vec<String>>>,
    }

    impl CodeModeEngine for RecursiveEngine {
        fn execute<'a>(
            &'a self,
            tools: Arc<dyn Tools>,
            ctx: &'a ToolContext,
            code: String,
        ) -> Pending<'a, crate::contracts::ResultOf<String>> {
            self.codes.lock().unwrap().push(code);
            Box::pin(async move {
                let outcome = tools
                    .invoke_child(
                        ctx.clone(),
                        "codemode".to_string(),
                        json!({"code": "again"}).to_string(),
                    )
                    .await;
                Ok(format!("nested:{:?}:{}", outcome.status, outcome.content))
            })
        }
    }

    #[tokio::test]
    async fn codemode_indirect_recursion_is_rejected() {
        use crate::contracts::ToolScope;
        let codes = Arc::new(Mutex::new(Vec::new()));
        let dispatched = Arc::new(Mutex::new(Vec::new()));
        let tools = CheckedTools::new_with_options(
            Arc::new(ScopedInner {
                dispatched: dispatched.clone(),
            }) as Arc<dyn Tools>,
            None,
            vec![],
            vec![],
            vec![],
            vec![],
            ToolOptions {
                codemode_engine: Some(Arc::new(RecursiveEngine {
                    codes: codes.clone(),
                }) as Arc<dyn CodeModeEngine>),
                ..ToolOptions::default()
            },
        );
        let outer = tools
            .run(call("c1", "codemode", &json!({"code": "go"})))
            .await;
        assert_eq!(outer.status, Status::Succeeded);
        assert!(outer.content.contains("Rejected"), "{}", outer.content);
        assert!(
            outer.content.contains("inside code mode"),
            "{}",
            outer.content
        );
        assert_eq!(*codes.lock().unwrap(), vec!["go".to_string()]);
        assert!(dispatched.lock().unwrap().is_empty());
        // A direct inside-scope call never reaches the engine at all.
        let inside = tools
            .run_ctx(
                call("c2", "codemode", &json!({"code": "go"})),
                ctx_for("c2", ToolScope::InsideCodeMode),
            )
            .await;
        assert_eq!(inside.status, Status::Rejected);
        assert_eq!(codes.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn lua_codemode_replacement_excluded_inside_and_forced_inside_scope() {
        use crate::contracts::ToolScope;
        let RegistryFixture {
            host,
            filter_allow: _allow,
            calls,
        } = registry_host();
        let generation = host.generation();
        let dispatched = Arc::new(Mutex::new(Vec::new()));
        let tools = CheckedTools::new_with_options(
            Arc::new(ScopedInner {
                dispatched: dispatched.clone(),
            }) as Arc<dyn Tools>,
            Some(host),
            vec![],
            vec![],
            vec![ToolDef {
                description: String::new(),
                owner: "plug".to_string(),
                name: "codemode".to_string(),
                schema: "{}".to_string(),
                availability: crate::contracts::Availability::Everywhere,
            }],
            vec![("codemode".to_string(), "plug".to_string())],
            ToolOptions::default(),
        );
        // Outside: the Lua replacement runs, with descendants scoped inside.
        let outside = tools.run(call("l1", "codemode", &json!({}))).await;
        assert_eq!(outside.status, Status::Succeeded);
        assert_eq!(outside.content, "ran");
        {
            let seen = calls.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert_eq!(seen[0]["scope"], "inside_code_mode");
        }
        // Inside: excluded from listing and refused at dispatch, any source.
        let mut inside_ctx = ctx_for("t", ToolScope::InsideCodeMode);
        inside_ctx.generation = generation;
        let inside_names = tools
            .definitions_scoped(&inside_ctx)
            .await
            .into_iter()
            .map(|def| def.name)
            .collect::<Vec<_>>();
        assert!(!inside_names.iter().any(|n| n == "codemode"));
        let mut parent_ctx = ctx_for("p1", ToolScope::InsideCodeMode);
        parent_ctx.generation = generation;
        let rejected = tools
            .invoke_child(parent_ctx, "codemode".to_string(), "{}".to_string())
            .await;
        assert_eq!(rejected.status, Status::Rejected);
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert!(dispatched.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn codemode_filter_scope_matches_listing_while_checks_run_inside() {
        use crate::contracts::ToolScope;
        let RegistryFixture {
            host,
            filter_allow: allow,
            calls,
        } = registry_host();
        let generation = host.generation();
        allow.lock().unwrap().insert("codemode".to_string());
        let codes = Arc::new(Mutex::new(Vec::new()));
        let dispatched = Arc::new(Mutex::new(Vec::new()));
        let tools = CheckedTools::new_with_options(
            Arc::new(ScopedInner {
                dispatched: dispatched.clone(),
            }) as Arc<dyn Tools>,
            Some(host),
            vec![ToolCheckRef {
                owner: "check-owner".to_string(),
                tool: "codemode".to_string(),
                export: "check_tool".to_string(),
            }],
            vec![filter_ref()],
            vec![],
            vec![],
            ToolOptions {
                codemode_engine: Some(Arc::new(RecursiveEngine {
                    codes: codes.clone(),
                }) as Arc<dyn CodeModeEngine>),
                ..ToolOptions::default()
            },
        );
        let mut listing_ctx = ctx_for("t", ToolScope::OutsideCodeMode);
        listing_ctx.generation = generation;
        let listed = tools.definitions_scoped(&listing_ctx).await;
        assert!(listed.iter().any(|def| def.name == "codemode"));
        let outer = tools
            .run(call("c1", "codemode", &json!({"code": "go"})))
            .await;
        assert_eq!(outer.status, Status::Succeeded);
        let seen = calls.lock().unwrap();
        // Filters saw the caller's (outside) scope in both listing
        // and dispatch — the advertisement and the callable agree.
        let filter_scopes: Vec<Value> = seen
            .iter()
            .filter(|c| c["export"] == "filter_tool" && c["info"]["name"] == "codemode")
            .map(|c| c["info"]["scope"].clone())
            .collect();
        assert_eq!(
            filter_scopes,
            vec![json!("outside_code_mode"), json!("outside_code_mode")]
        );
        // The action check for the codemode call ran inside Code Mode.
        let check_scopes: Vec<Value> = seen
            .iter()
            .filter(|c| c["export"] == "check_tool")
            .map(|c| c["scope"].clone())
            .collect();
        assert_eq!(check_scopes, vec![json!("inside_code_mode")]);
    }

    #[tokio::test]
    async fn unknown_and_cancelled_dispatch_never_run_work() {
        let (tools, dispatched) = scoped_tools();
        let unknown = tools.run(call("u1", "nope", &json!({}))).await;
        assert_eq!(unknown.status, Status::Rejected);
        assert!(unknown.content.contains("unknown tool"));
        let ctx = ctx_for("u2", crate::contracts::ToolScope::OutsideCodeMode);
        ctx.cancel.cancel();
        let cancelled = tools.run_ctx(call("u2", "read", &json!({})), ctx).await;
        assert_eq!(cancelled.status, Status::Cancelled);
        assert!(dispatched.lock().unwrap().is_empty());
    }
}
