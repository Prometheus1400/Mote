//! Headless driver: the one-shot Phase-1 entry point plus the
//! persistent multi-turn lifecycle (create / list / resume / fork /
//! switch / reload) over a real Lua extension host and the JSONL
//! session store.
//!
//! Lifecycle rules enforced here:
//! - Every entry (create, resume, fork, switch via resume, reload)
//!   builds a fresh VM through `extensions::host::load_with_home`
//!   with the bundled context + store specs; the previous VM's
//!   generation is retired first, so idle callbacks still outstanding
//!   against it are cancelled and can never fire into the new VM.
//! - Operations are serialized by one operation guard taken with
//!   `try_lock` and held across the whole operation (internal helpers
//!   never re-enter the public operations): a switch, reload, turn or
//!   compact attempted while another operation runs is rejected with
//!   `Fault::Busy` before any teardown.
//! - Required services (session store, context manager, prompt
//!   builder) are never substituted: selection must have produced an
//!   owner for each at VM open or the open fails.
//! - The native tools root follows the opened session's descriptor
//!   directory (resume / fork), never a stale configured directory.
//! - The idle appender is bound to the session epoch it was built
//!   for; after a switch it refuses to append into the new session.
//! - On (re)open, `Session::recover_tail` appends and confirms one
//!   unresolved outcome per unmatched saved top-level call — exactly
//!   once, never replaying the call.

mod connect;
mod rewind;

use connect::Unconnected;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};

use serde_json::json;

use crate::agent_loop::{CompletionCheck, LoopHooks};
use crate::commands::{
    BuiltinHandlers, CommandConflict, CommandDefinition, CommandRegistry, FrontendInvokeOutcome,
    LifecycleFn, queued_would_be_lost,
};
use crate::context::{fn_appender, turn_appender};
use crate::context_usage::WindowSource;
use crate::contracts::{
    ActiveTurn, AgentMessage, Appender, ByteStore, CancelToken, CharEstimator, CommandHandler,
    ConnectionHttp, ConnectionHttpError, ConnectionHttpRequest, ConnectionHttpResponse,
    ControlReply, DirectModel, DirectRequest, Entry, ExtensionEntry, Fault, ForkRequest,
    InvokeOutcome, Limits, Model, ModelAddress, ModelResolver, Observe, OutcomeData, Pending,
    PendingInput, PendingTurn, Pos, Preview, QueueChange, Request, ResultOf, Services,
    SessionBackend, SessionDescriptor, Status, StepEnd, Tools,
};
use crate::effort::{EffortChoice, EffortLevel};
use crate::extensions::host::{
    CheckRef, Diagnostic, Loaded, ROLE_CONTEXT_MANAGER, ROLE_PROMPT_BUILDER, ROLE_SESSION_STORE,
    ReportFailure, SessionLink, SessionRun, UsableModel, callback_error, load_with_settings,
};
use crate::extensions::{CallbackOutcome, collect_feedback};
use crate::images::{ImageModel, ImageStore};
use crate::prepare::ContextAdapter;
use crate::prompt_history::{PromptScope, SavedPrompt, saved_prompts};
use crate::providers::EffortRoute;
use crate::providers::catalog::management::{ModelEntry, ModelKey};
use crate::remote::client::Program;
use crate::retry::RetryPolicy;
use crate::rewind::{RewindTarget, Rewound};
use crate::runtime::{CallbackKind, HostHandle, HostServices, InjectedDirectModel, InvokeRequest};
use crate::session::{self, Session};
use crate::session_list::{
    SessionRow, clean_label, first_line, generated_session_id, sort_newest_first,
};
use crate::store::{FileByteStore, LuaSessionBackend, UnsavedSession};
use crate::terminal::frontend::picker::{ProviderActionReply, ProviderOverview, model_label};
use crate::terminal::frontend::render::fault_label;
use crate::tools::mcp::hub::{
    Action as McpAction, McpHub, Overview as McpOverview, Reply as McpReply, Review as McpReview,
};
use crate::tools::{CheckedTools, NativeTools, ToolOptions};
use crate::user_shell::{ShellCommand, ShellDone, ShellOutputSink, ShellRecord};

mod retry;
mod shell;

pub async fn run_once(text: String, services: Services, observe: Observe) -> ResultOf<()> {
    let session = session::start(services.store.clone(), observe);
    let outcome = run_turn(&session, text, &services).await;
    let shutdown = session.shutdown().await;
    match shutdown {
        Err(fault) => Err(fault),
        Ok(()) => outcome,
    }
}

async fn run_turn(session: &Session, text: String, services: &Services) -> ResultOf<()> {
    let (_, through, turn) = session.submit(text).await?;
    let running = crate::agent_loop::run(
        turn,
        through,
        Arc::clone(&services.model),
        Arc::clone(&services.tools),
        Arc::clone(&services.prepare),
    );
    tokio::pin!(running);
    tokio::select! {
        result = &mut running => result,
        fault = session.save_failure() => Err(fault),
    }
}

/// Direct-model adapter given to plugins/managers: a request with no
/// explicit model takes the configured conversation alias when one
/// is set; with no alias configured the request keeps `None` so the
/// resolver's own default resolves it.
struct ConversationAliasModel {
    inner: Arc<dyn DirectModel>,
    alias: Option<String>,
}

impl DirectModel for ConversationAliasModel {
    fn request(
        &self,
        mut req: DirectRequest,
        cancel: CancelToken,
    ) -> Pending<'_, ResultOf<crate::contracts::Reply>> {
        if req.model.is_none()
            && let Some(alias) = &self.alias
        {
            req.model = Some(alias.clone());
        }
        self.inner.request(req, cancel)
    }
}

/// The level one Shift+Tab press selects. A selection the route lacks is
/// cycled from the level it actually runs at (the next one up, else the
/// highest), so every press changes the effective effort.
fn next_effort_level(current: EffortChoice, levels: &[EffortLevel]) -> EffortLevel {
    let EffortChoice::Level(level) = current else {
        return levels[0];
    };
    let rank = |x: EffortLevel| EffortLevel::ORDERED.iter().position(|o| *o == x);
    let effective = levels
        .iter()
        .position(|v| rank(*v) >= rank(level))
        .unwrap_or(levels.len() - 1);
    levels[(effective + 1) % levels.len()]
}

/// Application default for a route's capability (see
/// [`HeadlessCore::application_effort_default`]).
fn default_effort_for(support: &crate::effort::EffortSupport) -> EffortChoice {
    match support {
        crate::effort::EffortSupport::Levels(_) => {
            EffortChoice::Level(crate::effort::EffortLevel::Medium)
        }
        _ => EffortChoice::ProviderDefault,
    }
}

/// [`EffortControl`] bound to one session id and VM generation. A retired
/// core, another session, or another generation fails with `StaleTurn`.
struct ScopedEffort {
    core: Weak<HeadlessCore>,
    session_id: String,
    generation: crate::contracts::Generation,
}

impl ScopedEffort {
    fn live(&self) -> ResultOf<Arc<HeadlessCore>> {
        let core = self.core.upgrade().ok_or(Fault::StaleTurn)?;
        let current_session = core.session_id();
        let current_generation = core
            .state
            .lock()
            .unwrap()
            .loaded
            .as_ref()
            .map(|loaded| loaded.host.generation());
        if current_session.as_deref() != Some(self.session_id.as_str())
            || current_generation != Some(self.generation)
        {
            return Err(Fault::StaleTurn);
        }
        Ok(core)
    }
}

impl crate::contracts::EffortControl for ScopedEffort {
    fn status(&self) -> Pending<'_, ResultOf<crate::contracts::EffortStatus>> {
        Box::pin(async move { self.live()?.effort_status().await })
    }

    fn set(&self, choice: EffortChoice) -> Pending<'_, ResultOf<crate::contracts::EffortChange>> {
        Box::pin(async move { self.live()?.request_effort(choice).await })
    }

    fn cycle(&self) -> Pending<'_, ResultOf<crate::contracts::EffortChange>> {
        Box::pin(async move { self.live()?.cycle_effort().await })
    }
}

/// Route prepared by injected provider actions for an idle model
/// switch. The model, resolver and context limits are installed
/// together so identity and limits never come from different choices.
#[derive(Clone)]
pub struct PreparedRoute {
    pub model: Arc<dyn Model>,
    pub resolver: Arc<dyn ModelResolver>,
    pub limits: Limits,
    /// Where the effort levels of the route's models come from.
    pub effort: EffortRoute,
}

/// Injectable provider-management seam wired by Phase 7E. Authentication
/// and credential storage stay in Rust behind these actions; the
/// frontend only sees catalog metadata, selectors and non-secret replies.
pub trait ProviderActions: Send + Sync {
    /// Locally known models. `refresh` asks the implementation to
    /// refresh and await new catalogs (the terminal invokes it off the
    /// input path); `false` returns the local snapshot promptly.
    fn list_models(&self, refresh: bool) -> Pending<'_, ResultOf<Vec<ModelEntry>>>;
    fn default_model(&self) -> ResultOf<Option<ModelKey>>;
    fn preferred(&self) -> ResultOf<Vec<ModelKey>>;
    fn save_default(&self, key: Option<&ModelKey>) -> ResultOf<()>;
    fn prepare_route(&self, key: &ModelKey) -> Pending<'_, ResultOf<PreparedRoute>>;
    /// Whether `key`'s connection has the key or sign-in it needs now.
    fn connected<'a>(&'a self, _key: &'a ModelKey) -> Pending<'a, ResultOf<bool>> {
        Box::pin(async { Ok(true) })
    }
    /// Connected connections whose models are chosen by typing an ID, because
    /// Mote cannot list everything they offer.
    fn typed_model_connections(&self) -> ResultOf<Vec<String>> {
        Ok(Vec::new())
    }
    fn selection_committed(&self, _session_id: &str, _key: &ModelKey) {}
    /// Whether images can be sent to this model.
    fn accepts_images(&self, _connection: &str, _model: &str) -> bool {
        true
    }
    /// Where the window of `key`'s limits comes from, for what is shown.
    fn window_source(&self, _key: &ModelKey) -> WindowSource {
        WindowSource::Stated
    }
    /// A session is open: at launch, and after every switch, fork or reload.
    fn session_opened(&self, _directory: &std::path::Path, _session_id: &str) {}
    /// Saved global effort default. Defaults to none (application default).
    fn effort_default(&self) -> ResultOf<Option<EffortChoice>> {
        Ok(None)
    }
    fn model_effort(&self, _key: &ModelKey) -> ResultOf<Option<EffortChoice>> {
        Ok(None)
    }
    /// Explicit default saves fail by default: an unwired host must not
    /// present a saved default it did not persist.
    fn save_effort_default(&self, _choice: Option<EffortChoice>) -> ResultOf<()> {
        Err(Fault::Invalid("effort defaults are not configured".into()))
    }
    fn save_model_effort(&self, _key: &ModelKey, _choice: Option<EffortChoice>) -> ResultOf<()> {
        Err(Fault::Invalid("effort defaults are not configured".into()))
    }
    fn login(&self, arguments: Vec<String>) -> Pending<'_, ResultOf<ProviderActionReply>>;
    fn submit_secret(&self, secret: String) -> Pending<'_, ResultOf<ProviderActionReply>>;
    fn cancel_secret(&self) -> Pending<'_, ResultOf<()>>;
    fn logout(&self, arguments: Vec<String>) -> Pending<'_, ResultOf<String>>;
}

impl ActiveRoute {
    /// The route of a chosen catalog key.
    fn keyed(prepared: PreparedRoute, key: ModelKey) -> ActiveRoute {
        ActiveRoute {
            address: ModelAddress {
                model: key.model.clone(),
                connection: key.connection.clone(),
            },
            model: prepared.model,
            resolver: prepared.resolver,
            alias: Some(key.model.clone()),
            limits: prepared.limits,
            effort: prepared.effort,
            key: Some(key),
        }
    }
}

#[derive(Clone)]
struct ActiveRoute {
    address: ModelAddress,
    model: Arc<dyn Model>,
    resolver: Arc<dyn ModelResolver>,
    alias: Option<String>,
    limits: Limits,
    key: Option<ModelKey>,
    /// Effort capability identity; unknown routes keep provider defaults.
    effort: EffortRoute,
}

/// The key of a `connection:model` name that is not the route in use. That
/// route holds one connection's endpoint and credentials, so such a request
/// needs a route of its own.
fn other_key(name: &str, active: &ActiveRoute) -> Option<ModelKey> {
    if name == active.address.model || Some(name) == active.alias.as_deref() {
        return None;
    }
    let (connection, model) = name.split_once(':')?;
    let same_connection = connection == active.address.connection;
    if connection.is_empty() || model.is_empty() || same_connection && model == active.address.model
    {
        return None;
    }
    let account = active
        .key
        .as_ref()
        .filter(|_| same_connection)
        .and_then(|key| key.account.clone());
    Some(ModelKey::new(connection, account, model))
}

/// Direct-model handle whose backing route is read atomically at each
/// request. A selected model therefore reaches tools, store callbacks
/// and plugin services without rebuilding the VM. A request that names
/// another model gets its own route, and the selected one stays.
struct RoutedDirectModel {
    core: Weak<HeadlessCore>,
}

impl DirectModel for RoutedDirectModel {
    fn request(
        &self,
        mut req: DirectRequest,
        cancel: CancelToken,
    ) -> Pending<'_, ResultOf<crate::contracts::Reply>> {
        let Some(core) = self.core.upgrade() else {
            return Box::pin(async {
                Err(Fault::Invalid(
                    "model route unavailable after headless shutdown".to_string(),
                ))
            });
        };
        Box::pin(async move {
            let active = core.current_route()?;
            let other = req
                .model
                .as_deref()
                .and_then(|name| other_key(name, &active))
                .zip(core.provider_actions());
            // Whether the request goes to the exact address of its route's key,
            // without asking the resolver.
            let pinned = req.model.is_none() || other.is_some();
            let is_active = other.is_none()
                && req.model.as_deref().is_none_or(|name| {
                    name == active.address.model || Some(name) == active.alias.as_deref()
                });
            let route = match other {
                Some((key, actions)) => {
                    let prepared = tokio::select! {
                        _ = cancel.cancelled() => return Err(Fault::Cancelled),
                        prepared = actions.prepare_route(&key) => prepared?,
                    };
                    core.with_images(ActiveRoute::keyed(prepared, key))
                }
                None => active,
            };
            let ActiveRoute {
                model,
                resolver,
                alias,
                key,
                address,
                effort: route_effort,
                ..
            } = route;
            // Effort is settled at admission: an override is strict, an
            // active-target call inherits the confirmed session choice, and
            // another target uses its own default for its capability.
            let (identity, target_model) = if is_active || pinned {
                (route_effort, address.model.clone())
            } else {
                let target = resolver.resolve(req.model.as_deref())?;
                let identity = if target.connection == address.connection {
                    route_effort
                } else {
                    EffortRoute::for_connection(&target.connection)
                };
                (identity, target.model)
            };
            let support = identity.support(&target_model);
            let choice = match req.effort {
                Some(explicit) => {
                    crate::effort::resolve_explicit(explicit, &support).map_err(|error| {
                        Fault::Invalid(format!("effort {explicit} rejected: {error:?}"))
                    })?;
                    explicit
                }
                None if is_active => match core.session() {
                    Some(session) => session.effort_state().await?.selected,
                    None => default_effort_for(&support),
                },
                None => default_effort_for(&support),
            };
            req.effort = Some(choice);
            let resolved = identity
                .resolve(&target_model, choice, crate::effort::ResolveMode::Restored)
                .map_err(|_| Fault::Invalid("effort resolution failed".into()))?;
            // A catalog key pins direct requests to that exact address
            // (including the account behind the prepared model) instead
            // of asking the resolver to re-pick it.
            if pinned && let Some(key) = key {
                cancel.check()?;
                let request = Arc::new(Request {
                    web_search: req.web_search,
                    effort: resolved.clone(),
                    model: key.model,
                    connection: key.connection,
                    input: req.input,
                    tools: req.tools,
                });
                let emit: Arc<dyn Fn(Preview) + Send + Sync> = Arc::new(|_| {});
                let attempt = model.attempt(request, cancel.clone(), emit);
                tokio::pin!(attempt);
                let outcome = tokio::select! {
                    _ = cancel.cancelled() => return Err(Fault::Cancelled),
                    result = &mut attempt => result,
                };
                return match outcome {
                    Ok(mut reply) => {
                        cancel.check()?;
                        if reply.effort.is_none() && resolved != Default::default() {
                            reply.effort = Some(Box::new(resolved));
                        }
                        Ok(reply)
                    }
                    Err(error) if error.is_cancelled() => Err(Fault::Cancelled),
                    Err(error) => Err(Fault::Model(error)),
                };
            }
            let inner: Arc<dyn DirectModel> = Arc::new(
                InjectedDirectModel::new(model, resolver, Arc::new(|_| {}))
                    .with_effort_route(identity),
            );
            ConversationAliasModel { inner, alias }
                .request(req, cancel)
                .await
        })
    }
}

/// Configuration for [`PersistentHeadless`]. All collaborators are
/// injected; the model is whatever the caller supplies (scripted in
/// tests, a real provider in production) and the direct model handed
/// to plugins is built from the same injected model + resolver.
pub struct PersistentConfig {
    pub init: Option<PathBuf>,
    /// Fixture/embedder home installed in the VM. `None` means no
    /// home guidance is installed (project-only).
    pub home: Option<PathBuf>,
    /// Root of the byte store that holds session files.
    pub store_root: PathBuf,
    /// Directory recorded for newly created sessions.
    pub directory: PathBuf,
    /// The route to start with, until the user picks a model. Without one, no
    /// prompt is accepted until a session's choice, the saved default or a
    /// selection connects a model.
    pub route: Option<PreparedRoute>,
    pub model_alias: Option<String>,
    pub observe: Observe,
}

struct State {
    loaded: Option<Arc<Loaded>>,
    /// Retired VMs whose plugin processes may still be ending.
    retired: Vec<Arc<Loaded>>,
    backend: Option<Arc<LuaSessionBackend>>,
    byte_store: Option<Arc<FileByteStore>>,
    default_store: bool,
    direct_model: Option<Arc<dyn DirectModel>>,
    tools: Option<CheckedTools>,
    session: Option<Arc<Session>>,
    session_id: Option<String>,
    session_fresh: bool,
    /// Asked for at launch with `--resume`; taken once by the terminal.
    session_picker: Option<String>,
    session_epoch: u64,
    directory: PathBuf,
    /// The one active model route: identity, model, resolver and
    /// context limits swapped together only on an idle switch.
    route: Option<ActiveRoute>,
    /// The chosen model when it could not be connected, and why.
    unconnected: Option<Unconnected>,
    /// The session epoch whose user has heard that a plugin's message waits
    /// for a model. Cleared once one is connected.
    told_waiting: Option<u64>,
    diagnostics: Vec<Diagnostic>,
    /// Where extensions' `mote.settings` are stored.
    settings_root: Option<PathBuf>,
    /// Where git plugins are kept. Without it, only local folders load.
    plugin_paths: Option<crate::plugins::PluginPaths>,
    /// How to start this Mote again, for sessions of plugins.
    program: Option<Program>,
    last_recovery: Vec<Pos>,
    last_preparations: usize,
    /// Selected command registry for the current VM generation,
    /// built at VM open and installed on the session at session
    /// open. Cleared when the session is shut down or the VM is
    /// retired, so no stale registry (or its callbacks) outlives
    /// the generation it was built for.
    commands: Option<Arc<CommandRegistry>>,
    /// Set by `shutdown`: the driving loop refuses to start
    /// follow-up turns once set, so teardown starts no new work
    /// even when a cancelled turn finishes saving normally.
    shutting_down: bool,
    /// Confirmed position of the most recently cleared session,
    /// retained so `confirmed_through` stays meaningful after a
    /// failed save retires the session (or a clean shutdown).
    /// While a session is open its own position wins.
    retired_confirmed: Pos,
    /// Launch-only effort (`--effort`): applied once, at the initial
    /// activation, with no history record.
    launch_effort: Option<EffortChoice>,
    /// The user has picked a model, so neither the route nor the model of the
    /// launch counts any more.
    model_picked: bool,
    /// Who the agent is (`--identity`), for every session of this run.
    identity: Option<String>,
    /// A session started by `/rewind` whose history does not yet record the
    /// model and effort carried into it.
    unrecorded_choices: Option<String>,
}

/// Persistent headless host. Public operations take `&self` and are
/// serialized by one operation guard; a turn runs holding that guard
/// plus cloned `Arc`s, so a concurrent lifecycle call is rejected
/// with `Fault::Busy` instead of deadlocking behind the turn.
///
/// The public handle wraps the implementation in an `Arc` so the
/// command registry's life-cycle closures and services factory can
/// capture a `Weak` to it: the registry is installed on the session
/// (`Session -> registry`), so a strong capture back to the headless
/// (or to the session itself) would form a reference cycle and
/// `Arc::try_unwrap` in `shutdown_session` could never succeed.
pub struct PersistentHeadless {
    core: Arc<HeadlessCore>,
}

impl PersistentHeadless {
    pub fn new(cfg: PersistentConfig) -> PersistentHeadless {
        PersistentHeadless::new_with_tools(cfg, ToolOptions::default())
    }

    /// [`PersistentHeadless::new`] with embedder [`ToolOptions`]:
    /// configured availability restrictions/hidden names,
    /// pre-discovered MCP servers with clients, and an optional
    /// Code Mode engine. Callers run `McpClient::discover().await`
    /// themselves before constructing.
    pub fn new_with_tools(cfg: PersistentConfig, tool_options: ToolOptions) -> PersistentHeadless {
        let directory = cfg.directory.clone();
        let core = Arc::new(HeadlessCore {
            cfg,
            tool_options,
            mcp: Mutex::new(None),
            state: Mutex::new(State {
                loaded: None,
                retired: Vec::new(),
                backend: None,
                byte_store: None,
                default_store: false,
                direct_model: None,
                tools: None,
                session: None,
                session_id: None,
                session_fresh: false,
                session_picker: None,
                session_epoch: 0,
                directory,
                route: None,
                unconnected: None,
                told_waiting: None,
                diagnostics: Vec::new(),
                settings_root: None,
                plugin_paths: None,
                program: None,
                commands: None,
                last_recovery: Vec::new(),
                last_preparations: 0,
                retired_confirmed: 0,
                shutting_down: false,
                launch_effort: None,
                model_picked: false,
                identity: None,
                unrecorded_choices: None,
            }),
            op_lock: Arc::new(tokio::sync::Mutex::new(())),
            shell_running: Default::default(),
            session_cell: Arc::new(Mutex::new(None)),
            turn_diagnostics: Arc::new(Mutex::new(Vec::new())),
            weak_self: Mutex::new(None),
            provider_actions: Mutex::new(None),
            connection_http: Mutex::new(None),
            launch_model: Mutex::new(None),
            branch_cache: Mutex::new(None),
            retry: Mutex::new(RetryPolicy::DEFAULT),
        });
        *core.weak_self.lock().unwrap() = Some(Arc::downgrade(&core));
        PersistentHeadless { core }
    }

    /// The current VM generation's loaded extension host, for the
    /// frontend's read-only UI surface (view/action registrations,
    /// selection, refresh wakeup). `None` until a VM is opened.
    /// The returned `Arc` is a snapshot: after a reload/fork/resume
    /// a new `Arc` is installed and the old one must be dropped by
    /// the caller (its generation is retired). The state lock is
    /// released before returning — never held across an await.
    pub fn ui_host(&self) -> Option<Arc<Loaded>> {
        self.core.state.lock().unwrap().loaded.clone()
    }

    /// Install the injectable provider actions (Phase 7E wiring). Must
    /// be called before the terminal starts; the handle may be shared
    /// with the caller's settings/auth implementation.
    pub fn with_provider_actions(self, actions: Arc<dyn ProviderActions>) -> PersistentHeadless {
        self.core.set_provider_actions(actions);
        self
    }

    /// Install authenticated HTTP bound to the user's provider connections
    /// (`mote.http`). Must be called before plugins use it.
    pub fn with_connection_http(self, http: Arc<dyn ConnectionHttp>) -> PersistentHeadless {
        self.core.set_connection_http(http);
        self
    }

    /// Manage the MCP servers with `/mcp`, `/reload` and session switches.
    /// The hub's [`McpHub::servers`] belong in the [`ToolOptions`].
    pub fn with_mcp(self, hub: Arc<McpHub>) -> PersistentHeadless {
        *self.core.mcp.lock().unwrap() = Some(hub);
        self
    }

    /// Load plugins from git repositories kept at `paths`. Without this, only
    /// local folders load.
    pub fn with_plugin_paths(self, paths: crate::plugins::PluginPaths) -> PersistentHeadless {
        self.core.state.lock().unwrap().plugin_paths = Some(paths);
        self
    }

    /// Let extensions run sessions of their own (`mote.session`) with
    /// `program`. Its options are those that hold for every session.
    pub fn with_program(self, program: Program) -> PersistentHeadless {
        self.core.state.lock().unwrap().program = Some(program);
        self
    }

    /// Who the agent is, in place of what the prompt builder says.
    pub fn with_identity(self, identity: String) -> PersistentHeadless {
        self.core.state.lock().unwrap().identity = Some(identity);
        self
    }

    /// The configured store is the CLI's default, so resume commands need no
    /// `--store` argument.
    pub fn with_default_store(self) -> PersistentHeadless {
        self.core.state.lock().unwrap().default_store = true;
        self
    }

    /// Let extensions save settings under `root` (`mote.settings`). Without
    /// this they read defaults and cannot save.
    pub fn with_settings_root(self, root: PathBuf) -> PersistentHeadless {
        self.core.state.lock().unwrap().settings_root = Some(root);
        self
    }

    /// Pin the launch route to an exact catalog key (including its
    /// account) before any session opens. An explicit CLI route takes
    /// precedence over session history and the saved default, without
    /// rewriting either, until the user picks a model.
    pub fn with_explicit_launch_model(self, key: ModelKey) -> PersistentHeadless {
        self.core.set_launch_model(key);
        self
    }
}

impl std::ops::Deref for PersistentHeadless {
    type Target = HeadlessCore;

    fn deref(&self) -> &HeadlessCore {
        &self.core
    }
}

/// Implementation core behind [`PersistentHeadless`], reached
/// through dereference; its fields are not part of the public
/// contract.
/// Positions appended through the idle appender during one
/// command invocation: `(session actually appended to, pos)`.
type AppendTracker = Arc<Mutex<Vec<(Arc<Session>, Pos)>>>;

// Append log scoped to the registry invocation currently being
// polled on this task (see `invoke_tracked`). The services
// factory captures a clone of the tracker when it builds a
// callback's services — inside dispatch, before the callback
// hops to the VM — so exactly that invocation's idle appends
// are settled by it: concurrent invocations, completions, and
// unrelated callbacks never share a tracker, and dropping an
// invocation future leaves no registration behind.
tokio::task_local! {
    static INVOCATION_APPENDS: AppendTracker;
}

#[doc(hidden)]
pub struct HeadlessCore {
    cfg: PersistentConfig,
    /// Embedder tool configuration (availability/hidden/MCP/
    /// codemode engine) applied at every `build_tools`.
    tool_options: ToolOptions,
    /// Owns the connections behind `tool_options.mcp_servers`.
    mcp: Mutex<Option<Arc<McpHub>>>,
    state: Mutex<State>,
    provider_actions: Mutex<Option<Arc<dyn ProviderActions>>>,
    connection_http: Mutex<Option<Arc<dyn ConnectionHttp>>>,
    launch_model: Mutex<Option<ModelKey>>,
    op_lock: Arc<tokio::sync::Mutex<()>>,
    /// A `!` command is running (see `headless::shell`).
    shell_running: std::sync::atomic::AtomicBool,
    session_cell: Arc<Mutex<Option<(u64, Arc<Session>)>>>,
    turn_diagnostics: Arc<Mutex<Vec<Diagnostic>>>,
    /// Weak handle to this core, set once by [`PersistentHeadless::new`]
    /// after the core is `Arc`-wrapped. Command life-cycle closures and
    /// the plugin-services factory capture only this weak handle and
    /// upgrade per call, so the registry installed on a session never
    /// keeps the headless (or the session) alive.
    weak_self: Mutex<Option<Weak<HeadlessCore>>>,
    /// `(directory, branch)` cached once per directory for the terminal
    /// appearance footer. Filesystem metadata is never read per frame.
    branch_cache: Mutex<Option<(PathBuf, Option<String>)>>,
    retry: Mutex<RetryPolicy>,
}

/// Tags read-only connection HTTP calls with the local sign-in account of
/// the session's active model when they target the same connection, so a
/// multi-account sign-in queries the account the session is using.
struct SessionConnectionHttp {
    inner: Arc<dyn ConnectionHttp>,
    weak: Weak<HeadlessCore>,
}

fn tag_connection_account(req: &mut ConnectionHttpRequest, active: Option<&ModelKey>) {
    if req.account.is_none()
        && let Some(key) = active
        && key.connection == req.connection
    {
        req.account = key.account.clone();
    }
}

impl ConnectionHttp for SessionConnectionHttp {
    fn request(
        &self,
        mut req: ConnectionHttpRequest,
        cancel: CancelToken,
    ) -> Pending<'_, Result<ConnectionHttpResponse, ConnectionHttpError>> {
        let active = self.weak.upgrade().and_then(|core| core.active_model_key());
        tag_connection_account(&mut req, active.as_ref());
        self.inner.request(req, cancel)
    }
}

impl HeadlessCore {
    fn try_op(&self) -> ResultOf<tokio::sync::OwnedMutexGuard<()>> {
        Arc::clone(&self.op_lock)
            .try_lock_owned()
            .map_err(|_| Fault::Busy)
    }

    /// Install provider actions used by `/models`, `/model`, `/login`
    /// and `/logout`. Optional so existing config literals stay valid;
    /// provider commands report a clear fault until wired.
    pub fn set_provider_actions(&self, actions: Arc<dyn ProviderActions>) {
        *self.provider_actions.lock().unwrap() = Some(actions);
    }

    pub fn set_connection_http(&self, http: Arc<dyn ConnectionHttp>) {
        let wrapped = self.weak_self().map(|weak| {
            Arc::new(SessionConnectionHttp {
                inner: http.clone(),
                weak,
            }) as Arc<dyn ConnectionHttp>
        });
        *self.connection_http.lock().unwrap() = Some(wrapped.unwrap_or(http));
    }

    fn connection_http(&self) -> Option<Arc<dyn ConnectionHttp>> {
        self.connection_http.lock().unwrap().clone()
    }

    /// Replace how failed model requests are retried, from the next turn.
    pub fn set_retry_policy(&self, policy: RetryPolicy) {
        *self.retry.lock().unwrap() = policy;
    }

    /// Pin the exact explicit CLI model key, including its account.
    /// Session history and saved defaults do not replace it; a model the user
    /// picks does.
    pub fn set_launch_model(&self, key: ModelKey) {
        *self.launch_model.lock().unwrap() = Some(key);
    }

    /// The model given at launch, while it still counts.
    fn launch_model(&self) -> Option<ModelKey> {
        if self.state.lock().unwrap().model_picked {
            return None;
        }
        self.launch_model.lock().unwrap().clone()
    }

    fn provider_actions(&self) -> Option<Arc<dyn ProviderActions>> {
        self.provider_actions.lock().unwrap().clone()
    }

    fn require_provider_actions(&self) -> ResultOf<Arc<dyn ProviderActions>> {
        self.provider_actions()
            .ok_or_else(|| Fault::Invalid("provider management is not configured".to_string()))
    }

    fn mcp_hub(&self) -> Option<Arc<McpHub>> {
        self.mcp.lock().unwrap().clone()
    }

    fn weak_self(&self) -> Option<Weak<HeadlessCore>> {
        self.weak_self.lock().unwrap().clone()
    }

    /// Services factory for plugin command callbacks. Captures only
    /// a weak handle to this core; each call upgrades it and reads
    /// the *current* session/tools from the cells, so a factory
    /// captured by a registry never keeps a session alive and never
    /// serves a retired session's view or appender (the idle
    /// appender is epoch-bound and refuses after a switch).
    fn command_services(&self) -> Arc<dyn Fn() -> HostServices + Send + Sync> {
        let weak = self.weak_self();
        Arc::new(move || {
            let fallback = || HostServices::new(0, CancelToken::new(), Arc::new(CharEstimator));
            let Some(core) = weak.as_ref().and_then(|weak| weak.upgrade()) else {
                return fallback();
            };
            let session_info = {
                let cell = core.session_cell.lock().unwrap();
                cell.as_ref()
                    .map(|(epoch, session)| (*epoch, Arc::clone(session)))
            };
            let (stamp, tools, direct_model, byte_store) = {
                let state = core.state.lock().unwrap();
                let stamp = state
                    .loaded
                    .as_ref()
                    .map(|loaded| (loaded.host.generation(), loaded.host.cancel_token()));
                (
                    stamp,
                    state.tools.clone(),
                    state.direct_model.clone(),
                    state.byte_store.clone(),
                )
            };
            let connection_http = core.connection_http();
            let Some((generation, cancel)) = stamp else {
                return fallback();
            };
            let mut services = HostServices::new(generation, cancel, Arc::new(CharEstimator));
            if let Some((epoch, session)) = session_info {
                services.history = Some(session.live_view());
                // Capture this invocation's tracker (if the
                // factory is running inside one) before the
                // callback hops to the VM; outside an invocation
                // (e.g. argument completion) nothing is tracked.
                let tracker = INVOCATION_APPENDS.try_with(Arc::clone).ok();
                services.appender = Some(core.idle_appender(epoch, tracker));
            }
            services.tools = tools.map(|tools| Arc::new(tools) as Arc<dyn Tools>);
            services.direct_model = direct_model;
            services.connection_http = connection_http;
            services.store_io = byte_store.map(|store| store as Arc<dyn ByteStore>);
            let session_id = core.session_id();
            services.effort = session_id.map(|id| core.effort_control(id, generation));
            services
        })
    }

    /// Genuine life-cycle bindings for the built-in commands. Each
    /// closure captures only a weak handle to this core and upgrades
    /// per call, then runs the real public operation (which takes
    /// the operation guard itself): no strong reference to the
    /// headless, its session cell, or the session the registry is
    /// installed on, so `Arc::try_unwrap` during reload's session
    /// shutdown can succeed once callers drop their clones.
    fn builtin_handlers(&self) -> BuiltinHandlers {
        fn parse_fork_args(args: &[String]) -> ResultOf<(Pos, Option<PathBuf>)> {
            if args.len() > 2 {
                return Err(Fault::Invalid("fork takes <pos> [directory]".to_string()));
            }
            let raw = args
                .first()
                .ok_or_else(|| Fault::Invalid("fork needs a history position".to_string()))?;
            let pos: Pos = raw
                .parse()
                .map_err(|_| Fault::Invalid(format!("invalid fork position '{raw}'")))?;
            Ok((pos, args.get(1).map(PathBuf::from)))
        }
        let upgrade =
            |weak: &Option<Weak<HeadlessCore>>| weak.as_ref().and_then(|weak| weak.upgrade());

        let fork_weak = self.weak_self();
        let fork: LifecycleFn = Arc::new(move |args: Vec<String>| {
            let weak = fork_weak.clone();
            Box::pin(async move {
                let Some(core) = upgrade(&weak) else {
                    return Ok(InvokeOutcome::Unavailable);
                };
                let (pos, directory) = parse_fork_args(&args)?;
                core.fork(pos, directory).await?;
                Ok(InvokeOutcome::Handled)
            })
        });
        let compact_weak = self.weak_self();
        let compact: LifecycleFn = Arc::new(move |_args: Vec<String>| {
            let weak = compact_weak.clone();
            Box::pin(async move {
                let Some(core) = upgrade(&weak) else {
                    return Ok(InvokeOutcome::Unavailable);
                };
                core.compact().await?;
                Ok(InvokeOutcome::Handled)
            })
        });
        let reload_weak = self.weak_self();
        let reload: LifecycleFn = Arc::new(move |_args: Vec<String>| {
            let weak = reload_weak.clone();
            Box::pin(async move {
                let Some(core) = upgrade(&weak) else {
                    return Ok(InvokeOutcome::Unavailable);
                };
                core.reload().await?;
                Ok(InvokeOutcome::Handled)
            })
        });
        let plugins_weak = self.weak_self();
        let plugins: LifecycleFn = Arc::new(move |args: Vec<String>| {
            let weak = plugins_weak.clone();
            Box::pin(async move {
                let Some(core) = upgrade(&weak) else {
                    return Ok(InvokeOutcome::Unavailable);
                };
                core.plugins(args).await?;
                Ok(InvokeOutcome::Handled)
            })
        });
        let prompt_weak = self.weak_self();
        let prompt: LifecycleFn = Arc::new(move |_args: Vec<String>| {
            let weak = prompt_weak.clone();
            Box::pin(async move {
                let Some(core) = upgrade(&weak) else {
                    return Ok(InvokeOutcome::Unavailable);
                };
                let text = core.system_prompt().await?;
                let loaded = core.state.lock().unwrap().loaded.clone();
                if let Some(loaded) = loaded {
                    loaded.notice(text, "info");
                }
                Ok(InvokeOutcome::Handled)
            })
        });
        let mcp_weak = self.weak_self();
        let mcp: LifecycleFn = Arc::new(move |args: Vec<String>| {
            let weak = mcp_weak.clone();
            Box::pin(async move {
                let Some(core) = upgrade(&weak) else {
                    return Ok(InvokeOutcome::Unavailable);
                };
                let reply = core.mcp_command(&args).await?;
                core.notice_mcp_reply(reply);
                Ok(InvokeOutcome::Handled)
            })
        });
        BuiltinHandlers {
            mcp: Some(mcp),
            fork: Some(fork),
            compact: Some(compact),
            reload: Some(reload),
            plugins: Some(plugins),
            prompt: Some(prompt),
        }
    }

    fn notice(&self, text: String) {
        let loaded = self.state.lock().unwrap().loaded.clone();
        if let Some(loaded) = loaded {
            loaded.notice(text, "info");
        }
    }

    fn notice_mcp_reply(&self, reply: McpReply) {
        self.notice(reply.text);
        if let Some(later) = reply.later {
            let weak = self.weak_self();
            tokio::spawn(async move {
                let text = later.await;
                if let Some(core) = weak.and_then(|weak| weak.upgrade()) {
                    core.notice(text);
                }
            });
        }
    }

    /// Tell the user what `connecting` ends with, in the VM open by then.
    fn warn_later(&self, connecting: Pending<'static, Vec<String>>) {
        let weak = self.weak_self();
        tokio::spawn(async move {
            let notes = connecting.await;
            let Some(core) = weak.and_then(|weak| weak.upgrade()) else {
                return;
            };
            let loaded = core.state.lock().unwrap().loaded.clone();
            if let Some(loaded) = loaded {
                for note in notes {
                    loaded.notice(note, "warning");
                }
            }
        });
    }

    fn managed_mcp(&self) -> ResultOf<Arc<McpHub>> {
        self.mcp_hub()
            .ok_or_else(|| Fault::Invalid("MCP servers are not managed here".into()))
    }

    /// Wait until no MCP server is connecting. A turn does this itself.
    pub async fn mcp_settled(&self) {
        if let Some(hub) = self.mcp_hub() {
            hub.settled().await;
        }
    }

    /// `/mcp`: what to show for its arguments.
    pub async fn mcp_command(&self, arguments: &[String]) -> ResultOf<McpReply> {
        self.managed_mcp()?
            .command(arguments)
            .await
            .map_err(|error| Fault::Invalid(format!("{error:#}")))
    }

    /// `/prompt`: the system prompt as the next step would get it.
    pub async fn system_prompt(&self) -> ResultOf<String> {
        let missing = |what: &str| Fault::Invalid(format!("{what} is open"));
        let (loaded, session, tools) = {
            let state = self.state.lock().unwrap();
            (
                state.loaded.clone().ok_or_else(|| missing("no VM"))?,
                state.session.clone().ok_or_else(|| missing("no session"))?,
                state.tools.clone().ok_or_else(|| missing("no VM"))?,
            )
        };
        self.require_model().await?;
        let adapter = self
            .build_adapter(
                &loaded,
                &session,
                self.session_epoch(),
                self.idle_appender(self.session_epoch(), None),
                &self.current_route()?,
            )
            .with_report(self.failure_report(&loaded));
        let through = session.confirmed_through();
        let listing = tools.context_for("prompt", CancelToken::new());
        let definitions = tools.definitions_scoped(&listing).await;
        adapter
            .system_prompt(session.view(through), through, &definitions)
            .await
    }

    /// `/plugins`: the same work as `mote plugins`, reported as a notice. It
    /// changes files only; the running plugins change on `/reload`.
    async fn plugins(&self, args: Vec<String>) -> ResultOf<()> {
        let (loaded, paths) = {
            let state = self.state.lock().unwrap();
            (state.loaded.clone(), state.plugin_paths.clone())
        };
        let init = self.cfg.init.as_deref().ok_or_else(|| {
            Fault::Invalid("there is no init.lua, so no plugins to manage".to_string())
        })?;
        let (Some(loaded), Some(paths)) = (loaded, paths) else {
            return Err(Fault::Invalid(
                "this session cannot manage plugins".to_string(),
            ));
        };
        let outcome = crate::plugins::command(&args, init, paths)
            .await
            .map_err(|error| Fault::Invalid(format!("{error:#}")))?;
        let mut text = outcome.text;
        if outcome.changed {
            text.push_str("\nRun /reload to use the new versions.");
        }
        loaded.notice(
            text,
            if outcome.failed > 0 {
                "warning"
            } else {
                "info"
            },
        );
        Ok(())
    }

    /// The current generation's registry, if a VM is open. Cloned
    /// out of state so invocation never holds a session (or the
    /// state lock) across the handler's await — reload/fork tear
    /// the session down while an invocation is in flight.
    fn command_registry(&self) -> Option<Arc<CommandRegistry>> {
        self.state.lock().unwrap().commands.clone()
    }

    // -- accessors ---------------------------------------------------

    pub fn active_model_key(&self) -> Option<ModelKey> {
        self.state
            .lock()
            .unwrap()
            .route
            .as_ref()
            .and_then(|route| route.key.clone())
    }

    pub fn session_id(&self) -> Option<String> {
        self.state.lock().unwrap().session_id.clone()
    }

    pub fn session_fresh(&self) -> bool {
        self.state.lock().unwrap().session_fresh
    }

    pub fn directory(&self) -> PathBuf {
        self.state.lock().unwrap().directory.clone()
    }

    pub fn is_busy(&self) -> bool {
        self.session()
            .map(|session| session.is_busy())
            .unwrap_or(false)
    }

    pub fn confirmed_through(&self) -> Pos {
        let (session, retired) = {
            let state = self.state.lock().unwrap();
            (state.session.clone(), state.retired_confirmed)
        };
        session
            .map(|session| session.confirmed_through())
            .unwrap_or(retired)
    }

    /// Positions appended by tail recovery on the most recent open.
    pub fn last_recovery(&self) -> Vec<Pos> {
        self.state.lock().unwrap().last_recovery.clone()
    }

    /// Preparations performed by the most recent turn's adapter (a
    /// retried attempt reuses the one prepared request).
    pub fn last_preparations(&self) -> usize {
        self.state.lock().unwrap().last_preparations
    }

    /// Load-time diagnostics plus the callbacks that failed in a turn since,
    /// each once (attributed by owner; a thrown check never becomes feedback).
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        // A turn that has just ended may not have handed over its own yet.
        let state = self.state.lock().unwrap();
        let new = self.turn_diagnostics.lock().unwrap();
        state
            .diagnostics
            .iter()
            .chain(new.iter())
            .cloned()
            .collect()
    }

    pub fn host(&self) -> Option<HostHandle> {
        self.state
            .lock()
            .unwrap()
            .loaded
            .as_ref()
            .map(|loaded| loaded.host.clone())
    }

    pub fn byte_store(&self) -> Option<Arc<FileByteStore>> {
        self.state.lock().unwrap().byte_store.clone()
    }

    pub fn tools(&self) -> Option<CheckedTools> {
        self.state.lock().unwrap().tools.clone()
    }

    fn session(&self) -> Option<Arc<Session>> {
        self.state.lock().unwrap().session.clone()
    }

    fn session_epoch(&self) -> u64 {
        self.state.lock().unwrap().session_epoch
    }

    // -- VM lifecycle ------------------------------------------------

    fn require_selected(loaded: &Loaded, role: &str) -> ResultOf<String> {
        loaded
            .selected(role)
            .map(str::to_string)
            .ok_or_else(|| Fault::Invalid(format!("required service {role} has no selected owner")))
    }

    /// Checked/native/plugin tools rooted at `directory`, exposing
    /// only plugin tools the host actually selected for their
    /// `tool.<name>` role.
    fn build_tools(
        &self,
        loaded: &Loaded,
        directory: PathBuf,
        direct_model: Arc<dyn DirectModel>,
    ) -> CheckedTools {
        let defs = loaded.tool_definitions().to_vec();
        let mut selected: Vec<(String, String)> = Vec::new();
        for def in &defs {
            if !selected.iter().any(|(name, _)| name == &def.name)
                && let Some(owner) = loaded.selected(&format!("tool.{}", def.name))
            {
                selected.push((def.name.clone(), owner.to_string()));
            }
        }
        CheckedTools::new_with_options(
            Arc::new(NativeTools::new(directory).with_images(ImageStore::new(&self.cfg.store_root)))
                as Arc<dyn Tools>,
            Some(loaded.host.clone()),
            loaded.tool_checks().to_vec(),
            loaded.tool_filters().to_vec(),
            defs,
            selected,
            self.tool_options.clone(),
        )
        .with_direct_model(direct_model)
    }

    /// Build a fresh VM and install it (no substitution for required
    /// services). Any previous VM must already be retired, and its processes
    /// end before the new one loads.
    async fn open_vm(&self) -> ResultOf<()> {
        self.retired_processes_ended().await;
        let picked = self.state.lock().unwrap().model_picked;
        let launch_route = self.cfg.route.as_ref().filter(|_| !picked);
        let initial = match (launch_route, self.launch_model()) {
            (Some(prepared), Some(key)) => Some(ActiveRoute::keyed(prepared.clone(), key)),
            (Some(prepared), None) => Some(ActiveRoute {
                address: prepared.resolver.resolve(self.cfg.model_alias.as_deref())?,
                model: Arc::clone(&prepared.model),
                resolver: Arc::clone(&prepared.resolver),
                alias: self.cfg.model_alias.clone(),
                limits: prepared.limits.clone(),
                key: None,
                effort: prepared.effort.clone(),
            }),
            // Connected once the session is open, if a model is chosen.
            (None, _) => None,
        }
        .map(|route| self.with_images(route));
        // One unified loader for every bundled ID (6A): embedded in
        // release, disk on reload in debug; user plugins still load
        // from disk inside `load_with_home`.
        let bundled = crate::extensions::assets::BundledSources::default_mode().specs();
        let (settings_root, plugin_paths) = {
            let state = self.state.lock().unwrap();
            (state.settings_root.clone(), state.plugin_paths.clone())
        };
        let loaded = load_with_settings(
            self.cfg.init.as_deref(),
            bundled,
            self.cfg.home.clone(),
            settings_root,
            plugin_paths,
        )
        .await?;
        // Required services only — never silently substitute a
        // built-in for a role selection did not produce.
        let store_owner = Self::require_selected(&loaded, ROLE_SESSION_STORE)?;
        Self::require_selected(&loaded, ROLE_CONTEXT_MANAGER)?;
        Self::require_selected(&loaded, ROLE_PROMPT_BUILDER)?;
        let byte_store = Arc::new(FileByteStore::new(&self.cfg.store_root)?);
        // Direct previews are never streamed into the conversation.
        // The same injected direct model backs the tool router, the
        // context adapter and the selected store's callbacks; with
        // no configured alias its requests keep `model: None` for
        // the resolver's default.
        let direct_model: Arc<dyn DirectModel> = Arc::new(RoutedDirectModel {
            core: self
                .weak_self()
                .ok_or_else(|| Fault::Invalid("headless core is not initialized".to_string()))?,
        });
        let backend = Arc::new(
            LuaSessionBackend::new(loaded.host.clone(), store_owner.clone())
                .with_latest(loaded.store_implements(&store_owner, "latest"))
                .with_store_io(byte_store.clone() as Arc<dyn crate::contracts::ByteStore>)
                .with_direct_model(Arc::clone(&direct_model)),
        );
        let tools = self.build_tools(
            &loaded,
            self.cfg.directory.clone(),
            Arc::clone(&direct_model),
        );
        let diagnostics = loaded.diagnostics.clone();
        // Fresh registry for this VM generation, built from the
        // committed registrations before the loaded VM is
        // installed. Resolution diagnostics join the load-time
        // diagnostics below, attributed to no single owner.
        loaded.set_action_services(self.command_services());
        let registry =
            Arc::new(loaded.command_registry(self.builtin_handlers(), self.command_services()));
        let registry_diagnostics: Vec<String> = registry.diagnostics().to_vec();
        let mut state = self.state.lock().unwrap();
        state.diagnostics = diagnostics;
        state.diagnostics.extend(
            registry_diagnostics
                .into_iter()
                .map(|message| Diagnostic::new(None, message)),
        );
        state.commands = Some(registry);
        state.byte_store = Some(byte_store);
        state.direct_model = Some(direct_model);
        state.backend = Some(backend);
        state.tools = Some(tools);
        state.route = initial;
        state.unconnected = None;
        state.loaded = Some(Arc::new(loaded));
        Ok(())
    }

    /// Wait until the processes that retired VMs' plugins started have
    /// ended, so the next VM's plugins can use the same ports.
    async fn retired_processes_ended(&self) {
        let retired = std::mem::take(&mut self.state.lock().unwrap().retired);
        for loaded in retired {
            loaded.processes_ended().await;
        }
    }

    /// Retire the current VM: bump its generation (cancelling every
    /// outstanding callback, including idle ones) and drop it.
    fn retire_vm(&self) {
        self.begin_retirement();
        self.finish_retirement_state();
    }

    /// Begin a retirement: take the installed VM out of state and
    /// bump its generation exactly once, cancelling every
    /// outstanding callback. Taking the VM is what makes the bump
    /// single-shot: a second retirement attempt (or the plain
    /// `retire_vm` path) finds nothing installed and bumps nothing.
    fn begin_retirement(&self) {
        let loaded = {
            let mut state = self.state.lock().unwrap();
            // Drop the generation's registry with the VM: its
            // dispatcher runs on the retiring host and its
            // life-cycle closures must not stay reachable.
            state.commands = None;
            let loaded = state.loaded.take();
            state.retired.extend(loaded.clone());
            loaded
        };
        if let Some(loaded) = loaded {
            loaded.host.bump_generation();
        }
    }

    /// Finish a retirement once the caller has dropped its
    /// in-flight future and session clones: tear the session down
    /// (clearing id, recovery report and tool history) and drop the
    /// installed backend/store/tools/direct-model handles. Never
    /// bumps again — `begin_retirement` owns the single bump.
    async fn finish_retirement(&self) {
        self.shutdown_session().await;
        self.finish_retirement_state();
    }

    fn finish_retirement_state(&self) {
        let mut state = self.state.lock().unwrap();
        state.commands = None;
        state.backend = None;
        state.byte_store = None;
        state.tools = None;
        state.direct_model = None;
        state.route = None;
        state.unconnected = None;
    }

    async fn ensure_vm(&self) -> ResultOf<()> {
        if self.state.lock().unwrap().loaded.is_some() {
            return Ok(());
        }
        self.open_vm().await
    }

    async fn shutdown_session(&self) {
        // Clearing is total: no stale session id, recovery report or
        // tool history survives into a failed switch, so nothing
        // later can address (or fork/reload) the closed session.
        let session = {
            let mut state = self.state.lock().unwrap();
            state.commands = None;
            state.session_id = None;
            state.session_fresh = false;
            state.last_recovery = Vec::new();
            let session = state.session.take();
            if let Some(session) = &session {
                state.retired_confirmed = session.confirmed_through();
            }
            session
        };
        *self.session_cell.lock().unwrap() = None;
        if let Some(tools) = self.tools() {
            tools.set_history(None);
            tools.set_appender(None);
        }
        if let Some(session) = session {
            match Arc::try_unwrap(session) {
                Ok(session) => {
                    let _ = session.shutdown().await;
                }
                Err(_) => {
                    // A stray clone (e.g. an adapter) still references
                    // the session; dropping ours closes its command
                    // channel once the last clone goes.
                }
            }
        }
    }

    /// Open a session on the current backend, root the native tools
    /// at its descriptor directory, and run tail recovery exactly
    /// once for this open. Bumps the session epoch so appenders built
    /// for a previous session can never write into this one.
    async fn open_session(
        &self,
        id: &str,
        fresh: bool,
        read_history: bool,
        choices: &rewind::Choices,
    ) -> ResultOf<SessionDescriptor> {
        let (backend, loaded, direct_model) = {
            let state = self.state.lock().unwrap();
            (
                state
                    .backend
                    .clone()
                    .ok_or_else(|| Fault::Invalid("no session store is open".into()))?,
                state
                    .loaded
                    .clone()
                    .ok_or_else(|| Fault::Invalid("no VM is open".into()))?,
                state
                    .direct_model
                    .clone()
                    .ok_or_else(|| Fault::Invalid("no direct model is installed".into()))?,
            )
        };
        let opened = match backend.open(id).await {
            Ok(opened) => opened,
            Err(fault) => {
                // A half-open VM must not stay installed: retire it
                // (single bump, handles dropped) before reporting.
                self.retire_vm();
                return Err(fault);
            }
        };
        let descriptor = opened.descriptor.clone();
        let session = Arc::new(session::start_backend(
            backend as Arc<dyn SessionBackend>,
            id.to_string(),
            opened,
            Arc::clone(&self.cfg.observe),
            Some(crate::session_events::hook(&loaded)),
        ));
        let recovery = match session.recover_tail().await {
            Ok(recovery) => recovery,
            Err(fault) => {
                // Failed recovery — typically a save fault on the
                // first recovery append. The VM must not stay active
                // with stale backend/tools behind it: bump once,
                // shut the never-installed local session down, and
                // retain its confirmed position before finishing the
                // retirement, so later calls cannot dispatch and
                // `confirmed_through` still reports this session.
                let confirmed = session.confirmed_through();
                self.begin_retirement();
                match Arc::try_unwrap(session) {
                    Ok(session) => {
                        let _ = session.shutdown().await;
                    }
                    Err(session) => drop(session),
                }
                self.finish_retirement().await;
                self.state.lock().unwrap().retired_confirmed = confirmed;
                return Err(fault);
            }
        };
        loaded.set_session_directory(descriptor.directory.clone());
        // A session of another directory has other project servers.
        if let Some(hub) = self.mcp_hub() {
            self.warn_later(hub.sync(&descriptor.directory, false).await);
        }
        let tools = self.build_tools(&loaded, descriptor.directory.clone(), direct_model);
        tools.set_history(Some(session.live_view()));
        let epoch = {
            let mut state = self.state.lock().unwrap();
            state.session_epoch += 1;
            state.session_epoch
        };
        *self.session_cell.lock().unwrap() = Some((epoch, Arc::clone(&session)));
        {
            let mut state = self.state.lock().unwrap();
            state.tools = Some(tools);
            state.session = Some(Arc::clone(&session));
            state.session_id = Some(id.to_string());
            state.session_fresh = fresh;
            state.directory = descriptor.directory.clone();
            state.last_recovery = recovery;
        }
        let actions = self.provider_actions.lock().unwrap().clone();
        if let Some(actions) = actions {
            actions.session_opened(&descriptor.directory, id);
        }
        if let Err(fault) = self
            .restore_session_route(&session, read_history, choices.model.as_ref())
            .await
        {
            self.begin_retirement();
            self.finish_retirement().await;
            return Err(fault);
        }
        if let Err(fault) = self
            .restore_session_effort(&session, read_history, choices.effort)
            .await
        {
            self.begin_retirement();
            self.finish_retirement().await;
            return Err(fault);
        }
        if read_history && let Err(fault) = session.restore_context_use().await {
            self.begin_retirement();
            self.finish_retirement().await;
            return Err(fault);
        }
        // Install this generation's fresh registry on the new
        // session. The registry captures the headless only weakly,
        // so this edge cannot keep the session (or the headless)
        // alive past shutdown.
        self.link_session(&loaded, epoch, descriptor.directory.clone());
        if let Some(registry) = self.command_registry() {
            session.set_command_handler(registry as Arc<dyn CommandHandler>);
        }
        Ok(descriptor)
    }

    /// Internal enter: shut down, retire, fresh VM, open. Callers
    /// hold the operation guard; never calls another public operation.
    async fn enter(
        &self,
        id: &str,
        fresh: bool,
        choices: &rewind::Choices,
    ) -> ResultOf<SessionDescriptor> {
        self.shutdown_session().await;
        self.retire_vm();
        self.open_vm().await?;
        self.open_session(id, fresh, true, choices).await
    }

    // -- public lifecycle -------------------------------------------

    /// Create a session and enter it on a fresh VM.
    pub async fn create(&self, id: &str) -> ResultOf<SessionDescriptor> {
        let _op = self.try_op()?;
        self.enter_new(id, &self.cfg.directory).await
    }

    /// Internal create: as [`Self::enter`], for a session not saved yet.
    async fn enter_new(
        &self,
        id: &str,
        directory: &std::path::Path,
    ) -> ResultOf<SessionDescriptor> {
        self.shutdown_session().await;
        self.retire_vm();
        self.open_vm().await?;
        let descriptor = self.backend().create(id, directory).await?;
        self.open_session(&descriptor.id, true, false, &Default::default())
            .await
    }

    /// Open a fresh session. The store hears of it with the first record, so
    /// closing Mote without a prompt leaves nothing behind.
    pub async fn start(&self) -> ResultOf<SessionDescriptor> {
        let _op = self.try_op()?;
        let session = unsaved(generated_session_id(), self.cfg.directory.clone());
        self.enter_unsaved(session, &Default::default()).await
    }

    /// Internal start: as [`Self::enter_new`], without saving it yet. A
    /// session with a parent in its lineage is a fork the store has not copied.
    async fn enter_unsaved(
        &self,
        session: SessionDescriptor,
        choices: &rewind::Choices,
    ) -> ResultOf<SessionDescriptor> {
        self.shutdown_session().await;
        self.retire_vm();
        self.open_vm().await?;
        let id = session.id.clone();
        let new = session.lineage.parent.is_none();
        self.backend().open_unsaved(session).await?;
        self.open_session(&id, new, !new, choices).await
    }

    /// The open session, to enter again after its VM is retired.
    fn open_now(&self) -> Option<OpenNow> {
        let state = self.state.lock().unwrap();
        Some(OpenNow {
            id: state.session_id.clone()?,
            fresh: state.session_fresh,
            choices: Default::default(),
            unsaved: state
                .backend
                .as_ref()
                .map(|backend| backend.unsaved())
                .unwrap_or_default(),
        })
    }

    async fn enter_again(&self, open: &OpenNow) -> ResultOf<SessionDescriptor> {
        // Closing first saves what is still on its way to the store.
        self.shutdown_session().await;
        let unsaved = open.unsaved.lock().unwrap().clone();
        match unsaved {
            Some(session) => self.enter_unsaved(session, &open.choices).await,
            None => self.enter(&open.id, open.fresh, &open.choices).await,
        }
    }

    /// The store of the open VM.
    fn backend(&self) -> Arc<LuaSessionBackend> {
        self.state
            .lock()
            .unwrap()
            .backend
            .clone()
            .expect("backend installed by open_vm")
    }

    /// List sessions known to the selected store.
    pub async fn list(&self) -> ResultOf<Vec<SessionDescriptor>> {
        let _op = self.try_op()?;
        self.ensure_vm().await?;
        self.backend().list().await
    }

    /// Saved sessions to offer the user, newest use first: those of the
    /// current directory, or of every directory in the store. A session that
    /// has no prompt, `!` command or name is left out: it was only opened, with
    /// `--new ID` or while a plugin or setting saved something.
    pub async fn session_rows(&self, all_directories: bool) -> ResultOf<Vec<SessionRow>> {
        let _op = self.try_op()?;
        self.ensure_vm().await?;
        let backend = self.backend();
        let here = self.directory();
        let current = self.session_id();
        let mut rows = Vec::new();
        for mut descriptor in backend.list().await? {
            if !all_directories && descriptor.directory != here {
                continue;
            }
            // One damaged session must not hide the others. It is listed by
            // its ID, and opening it says what is wrong.
            let unreadable = descriptor.preview.is_none()
                && descriptor.confirmed > 0
                && read_labels(backend.as_ref(), &mut descriptor)
                    .await
                    .is_err();
            descriptor.title = descriptor.title.as_deref().and_then(clean_label);
            descriptor.preview = descriptor.preview.as_deref().and_then(first_line);
            if descriptor.title.is_none() && descriptor.preview.is_none() && !unreadable {
                continue;
            }
            let branch = first_own_prompt(backend.as_ref(), &descriptor).await;
            rows.push(SessionRow {
                branch,
                current: current.as_deref() == Some(descriptor.id.as_str()),
                missing_directory: !descriptor.directory.is_dir(),
                descriptor,
            });
        }
        sort_newest_first(&mut rows);
        Ok(rows)
    }

    /// Earlier prompts of the current directory, or of every directory in
    /// the store, newest first. This does not hold the operation lock: it can
    /// take a while, and must not refuse `/resume` or `/new` meanwhile.
    pub async fn saved_prompts(&self, all_directories: bool) -> ResultOf<Vec<SavedPrompt>> {
        let scope = if all_directories {
            PromptScope::All
        } else {
            PromptScope::Directory(self.directory())
        };
        self.prompts_in(scope).await
    }

    async fn prompts_in(&self, scope: PromptScope) -> ResultOf<Vec<SavedPrompt>> {
        let Some(backend) = self.state.lock().unwrap().backend.clone() else {
            return Ok(Vec::new());
        };
        let current = self.session_id();
        saved_prompts(backend.as_ref(), current.as_deref(), &scope).await
    }

    /// The most recently used session of the current directory.
    pub async fn latest_session(&self) -> ResultOf<Option<SessionDescriptor>> {
        let rows = self.session_rows(false).await?;
        match rows.into_iter().next() {
            Some(row) if row.descriptor.updated_at.is_none() => Err(Fault::Invalid(
                "no saved session here has a time of last use; use --resume to choose".into(),
            )),
            row => Ok(row.map(|row| row.descriptor)),
        }
    }

    /// Switch to a saved session. What can be checked is checked before the
    /// open session closes. If opening still fails, the previous session is
    /// opened again and the fault returned.
    pub async fn switch_session(&self, id: &str) -> ResultOf<SessionDescriptor> {
        let _op = self.try_op()?;
        self.ensure_vm().await?;
        let target = self
            .backend()
            .list()
            .await?
            .into_iter()
            .find(|descriptor| descriptor.id == id)
            .ok_or_else(|| Fault::Invalid(format!("no session {id} in this store")))?;
        if !target.directory.is_dir() {
            return Err(Fault::Invalid(format!(
                "{} no longer exists",
                target.directory.display()
            )));
        }
        let previous = self.open_to_return_to().await;
        match self.enter(id, false, &Default::default()).await {
            Ok(descriptor) => Ok(descriptor),
            Err(fault) => Err(self.reopen(previous, fault).await),
        }
    }

    /// Start a fresh session in the current session's directory.
    pub async fn new_session(&self, title: Option<String>) -> ResultOf<SessionDescriptor> {
        let _op = self.try_op()?;
        let previous = self.open_to_return_to().await;
        let session = unsaved(generated_session_id(), self.directory());
        let descriptor = match self.enter_unsaved(session, &Default::default()).await {
            Ok(descriptor) => descriptor,
            Err(fault) => return Err(self.reopen(previous, fault).await),
        };
        if let Some(title) = title {
            self.rename_session(&title).await?;
        }
        Ok(descriptor)
    }

    /// Go back to `previous` after a failed switch. Returns the fault to show.
    async fn reopen(&self, previous: Option<OpenNow>, fault: Fault) -> Fault {
        let Some(previous) = previous else {
            return fault;
        };
        match self.enter_again(&previous).await {
            Ok(_) => fault,
            Err(again) => Fault::Invalid(format!(
                "{}; opening {} again also failed: {}",
                fault_label(&fault),
                previous.id,
                fault_label(&again)
            )),
        }
    }

    /// Name the open session. Returns the name as saved.
    pub async fn rename_session(&self, title: &str) -> ResultOf<String> {
        let title =
            clean_label(title).ok_or_else(|| Fault::Invalid("a session name needs text".into()))?;
        self.open_session_arc()?
            .append_extension(
                crate::contracts::SESSION_OWNER.to_string(),
                crate::contracts::SESSION_TITLE_KIND.to_string(),
                serde_json::json!({ crate::contracts::SESSION_TITLE_KEY: title }),
            )
            .await?;
        Ok(title)
    }

    /// The open session's name, if it has one.
    pub async fn session_title(&self) -> ResultOf<Option<String>> {
        let session = self.open_session_arc()?;
        let record = session
            .view(session.confirmed_through())
            .latest(
                crate::contracts::SESSION_OWNER,
                crate::contracts::SESSION_TITLE_KEY,
            )
            .await?;
        Ok(record.as_ref().and_then(title_of))
    }

    /// The command that opens this session again, or opens the original of an
    /// unsaved rewind. `None` when there is nothing saved to come back to.
    pub fn resume_command(&self) -> Option<String> {
        let open = self.open_now()?;
        let id = match open.unsaved.lock().unwrap().as_ref() {
            Some(unsaved) => unsaved.lineage.parent.clone()?,
            None => open.id,
        };
        let mut command = format!("mote --session {}", shell_word(&id));
        if !self.state.lock().unwrap().default_store {
            command.push_str(" --store ");
            command.push_str(&shell_word(&self.cfg.store_root.to_string_lossy()));
        }
        Some(command)
    }

    /// What `/session` shows.
    pub async fn session_info(&self) -> ResultOf<String> {
        let title = self.session_title().await?;
        let id = self.session_id().unwrap_or_default();
        let session = self.open_session_arc()?;
        let appearance = self.session_appearance();
        let context = session.context_use().describe(
            appearance.context_window,
            self.window_source(),
            appearance.model.as_deref(),
        );
        let (totals, forked) = session.usage_totals().await?;
        let since = if forked { " · since the fork" } else { "" };
        Ok([
            format!("name       {}", title.as_deref().unwrap_or("none")),
            format!("session    {id}"),
            format!("directory  {}", self.directory().display()),
            format!("context    {context}"),
            format!("tokens     {}{since}", totals.describe()),
            format!(
                "store      {}",
                std::path::absolute(&self.cfg.store_root)
                    .unwrap_or_else(|_| self.cfg.store_root.clone())
                    .display()
            ),
            format!(
                "resume     {}",
                self.resume_command()
                    .filter(|_| !self.is_unsaved())
                    .unwrap_or_else(|| "nothing saved yet".to_string())
            ),
        ]
        .join("\n"))
    }

    fn is_unsaved(&self) -> bool {
        self.open_now()
            .is_some_and(|open| open.unsaved.lock().unwrap().is_some())
    }

    /// Whether the open session holds a prompt or a `!` command, so is worth
    /// coming back to.
    pub async fn has_prompt(&self) -> ResultOf<bool> {
        let session = self.open_session_arc()?;
        let through = session.confirmed_through();
        let mut cursor = 1;
        while cursor <= through {
            let page = session.page(self.session_id(), through, cursor, 64).await?;
            if page.records.iter().any(|record| {
                matches!(record.entry, Entry::User(_))
                    || ShellRecord::from_entry(&record.entry).is_some()
            }) {
                return Ok(true);
            }
            match page.next {
                Some(next) if next > cursor => cursor = next,
                _ => break,
            }
        }
        Ok(false)
    }

    /// Open the session picker once the terminal starts, filtered to `query`.
    pub fn request_session_picker(&self, query: String) {
        self.state.lock().unwrap().session_picker = Some(query);
    }

    /// Resume (or switch to) a session on a fresh VM, recovering its
    /// tail exactly once.
    pub async fn resume(&self, id: &str) -> ResultOf<SessionDescriptor> {
        let _op = self.try_op()?;
        self.enter(id, false, &Default::default()).await
    }

    /// Fork the current session at a confirmed boundary and enter
    /// the child on a fresh VM (no nested public call).
    ///
    /// The child starts with an empty queue, so a fork is refused while
    /// messages wait, before the store has heard of it.
    pub async fn fork(
        &self,
        through: Pos,
        directory_override: Option<PathBuf>,
    ) -> ResultOf<SessionDescriptor> {
        let _op = self.try_op()?;
        if let Some(reason) = queued_would_be_lost(self.port_queue().len()) {
            return Err(Fault::Invalid(reason));
        }
        let parent = self
            .session_id()
            .ok_or_else(|| Fault::Invalid("no session is open to fork".into()))?;
        self.ensure_vm().await?;
        let backend = self
            .state
            .lock()
            .unwrap()
            .backend
            .clone()
            .expect("backend installed by open_vm");
        let child = backend
            .fork(ForkRequest {
                parent: parent.clone(),
                through,
                directory_override,
                id: None,
            })
            .await?;
        self.enter(&child.id, false, &Default::default()).await
    }

    /// Reload: retire the VM (idle callbacks cancelled), shut the
    /// session down cleanly, and re-enter the same session on a
    /// fresh VM with tail recovery.
    ///
    /// The queue lives only in the session, so the new one would start without
    /// the messages that wait. A reload is refused until they ran or were
    /// removed.
    pub async fn reload(&self) -> ResultOf<()> {
        let _op = self.try_op()?;
        if let Some(reason) = queued_would_be_lost(self.port_queue().len()) {
            return Err(Fault::Invalid(reason));
        }
        let open = self
            .open_to_return_to()
            .await
            .ok_or_else(|| Fault::Invalid("no session is open to reload".into()))?;
        // Read the files again, and try the servers that failed.
        let connecting = match self.mcp_hub() {
            Some(hub) => Some(hub.sync(&self.directory(), true).await),
            None => None,
        };
        self.enter_again(&open).await?;
        // The new VM is the one to tell.
        if let Some(connecting) = connecting {
            self.warn_later(connecting);
        }
        Ok(())
    }

    /// Clean shutdown: session first (flush), then retire the VM.
    /// Best-effort under the operation guard.
    pub async fn shutdown(&self) {
        // Settle the active operation instead of abandoning it:
        // flagging shutdown makes the driving loop refuse
        // follow-up turns, and interrupting the active turn
        // fires its cancel token so dispatch stops, pending
        // operations get their grace, and final saving completes
        // before the interruption publishes. Acquiring the
        // operation guard afterwards therefore waits at most for
        // that grace plus final saving — never for fresh input:
        // EOF/headless exit reach here after their own loops end,
        // and an interactive turn still running was just
        // cancelled above. No new turn is started.
        self.state.lock().unwrap().shutting_down = true;
        if let Some(session) = self.session()
            && session.is_busy()
            && let Ok(attachment) = session.attach().await
            && let Some(turn) = attachment.snapshot.turn
        {
            // Ignored if the final step is already saving; the
            // original outcome then publishes normally and the
            // flag above still prevents any follow-up turn.
            let _ = session.interrupt(turn).await;
        }
        let _op = Arc::clone(&self.op_lock).lock_owned().await;
        self.shutdown_session().await;
        self.retire_vm();
        self.retired_processes_ended().await;
        if let Some(hub) = self.mcp_hub() {
            hub.stop_connecting().await;
        }
    }

    // -- turns --------------------------------------------------------

    /// Idle appender bound to one session epoch: after a switch it
    /// refuses (`Fault::Cancelled`) rather than appending into the new
    /// session through a stale adapter. `Fault::Busy` means only that a turn
    /// runs, so the append may be tried again.
    fn idle_appender(&self, epoch: u64, tracker: Option<AppendTracker>) -> Arc<dyn Appender> {
        let cell = Arc::clone(&self.session_cell);
        fn_appender(move |entry| {
            let cell = Arc::clone(&cell);
            let tracker = tracker.clone();
            Box::pin(async move {
                let session = {
                    let guard = cell.lock().unwrap();
                    match guard.as_ref() {
                        Some((cell_epoch, session)) if *cell_epoch == epoch => Arc::clone(session),
                        _ => return Err(Fault::Cancelled),
                    }
                };
                let pos = session.append_entry(entry).await?;
                if let Some(tracker) = &tracker {
                    tracker.lock().unwrap().push((Arc::clone(&session), pos));
                }
                Ok(pos)
            })
        })
    }

    /// `route`, with each request's images loaded just before it is sent.
    fn with_images(&self, mut route: ActiveRoute) -> ActiveRoute {
        let actions = self.provider_actions();
        route.model = Arc::new(ImageModel {
            inner: route.model,
            store: ImageStore::new(&self.cfg.store_root),
            accepts: Arc::new(move |connection, model| {
                actions
                    .as_ref()
                    .is_none_or(|actions| actions.accepts_images(connection, model))
            }),
        });
        route
    }

    fn current_route(&self) -> ResultOf<ActiveRoute> {
        self.state
            .lock()
            .unwrap()
            .route
            .clone()
            .ok_or_else(|| Fault::NoModel(connect::NO_MODEL.to_string()))
    }

    fn install_route(&self, prepared: PreparedRoute, key: ModelKey) {
        let route = self.with_images(ActiveRoute::keyed(prepared, key));
        let mut state = self.state.lock().unwrap();
        state.route = Some(route);
        state.unconnected = None;
        state.told_waiting = None;
    }

    /// For callbacks that fail while the turn goes on: the user hears of each
    /// failure once, and [`Self::diagnostics`] has it from then on.
    fn failure_report(&self, loaded: &Arc<Loaded>) -> ReportFailure {
        let loaded = Arc::clone(loaded);
        let new = Arc::clone(&self.turn_diagnostics);
        Arc::new(move |owner, message| {
            if loaded.report_failure(owner, &message) {
                new.lock()
                    .unwrap()
                    .push(Diagnostic::new(Some(owner.to_string()), message));
            }
        })
    }

    fn build_adapter(
        &self,
        loaded: &Loaded,
        session: &Arc<Session>,
        epoch: u64,
        appender: Arc<dyn Appender>,
        route: &ActiveRoute,
    ) -> ContextAdapter {
        let state = self.state.lock().unwrap();
        let mut adapter = ContextAdapter::new(
            loaded.host.clone(),
            loaded.selected(ROLE_CONTEXT_MANAGER).map(str::to_string),
            loaded.selected(ROLE_PROMPT_BUILDER).map(str::to_string),
            loaded.contributors().to_vec(),
            state.session_id.clone().unwrap_or_default(),
            route.address.model.clone(),
            route.address.connection.clone(),
            route.limits.clone(),
            state
                .direct_model
                .clone()
                .expect("direct model installed by open_vm"),
            appender,
        );
        if let Some(home) = &self.cfg.home {
            adapter = adapter.with_home(home.clone());
        }
        let session_for_check = Arc::clone(session);
        adapter
            .with_effort_route(route.effort.clone())
            .with_identity(state.identity.clone())
            .with_directory(state.directory.clone())
            .with_idle_appender(self.idle_appender(epoch, None))
            .with_idle_check(Arc::new(move || !session_for_check.is_busy()))
    }

    fn completion_hook(
        loaded: Arc<Loaded>,
        checks: Vec<CheckRef>,
        tools: CheckedTools,
        direct_model: Option<Arc<dyn DirectModel>>,
        connection_http: Option<Arc<dyn ConnectionHttp>>,
        report: ReportFailure,
    ) -> Option<crate::agent_loop::CompletionHook> {
        if checks.is_empty() {
            return None;
        }
        Some(Arc::new(move |turn, through, proposal| {
            let loaded = Arc::clone(&loaded);
            let checks = checks.clone();
            let tools = tools.clone();
            let direct_model = direct_model.clone();
            let connection_http = connection_http.clone();
            let report = Arc::clone(&report);
            Box::pin(async move {
                let generation = loaded.host.generation();
                let cancel = loaded.host.cancel_token();
                let mut services =
                    HostServices::new(generation, cancel.clone(), Arc::new(CharEstimator));
                services.history = Some(turn.view(through));
                services.appender = Some(turn_appender(Arc::clone(&turn)));
                services.tools = Some(Arc::new(tools) as Arc<dyn Tools>);
                services.direct_model = direct_model;
                services.connection_http = connection_http;
                let mut outcomes = Vec::new();
                for check in &checks {
                    let req = InvokeRequest::new(
                        generation,
                        cancel.clone(),
                        check.owner.clone(),
                        check.export.clone(),
                        CallbackKind::CompletionCheck,
                        vec![json!({ "text": proposal })],
                    )
                    .with_services(services.clone());
                    let result = loaded.host.invoke(req).await;
                    outcomes.push(CallbackOutcome {
                        owner: check.owner.clone(),
                        source: check.source.clone(),
                        result: match result {
                            Ok(value) => Ok(value.as_str().map(str::to_string)),
                            Err(fault) => Err(callback_error(&fault)),
                        },
                    });
                }
                let batch = collect_feedback(outcomes);
                // A thrown check is only a diagnostic attributed to
                // its owner (ADR 0055): it contributes no feedback
                // and triggers no extra step by itself.
                for failure in &batch.failures {
                    report(
                        &failure.owner,
                        format!(
                            "completion check {} failed: {}",
                            failure.source, failure.message
                        ),
                    );
                }
                drop(batch.failures);
                if batch.feedback.is_empty() {
                    Ok(CompletionCheck::Done)
                } else {
                    Ok(CompletionCheck::Feedback(batch.feedback))
                }
            })
        }))
    }

    /// Run one user turn end to end: prepare through the selected
    /// context manager + prompt builder, dispatch through checked /
    /// native / plugin tools, deliver accepted outcomes to listeners
    /// and gate the answer on independent completion checks.
    pub async fn turn(&self, text: String) -> ResultOf<()> {
        let op = self.try_op()?;
        let session = {
            let state = self.state.lock().unwrap();
            // Validate the full stack before accepting the entry:
            // `drive_loop` re-reads loaded/tools per turn, but a
            // missing VM/tools must fail here, not after submit.
            state
                .loaded
                .clone()
                .ok_or_else(|| Fault::Invalid("no VM is open".into()))?;
            let session = state
                .session
                .clone()
                .ok_or_else(|| Fault::Invalid("no session is open".into()))?;
            state
                .tools
                .clone()
                .ok_or_else(|| Fault::Invalid("no tools are installed".into()))?;
            session
        };
        // Refused before the prompt is accepted, so nothing is saved for it.
        self.require_model().await?;
        self.record_choices(&session).await?;
        let (turn_id, through, handle) = session.submit(text).await?;
        let pending = PendingTurn {
            turn: turn_id,
            through,
            handle,
        };
        // Same driven chain as the terminal port: follow-ups
        // queued concurrently (e.g. via `SessionPort::followup`)
        // during this turn are driven to completion here, under
        // the guard this call already holds.
        self.drive_loop(op, session, pending).await
    }

    /// Drive one already-accepted turn to completion: install the
    /// turn-bound tools/appender, run preparation hooks and the
    /// agent loop, and retire the VM/session on a save fault.
    /// Shared by `drive_loop`, which [`Self::turn`] and the
    /// terminal-port driver both use under the operation guard.
    async fn run_driven_turn(
        &self,
        loaded: &Arc<Loaded>,
        session: &Arc<Session>,
        tools: &CheckedTools,
        route: ActiveRoute,
        turn: Arc<dyn ActiveTurn>,
        through: Pos,
    ) -> ResultOf<()> {
        let loaded = Arc::clone(loaded);
        let session = Arc::clone(session);
        let tools = tools.clone();
        let direct_model = self.state.lock().unwrap().direct_model.clone();
        let connection_http = self.connection_http();
        tools.set_history(Some(session.live_view()));
        let turn_appender_arc = turn_appender(Arc::clone(&turn));
        tools.set_appender(Some(Arc::clone(&turn_appender_arc)));

        let adapter = self.build_adapter(
            &loaded,
            &session,
            self.session_epoch(),
            Arc::clone(&turn_appender_arc),
            &route,
        );
        let report = self.failure_report(&loaded);
        let adapter = Arc::new(adapter.with_report(Arc::clone(&report)));

        // Refresh the router's bounded history on every acceptance
        // (assistant reply and each tool outcome), so checks and
        // nested calls never see a view frozen at the first user
        // record of the turn.
        let assistant_tools = tools.clone();
        let assistant_session = Arc::clone(&session);
        let assistant_loaded = Arc::clone(&loaded);
        let after_assistant: crate::agent_loop::AssistantHook = Arc::new(move |_pos| {
            let assistant_tools = assistant_tools.clone();
            let assistant_session = Arc::clone(&assistant_session);
            let assistant_loaded = Arc::clone(&assistant_loaded);
            Box::pin(async move {
                assistant_tools.set_history(Some(assistant_session.live_view()));
                // Plugins hear of the turn and the reply before its calls run.
                assistant_loaded.events_heard().await;
                Ok(())
            })
        });

        let listener_session = Arc::clone(&session);
        let listener_loaded = Arc::clone(&loaded);
        let listener_tools = tools.clone();
        let listener_direct = direct_model.clone();
        let listener_http = connection_http.clone();
        let listener_turn = Arc::clone(&turn);
        let listener_report = Arc::clone(&report);
        let after_outcome: crate::agent_loop::OutcomeHook = Arc::new(move |call, outcome, pos| {
            let listener_loaded = Arc::clone(&listener_loaded);
            let listener_tools = listener_tools.clone();
            let listener_direct = listener_direct.clone();
            let listener_http = listener_http.clone();
            let listener_turn = Arc::clone(&listener_turn);
            let listener_report = Arc::clone(&listener_report);
            let session = Arc::clone(&listener_session);
            Box::pin(async move {
                let view = session.live_view();
                listener_tools.set_history(Some(Arc::clone(&view)));
                let listeners: Vec<_> = listener_loaded
                    .listeners()
                    .iter()
                    .filter(|listener| listener.event == "tool_result_accepted")
                    .cloned()
                    .collect();
                if listeners.is_empty() {
                    return Ok(());
                }
                listener_loaded.events_heard().await;
                let generation = listener_loaded.host.generation();
                let cancel = listener_loaded.host.cancel_token();
                let mut services =
                    HostServices::new(generation, cancel.clone(), Arc::new(CharEstimator));
                services.history = Some(view);
                services.appender = Some(turn_appender(listener_turn));
                services.tools = Some(Arc::new(listener_tools) as Arc<dyn Tools>);
                services.direct_model = listener_direct;
                services.connection_http = listener_http;
                let status = match outcome.status {
                    Status::Succeeded => "succeeded",
                    Status::Rejected => "rejected",
                    Status::Failed => "failed",
                    Status::Cancelled => "cancelled",
                    Status::Unresolved => "unresolved",
                };
                let payload = json!({
                    "outcome": serde_json::to_value(OutcomeData::from(&outcome))
                        .unwrap_or(serde_json::Value::Null),
                    "name": call.name,
                    "status": status,
                    "pos": pos,
                });
                for listener in &listeners {
                    let req = InvokeRequest::new(
                        generation,
                        cancel.clone(),
                        listener.owner.clone(),
                        listener.export.clone(),
                        CallbackKind::Event,
                        vec![payload.clone()],
                    )
                    .with_services(services.clone());
                    // A throwing listener is an attributed
                    // diagnostic only: it never fails the turn
                    // or stops later dispatch.
                    if let Err(fault) = listener_loaded.host.invoke(req).await
                        && !matches!(fault, Fault::Cancelled)
                    {
                        listener_report(
                            &listener.owner,
                            format!(
                                "event listener for 'tool_result_accepted' failed: {}",
                                callback_error(&fault)
                            ),
                        );
                    }
                }
                Ok(())
            })
        });

        let checks = loaded.checks().to_vec();
        let completion_check = Self::completion_hook(
            Arc::clone(&loaded),
            checks,
            tools.clone(),
            direct_model,
            connection_http,
            Arc::clone(&report),
        );
        let hooks = LoopHooks {
            prepare: adapter.clone() as Arc<dyn crate::contracts::Prepare>,
            after_assistant: Some(after_assistant),
            after_outcome: Some(after_outcome),
            completion_check,
            reply_filter: crate::extensions::reply_filter::LuaReplyFilter::new(
                loaded.host.clone(),
                loaded.reply_filters(),
                Arc::clone(&report),
            ),
            retry: *self.retry.lock().unwrap(),
        };
        // Box-pinned (not `tokio::pin!`) so the save-fault path can
        // actually drop the in-flight future — and with it the live
        // turn's session clone — instead of only a `Pin<&mut _>`.
        let mut running = Box::pin(crate::agent_loop::run_with(
            turn.clone(),
            through,
            Arc::clone(&route.model),
            Arc::new(tools.clone()) as Arc<dyn Tools>,
            hooks,
        ));
        let mut save_fault: Option<Fault> = None;
        let result = tokio::select! {
            result = &mut running => result,
            fault = session.save_failure() => {
                save_fault = Some(fault.clone());
                Err(fault)
            }
        };
        // A save fault can also surface through the running branch
        // (recording the accepted reply/outcome failed); either way
        // the session is finished and must be retired below.
        let save_fault = save_fault.or_else(|| match &result {
            Err(fault @ Fault::Save(_)) => Some(fault.clone()),
            _ => None,
        });
        if let Some(fault) = save_fault {
            let preparations = adapter.preparations();
            // Retire outstanding callbacks first, so a nested
            // dispatch parked inside a plugin tool cannot call
            // native tools past this point, then drop the turn
            // future (cancelling the parked dispatch) and tear the
            // session/VM down without waiting for `shutdown()`:
            // a later turn finds no session and cannot dispatch,
            // stale tool handles refuse as retired, and
            // `confirmed_through` still reports the last confirmed
            // position via the retained snapshot.
            self.begin_retirement();
            drop(running);
            drop(adapter);
            drop(turn);
            drop(session);
            self.finish_retirement().await;
            let mut state = self.state.lock().unwrap();
            state.last_preparations = preparations;
            let failures = std::mem::take(&mut *self.turn_diagnostics.lock().unwrap());
            state.diagnostics.extend(failures);
            return Err(fault);
        }
        let mut state = self.state.lock().unwrap();
        state.last_preparations = adapter.preparations();
        let failures = std::mem::take(&mut *self.turn_diagnostics.lock().unwrap());
        state.diagnostics.extend(failures);
        drop(state);
        result
    }

    // -- terminal-port driving -------------------------------------------
    //
    // The terminal acknowledges a prompt as soon as the session
    // accepts the user entry; driving the turn (and any queued
    // follow-up turns) happens in a spawned driver holding the
    // operation guard for the whole chain. Holding the guard means
    // life-cycle operations (`fork`/`reload`/`compact`, via the
    // registry or directly) report `Fault::Busy` while a turn runs
    // instead of tearing the session down mid-turn or deadlocking
    // behind it. Plugin/frontend commands do not take the guard and
    // stay available; the session inbox serializes them with the
    // turn (an idle append during a turn faults Busy inside the
    // callback, which is honest).

    fn open_session_arc(&self) -> ResultOf<Arc<Session>> {
        self.session()
            .ok_or_else(|| Fault::Invalid("no session is open".to_string()))
    }

    /// Drive `first` and then every follow-up turn the session
    /// hands over, until no accepted turn is waiting, returning how
    /// the last one ended (a save fault has already retired the
    /// VM/session inside `run_driven_turn`; an interruption
    /// returns `Fault::Cancelled`). The session identity is
    /// re-checked per turn: if a switch replaced the session,
    /// the pending turn belongs to the old one and driving stops
    /// successfully. A turn that cannot be set up is ended here as
    /// failed. A failed or interrupted turn leaves queued
    /// follow-ups held in the session, so nothing follows it unless the
    /// queue was resumed meanwhile, and a save fault starts nothing.
    /// Shared by `turn()` (which surfaces the error) and the spawned
    /// port driver (which ignores it: the failure was already published
    /// live).
    async fn drive_loop(
        &self,
        _op: tokio::sync::OwnedMutexGuard<()>,
        session: Arc<Session>,
        mut pending: PendingTurn,
    ) -> ResultOf<()> {
        let mut first = true;
        loop {
            let (loaded, tools) = {
                let state = self.state.lock().unwrap();
                let current = state
                    .session
                    .as_ref()
                    .map(|current| Arc::ptr_eq(current, &session))
                    .unwrap_or(false);
                if !current {
                    return Ok(());
                }
                (state.loaded.clone(), state.tools.clone())
            };
            if !first && self.state.lock().unwrap().shutting_down {
                return Ok(());
            }
            first = false;
            let setup = || {
                let loaded = loaded.ok_or_else(|| Fault::Invalid("no VM is open".to_string()))?;
                let tools =
                    tools.ok_or_else(|| Fault::Invalid("no tools are installed".to_string()))?;
                Ok::<_, Fault>((loaded, tools, self.current_route()?))
            };
            let ended = match setup() {
                Ok((loaded, tools, route)) => {
                    let handle = Arc::clone(&pending.handle);
                    self.run_driven_turn(&loaded, &session, &tools, route, handle, pending.through)
                        .await
                }
                // The agent loop never had this turn, so nothing else ends it
                // and the session would stay busy.
                Err(fault) => {
                    let failed = StepEnd::Failed(fault.clone());
                    let _ = pending.handle.end_step(failed).await;
                    Err(fault)
                }
            };
            if self.state.lock().unwrap().shutting_down {
                return ended;
            }
            match (session.take_next_turn().await, ended) {
                (Ok(Some(next)), _) => pending = next,
                (_, Err(fault)) | (Err(fault), Ok(())) => return Err(fault),
                (Ok(None), Ok(())) => return Ok(()),
            }
        }
    }

    /// Spawn the driver for an already-accepted pending turn,
    /// acquiring the operation guard inside the task so the caller
    /// is never blocked behind a finishing driver/life-cycle op.
    /// If only one driver ever waits, any extra kick finds no
    /// further pending turn when its turn comes.
    fn kick_driver(&self, session: Arc<Session>, pending: PendingTurn) {
        let Some(core) = self.weak_self().and_then(|weak| weak.upgrade()) else {
            return;
        };
        tokio::spawn(async move {
            let op = Arc::clone(&core.op_lock).lock_owned().await;
            let _ = core.drive_loop(op, session, pending).await;
        });
    }

    /// Port `prompt`: submit to the session (the acknowledgement is
    /// the accepted user entry) and spawn the driver. A busy
    /// session reports `Fault::Busy` without queueing anything.
    async fn submit_and_drive(&self, text: String) -> ResultOf<ControlReply> {
        self.refuse_during_shell()?;
        let op = match self.try_op() {
            Ok(guard) => guard,
            Err(Fault::Busy) => {
                // A driver or life-cycle op holds the guard. While
                // a turn is active the submit could only fail Busy,
                // so report that now instead of stalling the ack;
                // between turns the holder is exiting/finishing, so
                // wait for the guard, bounded by that holder.
                if self.is_busy() {
                    return Err(Fault::Busy);
                }
                Arc::clone(&self.op_lock).lock_owned().await
            }
            Err(fault) => return Err(fault),
        };
        let session = self.open_session_arc()?;
        self.require_model().await?;
        self.record_choices(&session).await?;
        let (turn_id, through, handle) = session.submit(text).await?;
        let pending = PendingTurn {
            turn: turn_id,
            through,
            handle,
        };
        let Some(core) = self.weak_self().and_then(|weak| weak.upgrade()) else {
            return Err(Fault::Invalid(
                "headless is shutting down; accepted turn cannot be driven".to_string(),
            ));
        };
        tokio::spawn(async move {
            let _ = core.drive_loop(op, session, pending).await;
        });
        Ok(ControlReply::Started(turn_id))
    }

    /// Port `followup`: queue in the session; when the session is
    /// idle nothing else would drive the queued turn, so kick the
    /// driver for the first accepted follow-up.
    async fn port_follow_up(&self, text: String) -> ResultOf<ControlReply> {
        self.refuse_during_shell()?;
        let session = self.open_session_arc()?;
        if !session.is_busy() {
            self.require_model().await?;
            self.record_choices(&session).await?;
        }
        let reply = session.follow_up(text).await?;
        if !session.is_busy()
            && let Ok(Some(pending)) = session.take_next_turn().await
        {
            self.kick_driver(Arc::clone(&session), pending);
        }
        Ok(reply)
    }

    /// Give the plugins of `loaded` the session opened as `epoch`: its folder
    /// a way to message its agent, and how to run others like it.
    fn link_session(&self, loaded: &Loaded, epoch: u64, directory: PathBuf) {
        let weak = self.weak_self();
        let send = move |message: AgentMessage, wake: bool| {
            let Some(core) = weak.as_ref().and_then(Weak::upgrade) else {
                return;
            };
            let session = match core.session_cell.lock().unwrap().as_ref() {
                Some((current, session)) if *current == epoch => Arc::clone(session),
                _ => return,
            };
            let from = message.from.clone();
            // Not in the task: two tasks can run in either order.
            let accepted = session.message(message, wake);
            tokio::spawn(async move {
                if accepted.await.is_ok() && wake && !session.is_busy() {
                    // Without a model the message waits for the next turn.
                    if let Err(fault) = core.require_model().await {
                        core.tell_waiting(&session, epoch, &from, &fault);
                    } else if !core.state.lock().unwrap().shutting_down
                        && let Ok(Some(pending)) = session.take_next_turn().await
                    {
                        core.kick_driver(session, pending);
                    }
                }
            });
        };
        let weak = self.weak_self();
        let programs = move |run: SessionRun| -> Pending<'static, ResultOf<Program>> {
            let core = weak.as_ref().and_then(Weak::upgrade);
            Box::pin(async move { core.ok_or(Fault::Cancelled)?.session_program(run).await })
        };
        let weak = self.weak_self();
        let models = move || -> Pending<'static, ResultOf<Vec<UsableModel>>> {
            let core = weak.as_ref().and_then(Weak::upgrade);
            Box::pin(async move { core.ok_or(Fault::Cancelled)?.usable_models().await })
        };
        let weak = self.weak_self();
        let queue = move || {
            let core = weak.as_ref().and_then(Weak::upgrade);
            core.map(|core| core.port_queue()).unwrap_or_default()
        };
        let weak = self.weak_self();
        let prompts = move |scope: PromptScope| -> Pending<'static, ResultOf<Vec<SavedPrompt>>> {
            let core = weak.as_ref().and_then(Weak::upgrade);
            Box::pin(async move { core.ok_or(Fault::Cancelled)?.prompts_in(scope).await })
        };
        let weak = self.weak_self();
        let change_queue = move |change: QueueChange| -> Pending<'static, ResultOf<Vec<String>>> {
            let core = weak.as_ref().and_then(Weak::upgrade);
            Box::pin(async move {
                core.ok_or(Fault::Cancelled)?
                    .port_change_queue(change)
                    .await
            })
        };
        loaded.set_session_link(SessionLink {
            directory,
            store_root: self.byte_store().map(|store| store.root().to_path_buf()),
            queue: Arc::new(queue),
            change_queue: Arc::new(change_queue),
            prompts: Arc::new(prompts),
            send: Arc::new(send),
            programs: Arc::new(programs),
            models: Arc::new(models),
        });
    }

    /// Models of connected connections, each once: the preferred ones, then
    /// the rest. The one in use is always there.
    async fn usable_models(&self) -> ResultOf<Vec<UsableModel>> {
        let mut keys: Vec<(String, String)> = Vec::new();
        if let Ok(actions) = self.require_provider_actions() {
            let entries = actions.list_models(false).await?;
            let known: Vec<ModelKey> = (entries.into_iter())
                .filter(|entry| entry.available)
                .map(|entry| entry.key)
                .collect();
            let mut preferred = actions.preferred()?;
            preferred.retain(|key| known.contains(key));
            let ordered = preferred.into_iter().chain(known);
            keys.extend(ordered.map(|key| (key.connection, key.model)));
        }
        let address = {
            let state = self.state.lock().unwrap();
            let route = state.route.as_ref();
            route.map(|route| {
                (
                    route.address.connection.clone(),
                    route.address.model.clone(),
                )
            })
        };
        if let Some(address) = address.as_ref().filter(|address| !keys.contains(address)) {
            keys.insert(0, address.clone());
        }
        // Two accounts of one connection offer the same models.
        let mut usable: Vec<UsableModel> = Vec::new();
        for (connection, model) in keys {
            if !(usable.iter()).any(|one| one.connection == connection && one.model == model) {
                usable.push(UsableModel {
                    current: address.as_ref() == Some(&(connection.clone(), model.clone())),
                    connection,
                    model,
                });
            }
        }
        Ok(usable)
    }

    /// The command line of a session another program drives. Unless `run` says
    /// otherwise, it uses the model, account and effort of the open session.
    async fn session_program(&self, run: SessionRun) -> ResultOf<Program> {
        let invalid = |message: &str| Fault::Invalid(message.to_string());
        let program = self.state.lock().unwrap().program.clone();
        let mut program = program.ok_or_else(|| invalid("this Mote cannot start another one"))?;
        let mut add = |name: &str, value: String| program.args.extend([name.to_string(), value]);
        let text = |path: PathBuf| {
            path.into_os_string()
                .into_string()
                .map_err(|path| Fault::Invalid(format!("the path is not text: {path:?}")))
        };
        add("--dir", text(run.directory)?);
        let store = run.store.unwrap_or_else(|| self.cfg.store_root.clone());
        add("--store", text(store)?);
        if let Some(session) = run.session {
            add("--session", session);
        }

        let active = self.active_model_key();
        let same_model = run.model.is_none();
        let key = match (run.connection, run.model) {
            (None, None) => active,
            (Some(_), None) => return Err(invalid("`connection` needs a `model`")),
            (connection, Some(model)) => {
                let connection = connection
                    .or_else(|| active.as_ref().map(|key| key.connection.clone()))
                    .ok_or_else(|| invalid("`model` needs a `connection`: none is in use"))?;
                let account = active
                    .filter(|key| key.connection == connection)
                    .and_then(|key| key.account);
                Some(ModelKey::new(connection, account, model))
            }
        };
        let effort = match run.effort {
            Some(effort) => Some(
                crate::commands::parse_effort_choice(&effort)
                    .map_err(|error| Fault::Invalid(format!("`effort`: {error:#}")))?,
            ),
            // What the next request here would use. Another model may not have
            // that level, and has a default of its own.
            None if same_model && key.is_some() => {
                let effective = self.effort_status().await?.next.effective;
                Some(effective.map_or(EffortChoice::ProviderDefault, EffortChoice::Level))
            }
            None => None,
        };
        if let Some(key) = key {
            add("--connection", key.connection);
            add("--model", key.model);
            if let Some(account) = key.account {
                add("--account", account);
            }
        }
        if let Some(effort) = effort {
            add("--effort", effort.to_string());
        }
        if let Some(identity) = run.identity {
            if identity.trim().is_empty() {
                return Err(invalid("`identity` must not be empty"));
            }
            add("--identity", identity);
        }
        program
            .args
            .extend(["--headless".to_string(), "--json".to_string()]);
        Ok(program)
    }

    /// Port `resume_followups`: unpause in the session; if that
    /// accepted a turn immediately, drive it.
    async fn port_resume_follow_ups(&self) -> ResultOf<()> {
        self.refuse_during_shell()?;
        let session = self.open_session_arc()?;
        if !session.is_busy() {
            self.require_model().await?;
        }
        if let Some(pending) = session.resume_follow_ups().await? {
            self.kick_driver(Arc::clone(&session), pending);
        }
        Ok(())
    }

    fn port_queue(&self) -> Vec<PendingInput> {
        self.session()
            .map(|session| session.queue())
            .unwrap_or_default()
    }

    /// Port `change_queue`. Only sending needs what a prompt needs.
    async fn port_change_queue(&self, change: QueueChange) -> ResultOf<Vec<String>> {
        let session = self.open_session_arc()?;
        if matches!(change, QueueChange::Send { .. }) {
            self.refuse_during_shell()?;
            if !session.is_busy() {
                self.require_model().await?;
                self.record_choices(&session).await?;
            }
        }
        let (texts, turn) = session.change_queue(change).await?;
        if let Some(turn) = turn {
            self.kick_driver(session, turn);
        }
        Ok(texts)
    }

    /// Manual compaction at idle: the selected manager summarizes
    /// through the injected direct model, the summary is appended
    /// through the idle appender, and this waits until that append
    /// is confirmed before returning its position.
    pub async fn compact(&self) -> ResultOf<Option<Pos>> {
        let _op = self.try_op()?;
        let (loaded, session, tools) = {
            let state = self.state.lock().unwrap();
            let loaded = state
                .loaded
                .clone()
                .ok_or_else(|| Fault::Invalid("no VM is open".into()))?;
            let session = state
                .session
                .clone()
                .ok_or_else(|| Fault::Invalid("no session is open".into()))?;
            let tools = state
                .tools
                .clone()
                .ok_or_else(|| Fault::Invalid("no tools are installed".into()))?;
            (loaded, session, tools)
        };
        self.require_model().await?;
        let route = self.current_route()?;
        let adapter = self.build_adapter(
            &loaded,
            &session,
            self.session_epoch(),
            self.idle_appender(self.session_epoch(), None),
            &route,
        );
        let through = session.confirmed_through();
        // Box-pinned for the same reason as in `turn`: the
        // save-fault path must be able to drop the in-flight
        // compaction future (and its session/adapter clones).
        // Scoped listing (dynamic filters included) runs inside
        // the same race against a save fault as the compaction
        // itself: dropping `running` abandons both.
        let listing_ctx = tools.context_for("compact", CancelToken::new());
        let tools_for_run = tools.clone();
        let view = session.view(through);
        let mut running = Box::pin(async move {
            let definitions = tools_for_run.definitions_scoped(&listing_ctx).await;
            adapter
                .compact_idle_with_tools(view, through, definitions)
                .await
        });
        let mut save_fault: Option<Fault> = None;
        let result = tokio::select! {
            result = &mut running => result,
            fault = session.save_failure() => {
                save_fault = Some(fault.clone());
                Err(fault)
            }
        };
        // A save fault can also surface through the running branch
        // (the summary append was refused) or from `wait_confirmed`
        // below; all three retire exactly like a failed turn.
        let save_fault = save_fault.or_else(|| match &result {
            Err(fault @ Fault::Save(_)) => Some(fault.clone()),
            _ => None,
        });
        if let Some(fault) = save_fault {
            self.begin_retirement();
            drop(running);
            drop(tools);
            drop(session);
            self.finish_retirement().await;
            return Err(fault);
        }
        let pos = result?;
        if let Some(pos) = pos {
            match session.wait_confirmed(pos).await {
                Ok(()) => {}
                Err(fault @ Fault::Save(_)) => {
                    self.begin_retirement();
                    drop(running);
                    drop(tools);
                    drop(session);
                    self.finish_retirement().await;
                    return Err(fault);
                }
                Err(fault) => return Err(fault),
            }
        }
        Ok(pos)
    }

    // -- command registry -----------------------------------------------
    //
    // Invocation is kept separate from literal turn submission: a
    // command never submits a chat entry through `turn`. The
    // registry `Arc` is cloned out of state and neither a session
    // handle nor the operation guard is held across the handler's
    // await, so a built-in `fork`/`reload` can tear the session down
    // (and `Arc::try_unwrap` it) while the invocation is in flight;
    // the life-cycle bindings take the operation guard themselves.

    /// Selected command definitions for the current VM generation
    /// (built-ins as resolved, plus committed plugin commands).
    /// Empty when no VM is open.
    pub fn command_definitions(&self) -> Vec<CommandDefinition> {
        self.command_registry()
            .map(|registry| registry.definitions().to_vec())
            .unwrap_or_default()
    }

    /// The selected definition for one command name, if any.
    pub fn command_definition(&self, name: &str) -> Option<CommandDefinition> {
        self.command_registry()
            .and_then(|registry| registry.definition(name).cloned())
    }

    /// Registry resolution diagnostics (conflicts, unknown explicit
    /// choices) for the current generation. The same messages are
    /// routed into [`Self::diagnostics`] at VM open.
    pub fn command_diagnostics(&self) -> Vec<String> {
        self.command_registry()
            .map(|registry| registry.diagnostics().to_vec())
            .unwrap_or_default()
    }

    /// Registry role conflicts for the current generation.
    pub fn command_conflicts(&self) -> Vec<CommandConflict> {
        self.command_registry()
            .map(|registry| registry.conflicts().to_vec())
            .unwrap_or_default()
    }

    /// Invoke a session-target command by name. Unknown names,
    /// frontend-target commands, unbound built-ins, and calls with
    /// no VM open report [`InvokeOutcome::Unavailable`]; too few
    /// arguments report [`InvokeOutcome::MissingArgs`].
    pub async fn invoke_command(
        &self,
        name: &str,
        arguments: Vec<String>,
    ) -> ResultOf<InvokeOutcome> {
        match self.command_registry() {
            Some(registry) => self.invoke_tracked(registry.invoke(name, &arguments)).await,
            None => Ok(InvokeOutcome::Unavailable),
        }
    }

    /// Run one registry invocation while tracking every position
    /// it appends through the idle appender, then wait for those
    /// positions to be confirmed before reporting the outcome.
    /// Acceptance is synchronous but the session writer confirms
    /// asynchronously, so without this barrier a command that
    /// appends (a plugin's `record_extension`) can report
    /// success — and a CLI can exit — before the entry is
    /// durable. The tracker is scoped to this invocation and
    /// holds session clones only for sessions actually appended
    /// to; no session is held across the handler itself, so a
    /// handler performing fork/reload switches untouched, stale
    /// appends already refuse on epoch, and pre-switch appends
    /// settle on the session they were accepted into (kept alive
    /// by the tracker until settled). A save fault while
    /// settling propagates (retiring the VM/session when it is
    /// still the current one, exactly like a failed turn).
    async fn invoke_tracked<T>(&self, run: impl Future<Output = ResultOf<T>>) -> ResultOf<T> {
        let tracker: AppendTracker = Arc::new(Mutex::new(Vec::new()));
        // Scoped to this invocation's polling only: the services
        // factory captures this tracker when dispatch builds the
        // callback's services, and no other invocation, completion,
        // or concurrent caller can observe or inherit it. If this
        // future is dropped mid-invocation, the scope and tracker
        // drop with it — nothing is registered anywhere to leak.
        let outcome = INVOCATION_APPENDS.scope(Arc::clone(&tracker), run).await;
        let settle = self.settle_tracked_appends(&tracker).await;
        match (outcome, settle) {
            (_, Err(fault @ Fault::Save(_))) => Err(fault),
            (Err(fault), _) => Err(fault),
            (_, Err(fault)) => Err(fault),
            (Ok(value), Ok(())) => Ok(value),
        }
    }

    /// Wait for every tracked append to confirm. On a save fault
    /// for the still-current session, retire the VM/session
    /// first (mirroring turn/compact handling) and propagate;
    /// a faulted session a fork/reload already replaced is only
    /// propagated, never allowed to retire its successor.
    async fn settle_tracked_appends(&self, tracker: &AppendTracker) -> ResultOf<()> {
        let mut entries = std::mem::take(&mut *tracker.lock().unwrap());
        while let Some((session, pos)) = entries.pop() {
            match session.wait_confirmed(pos).await {
                Ok(()) => {}
                Err(fault @ Fault::Save(_)) => {
                    let current = self
                        .session()
                        .map(|current| Arc::ptr_eq(&current, &session))
                        .unwrap_or(false);
                    if current {
                        self.begin_retirement();
                        drop(entries);
                        drop(session);
                        self.finish_retirement().await;
                    }
                    return Err(fault);
                }
                Err(fault) => return Err(fault),
            }
        }
        Ok(())
    }

    /// Invoke a frontend-target command, handing it the current
    /// composer draft so the handler may return a replacement.
    pub async fn invoke_frontend_command(
        &self,
        name: &str,
        arguments: Vec<String>,
        draft: Option<&str>,
    ) -> ResultOf<FrontendInvokeOutcome> {
        match self.command_registry() {
            Some(registry) => {
                self.invoke_tracked(registry.invoke_frontend(name, &arguments, draft))
                    .await
            }
            None => Ok(FrontendInvokeOutcome::Unavailable),
        }
    }

    /// Argument completions for a command, from the selected
    /// definition's static list or dynamic completer, run with
    /// services bound to the current session. Empty when no VM is
    /// open or the command offers no completions.
    pub async fn complete_command_argument(
        &self,
        name: &str,
        prefix: &str,
        preceding: Vec<String>,
    ) -> ResultOf<Vec<String>> {
        let Some(registry) = self.command_registry() else {
            return Ok(Vec::new());
        };
        let services = self.command_services()();
        registry
            .complete_argument(name, prefix, &preceding, services)
            .await
    }

    async fn append_model_selection(&self, session: &Session, key: &ModelKey) -> ResultOf<()> {
        let pos = session
            .append_entry(Entry::Extension(ExtensionEntry {
                owner: crate::contracts::MODEL_OWNER.to_string(),
                kind: "selected".to_string(),
                payload: json!({"selection": key}),
            }))
            .await?;
        session.wait_confirmed(pos).await
    }

    /// Connect the model of a session being entered: the launch model until
    /// the user picks one, else the carried one, the session's choice or the
    /// saved default. A restored choice is prepared without consulting the
    /// local catalog cache, so a missing or unavailable account yields the
    /// action's typed stub/failure instead of silently switching
    /// providers or spending credit.
    async fn restore_session_route(
        &self,
        session: &Session,
        read_history: bool,
        carried: Option<&ModelKey>,
    ) -> ResultOf<()> {
        if let Some(key) = self.launch_model() {
            // An explicit route wins. Connect it if the caller did not.
            let installed = self.state.lock().unwrap().route.is_some();
            if !installed && let Some(actions) = self.provider_actions() {
                // A failure is remembered and reported with the next prompt.
                let _ = self.connect(&actions, key).await;
            }
            return Ok(());
        }
        if let (Some(key), Some(actions)) = (carried, self.provider_actions()) {
            let prepared = actions.prepare_route(key).await?;
            self.install_route(prepared, key.clone());
            return Ok(());
        }
        let record = if !read_history {
            None
        } else {
            session
                .view(session.confirmed_through())
                .latest(crate::contracts::MODEL_OWNER, "selection")
                .await?
        };
        let key = match record {
            Some(record) => match record.entry {
                Entry::Extension(extension) if extension.kind == "selected" => Some(
                    serde_json::from_value::<ModelKey>(
                        extension.payload.get("selection").cloned().ok_or_else(|| {
                            Fault::Invalid("model selection history payload is invalid".into())
                        })?,
                    )
                    .map_err(|_| Fault::Invalid("model selection history key is invalid".into()))?,
                ),
                _ => {
                    return Err(Fault::Invalid(
                        "model selection history entry is invalid".into(),
                    ));
                }
            },
            None => None,
        };
        let key = match key {
            Some(key) => Some(key),
            None => match self.provider_actions() {
                Some(actions) => actions.default_model()?,
                None => None,
            },
        };
        let Some(key) = key else {
            return Ok(());
        };
        let actions = self
            .provider_actions()
            .ok_or_else(|| Fault::Invalid("provider management is not configured".to_string()))?;
        // The session opens even when its model cannot be connected: it can be
        // read, and a prompt says what is wrong.
        let _ = self.connect(&actions, key).await;
        Ok(())
    }

    /// Effort precedence at activation: launch override (initial
    /// activation only), then the selection the session is entered with, then
    /// the latest recorded selection at or before the confirmed position,
    /// then the application default. No record is written here.
    async fn restore_session_effort(
        &self,
        session: &Session,
        read_history: bool,
        carried: Option<EffortChoice>,
    ) -> ResultOf<()> {
        let launch = self.state.lock().unwrap().launch_effort.take();
        if let Some(choice) = launch {
            // Without a route there is nothing to check the level against; it
            // is mapped to a supported one when a model is connected.
            if self.state.lock().unwrap().route.is_some() {
                let support = self.current_effort_support();
                crate::effort::resolve_explicit(choice, &support).map_err(|error| {
                    Fault::Invalid(format!("effort {choice}: {error}; use `default`"))
                })?;
            }
            return session.restore_effort(choice).await;
        }
        if let Some(choice) = carried {
            return session.restore_effort(choice).await;
        }
        if !read_history {
            let choice = self.configured_effort_default()?;
            return session.restore_effort(choice).await;
        }
        let record = session
            .view(session.confirmed_through())
            .latest(
                crate::contracts::EFFORT_OWNER,
                crate::contracts::EFFORT_REQUESTED_KEY,
            )
            .await?;
        let Some(record) = record else {
            let choice = self.configured_effort_default()?;
            return session.restore_effort(choice).await;
        };
        let Entry::Extension(extension) = record.entry else {
            return Err(Fault::Invalid("effort history entry is invalid".into()));
        };
        let choice = extension
            .payload
            .get(crate::contracts::EFFORT_REQUESTED_KEY)
            .cloned()
            .ok_or_else(|| Fault::Invalid("effort history payload is invalid".into()))
            .and_then(|value| {
                serde_json::from_value::<crate::effort::EffortChoice>(value)
                    .map_err(|_| Fault::Invalid("effort history choice is invalid".into()))
            })?;
        session.restore_effort(choice).await
    }

    /// Default for a selection that has no record: the active model's saved
    /// default, then the global default, then the application default.
    fn configured_effort_default(&self) -> ResultOf<EffortChoice> {
        let key = self
            .state
            .lock()
            .unwrap()
            .route
            .as_ref()
            .and_then(|r| r.key.clone());
        if let Some(actions) = self.provider_actions() {
            if let Some(key) = key
                && let Some(choice) = actions.model_effort(&key)?
            {
                return Ok(choice);
            }
            if let Some(choice) = actions.effort_default()? {
                return Ok(choice);
            }
        }
        Ok(self.application_effort_default())
    }

    /// Explicit, persisted global default. Does not change the current selection.
    pub fn save_effort_default(&self, choice: EffortChoice) -> ResultOf<()> {
        self.require_provider_actions()?
            .save_effort_default(Some(choice))
    }

    /// Explicit, persisted default for the exact active model key. Does not
    /// change the current selection.
    pub fn save_model_effort(&self, choice: EffortChoice) -> ResultOf<()> {
        let key = self
            .state
            .lock()
            .unwrap()
            .route
            .as_ref()
            .and_then(|route| route.key.clone())
            .ok_or_else(|| Fault::Invalid("the active model has no saved-default key".into()))?;
        self.require_provider_actions()?
            .save_model_effort(&key, Some(choice))
    }

    /// Capability of the active route; unknown without an installed route.
    fn current_effort_support(&self) -> crate::effort::EffortSupport {
        match self.state.lock().unwrap().route.clone() {
            Some(route) => route.effort.support(&route.address.model),
            None => crate::effort::EffortSupport::Unknown,
        }
    }

    /// Application default: medium on routes with verified levels (visibly
    /// normalized to the supported set on restore), provider default elsewhere.
    fn application_effort_default(&self) -> EffortChoice {
        default_effort_for(&self.current_effort_support())
    }

    fn ensure_switch_idle(&self) -> ResultOf<()> {
        let (shutting_down, session) = {
            let state = self.state.lock().unwrap();
            (state.shutting_down, state.session.clone())
        };
        if shutting_down || session.is_some_and(|session| session.is_busy()) {
            return Err(Fault::Busy);
        }
        Ok(())
    }

    /// Snapshot and validate a model key, prepare its route, persist
    /// the session choice and only then swap identity + limits. Any
    /// failure leaves the old route active. Callers hold the
    /// operation guard so lifecycle changes cannot interleave.
    async fn apply_route_under_guard(
        &self,
        actions: &Arc<dyn ProviderActions>,
        key: ModelKey,
        save_default: bool,
    ) -> ResultOf<String> {
        self.ensure_switch_idle()?;
        let entries = actions.list_models(false).await?;
        match entries.iter().find(|entry| entry.key == key) {
            Some(entry) if !entry.available => {
                return Err(Fault::Invalid(format!(
                    "{} is unavailable — use /login or /models",
                    model_label(&key)
                )));
            }
            Some(_) => {}
            // A typed ID on a connection that does not list it.
            None if key.account.is_none()
                && actions.typed_model_connections()?.contains(&key.connection) => {}
            None => {
                return Err(Fault::Invalid(format!(
                    "{} is no longer configured — use /models",
                    model_label(&key)
                )));
            }
        }
        let prepared = actions.prepare_route(&key).await?;
        let previous_default = if save_default {
            Some(actions.default_model()?)
        } else {
            None
        };
        if save_default {
            actions.save_default(Some(&key))?;
        }
        if let Some(session) = self.session() {
            if let Err(fault) = self.append_model_selection(&session, &key).await {
                if save_default {
                    let _ = actions
                        .save_default(previous_default.as_ref().and_then(|value| value.as_ref()));
                }
                return Err(fault);
            }
            if let Some(id) = self.session_id() {
                actions.selection_committed(&id, &key);
            }
        }
        // Effort follows the target: its saved default wins; otherwise the
        // current requested session choice is kept and normalized by the
        // target's capability at resolution time.
        let target_effort = actions.model_effort(&key)?;
        self.install_route(prepared, key.clone());
        self.state.lock().unwrap().model_picked = true;
        if let (Some(choice), Some(session)) = (target_effort, self.session()) {
            let diagnostic = serde_json::json!({ "model": key.model });
            if let crate::contracts::EffortChange::Recorded(pos) =
                session.set_effort(choice, diagnostic).await?
            {
                session.wait_confirmed(pos).await?;
            }
        }
        Ok(if save_default {
            format!("model {} selected and saved as default", model_label(&key))
        } else {
            format!("model {} selected for this session", model_label(&key))
        })
    }

    /// Route identity and capability of the active route, plus its model.
    fn effort_route_identity(&self) -> (EffortRoute, String, crate::effort::EffortSupport) {
        match self.state.lock().unwrap().route.clone() {
            Some(route) => {
                let support = route.effort.support(&route.address.model);
                (route.effort, route.address.model, support)
            }
            None => (
                EffortRoute::unknown(),
                String::new(),
                crate::effort::EffortSupport::Unknown,
            ),
        }
    }

    fn effort_session(&self) -> ResultOf<Arc<Session>> {
        self.session()
            .ok_or_else(|| Fault::Invalid("no session is open".into()))
    }

    /// Effort state of the open session plus what the selected choice
    /// resolves to on the active route.
    pub async fn effort_status(&self) -> ResultOf<crate::contracts::EffortStatus> {
        let session = self.effort_session()?;
        let state = session.effort_state().await?;
        let (route, model, support) = self.effort_route_identity();
        let next = route
            .resolve(&model, state.selected, crate::effort::ResolveMode::Restored)
            .map_err(|_| Fault::Invalid("effort resolution failed".into()))?;
        Ok(crate::contracts::EffortStatus {
            state,
            support,
            next,
        })
    }

    /// Strict explicit selection for the open session, returning once the
    /// selection record is confirmed. Headless callers that need the applied
    /// value use this; interactive surfaces use [`HeadlessCore::request_effort`]
    /// so a held save never stalls input or cancellation.
    pub async fn set_effort(
        &self,
        choice: EffortChoice,
    ) -> ResultOf<crate::contracts::EffortChange> {
        let (session, change) = self.request_effort_recorded(choice).await?;
        if let crate::contracts::EffortChange::Recorded(pos) = change {
            session.wait_confirmed(pos).await?;
        }
        Ok(change)
    }

    /// Strict explicit selection that returns once the record is accepted.
    /// The selection shows as pending until its save is confirmed, then
    /// becomes the selected value; a failed save never applies it.
    pub async fn request_effort(
        &self,
        choice: EffortChoice,
    ) -> ResultOf<crate::contracts::EffortChange> {
        Ok(self.request_effort_recorded(choice).await?.1)
    }

    /// Validate against the active route and accept the record without
    /// waiting for confirmation. An unsupported level fails before anything
    /// is recorded; a no-op records nothing.
    async fn request_effort_recorded(
        &self,
        choice: EffortChoice,
    ) -> ResultOf<(Arc<Session>, crate::contracts::EffortChange)> {
        let session = self.effort_session()?;
        let (route, model, support) = self.effort_route_identity();
        let resolved = route
            .resolve(&model, choice, crate::effort::ResolveMode::Explicit)
            .map_err(|error| {
                Fault::Invalid(format!(
                    "effort {choice} rejected: {error:?} (support {support:?})"
                ))
            })?;
        let diagnostic = serde_json::json!({
            "model": model,
            "effective": resolved.effective,
        });
        let change = session.set_effort(choice, diagnostic).await?;
        Ok((session, change))
    }

    /// Session-only cycle through the supported levels of the active route,
    /// wrapping; provider default is never a cycle step. It steps from the
    /// newest accepted selection (pending or confirmed), so two quick presses
    /// move two steps. Returns once the record is accepted.
    pub async fn cycle_effort(&self) -> ResultOf<crate::contracts::EffortChange> {
        let session = self.effort_session()?;
        let (_, _, support) = self.effort_route_identity();
        let levels = support
            .levels()
            .ok_or_else(|| Fault::Invalid("effort is not available on this route".into()))?
            .levels()
            .to_vec();
        if levels.len() == 1 {
            return Err(Fault::Invalid(format!(
                "effort is fixed at {:?} on this route",
                levels[0]
            )));
        }
        let state = session.effort_state().await?;
        let current = state.pending.unwrap_or(state.selected);
        let next = next_effort_level(current, &levels);
        self.request_effort(EffortChoice::Level(next)).await
    }

    /// Launch-only effort (`--effort`). Validated strictly when a route is
    /// active; otherwise checked at activation. Writes no history record.
    pub fn set_launch_effort(&self, choice: EffortChoice) -> ResultOf<()> {
        let route_active = self.state.lock().unwrap().route.is_some();
        if route_active {
            let support = self.effort_route_identity().2;
            crate::effort::resolve_explicit(choice, &support).map_err(|error| {
                Fault::Invalid(format!("effort {choice}: {error}; use `default`"))
            })?;
        }
        self.state.lock().unwrap().launch_effort = Some(choice);
        Ok(())
    }

    /// Effort controls bound to one session and VM generation. Calls fail
    /// with `Fault::StaleTurn` once either has been retired.
    pub fn effort_control(
        &self,
        session_id: String,
        generation: crate::contracts::Generation,
    ) -> Arc<dyn crate::contracts::EffortControl> {
        Arc::new(ScopedEffort {
            core: self.weak_self().unwrap_or_default(),
            session_id,
            generation,
        })
    }

    pub async fn provider_overview(&self, refresh: bool) -> ResultOf<ProviderOverview> {
        let actions = self.require_provider_actions()?;
        let entries = actions.list_models(refresh).await?;
        let default_model = actions.default_model()?;
        let preferred = actions.preferred()?;
        let current_model = {
            let state = self.state.lock().unwrap();
            state.route.as_ref().map(|route| {
                route.key.clone().unwrap_or_else(|| {
                    ModelKey::new(
                        route.address.connection.clone(),
                        None,
                        route.address.model.clone(),
                    )
                })
            })
        };
        Ok(ProviderOverview {
            entries,
            default_model,
            preferred,
            current_model,
            typed: actions.typed_model_connections()?,
        })
    }

    pub async fn provider_select(&self, key: ModelKey, save_default: bool) -> ResultOf<String> {
        let _op = self.try_op()?;
        let actions = self.require_provider_actions()?;
        self.apply_route_under_guard(&actions, key, save_default)
            .await
    }

    pub async fn provider_cycle(&self) -> ResultOf<String> {
        let _op = self.try_op()?;
        self.ensure_switch_idle()?;
        let actions = self.require_provider_actions()?;
        let preferred = actions.preferred()?;
        if preferred.is_empty() {
            return Err(Fault::Invalid(
                "no preferred models — use /models to choose one".to_string(),
            ));
        }
        let current = {
            let state = self.state.lock().unwrap();
            state.route.as_ref().and_then(|route| route.key.clone())
        };
        let position = preferred
            .iter()
            .position(|key| Some(key) == current.as_ref());
        let next = match position {
            Some(index) if preferred.len() > 1 => (index + 1) % preferred.len(),
            _ => 0,
        };
        let key = preferred[next].clone();
        self.apply_route_under_guard(&actions, key, true).await
    }

    pub async fn provider_model(&self, arguments: Vec<String>) -> ResultOf<String> {
        let _op = self.try_op()?;
        self.ensure_switch_idle()?;
        let actions = self.require_provider_actions()?;
        let query = arguments.join(" ").trim().to_lowercase();
        if query.is_empty() {
            return Err(Fault::Invalid(
                "specify a model id; use /models to choose".to_string(),
            ));
        }
        let entries = actions.list_models(false).await?;
        let exact: Vec<_> = entries
            .iter()
            .filter(|entry| {
                entry.key.model.to_lowercase() == query
                    || model_label(&entry.key).to_lowercase() == query
            })
            .cloned()
            .collect();
        let matching: Vec<_> = if exact.is_empty() {
            entries
                .into_iter()
                .filter(|entry| {
                    let label = model_label(&entry.key);
                    let account = entry.account_label.clone().unwrap_or_default();
                    let haystack = format!(
                        "{label} {} {account} {}",
                        entry.provider, entry.key.connection
                    )
                    .to_lowercase();
                    haystack.contains(&query)
                })
                .collect()
        } else {
            exact
        };
        if matching.is_empty() {
            // `connection:model-id`, with the ID as typed.
            if let Some((connection, model)) = arguments.join(" ").trim().split_once(':')
                && !model.is_empty()
                && actions
                    .typed_model_connections()?
                    .iter()
                    .any(|typed| typed == connection)
            {
                let key = ModelKey::new(connection, None, model);
                return self.apply_route_under_guard(&actions, key, true).await;
            }
            return Err(Fault::Invalid(format!(
                "no model matches '{query}' — use /models"
            )));
        }
        if matching.len() > 1 {
            let choices = matching
                .iter()
                .map(|entry| model_label(&entry.key))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(Fault::Invalid(format!(
                "model '{query}' is ambiguous; use one of: {choices}"
            )));
        }
        let entry = &matching[0];
        if !entry.available {
            return Err(Fault::Invalid(format!(
                "{} is unavailable — use /login or /models",
                model_label(&entry.key)
            )));
        }
        let key = entry.key.clone();
        self.apply_route_under_guard(&actions, key, true).await
    }

    pub async fn provider_login(&self, arguments: Vec<String>) -> ResultOf<ProviderActionReply> {
        let actions = self.require_provider_actions()?;
        let reply = actions.login(arguments).await?;
        Ok(self.after_login(reply).await)
    }

    pub async fn provider_secret(&self, secret: String) -> ResultOf<ProviderActionReply> {
        let actions = self.require_provider_actions()?;
        let reply = actions.submit_secret(secret).await?;
        Ok(self.after_login(reply).await)
    }

    pub async fn provider_cancel_secret(&self) -> ResultOf<()> {
        let actions = self.require_provider_actions()?;
        actions.cancel_secret().await
    }

    pub async fn provider_logout(&self, arguments: Vec<String>) -> ResultOf<String> {
        let actions = self.require_provider_actions()?;
        let message = actions.logout(arguments).await?;
        self.drop_disconnected_route().await;
        Ok(message)
    }

    /// `/effort` arguments: show, select for this session, or save a
    /// default. Returns the status text. Unsupported levels are refused
    /// before anything is recorded; errors never touch the draft.
    pub async fn effort_command(&self, arguments: Vec<String>) -> ResultOf<String> {
        use crate::commands::{
            EffortCommand, effort_choice_label, effort_status_report, parse_effort_command,
        };
        let command = parse_effort_command(&arguments)
            .map_err(|error| Fault::Invalid(format!("{error:#}")))?;
        match command {
            EffortCommand::Show => Ok(effort_status_report(&self.effort_status().await?)),
            EffortCommand::Set(choice) => {
                let status = self.effort_status().await?;
                if let EffortChoice::Level(level) = choice {
                    match status.support.levels() {
                        Some(levels) if levels.contains(level) => {}
                        Some(levels) => {
                            let available = levels
                                .levels()
                                .iter()
                                .map(|v| effort_choice_label(EffortChoice::Level(*v)))
                                .collect::<Vec<_>>()
                                .join(", ");
                            return Err(Fault::Invalid(format!(
                                "effort {} is not available on this route; available: {available}",
                                effort_choice_label(choice)
                            )));
                        }
                        None => {
                            return Err(Fault::Invalid(
                                "effort is not available on this route".to_string(),
                            ));
                        }
                    }
                }
                let label = effort_choice_label(choice);
                match self.request_effort(choice).await? {
                    crate::contracts::EffortChange::Recorded(_) => {
                        Ok(format!("effort set to {label} for this session (saving)"))
                    }
                    crate::contracts::EffortChange::Unchanged => {
                        Ok(format!("effort is already {label}"))
                    }
                }
            }
            EffortCommand::SaveDefault(choice) => {
                self.save_effort_default(choice)?;
                Ok(format!(
                    "saved default effort {} for new sessions",
                    effort_choice_label(choice)
                ))
            }
            EffortCommand::SaveModel(choice) => {
                self.save_model_effort(choice)?;
                Ok(format!(
                    "saved effort {} for the active model",
                    effort_choice_label(choice)
                ))
            }
        }
    }

    fn window_source(&self) -> WindowSource {
        let key = self
            .state
            .lock()
            .unwrap()
            .route
            .as_ref()
            .and_then(|route| route.key.clone());
        match (self.provider_actions(), key) {
            (Some(actions), Some(key)) => actions.window_source(&key),
            _ => WindowSource::Stated,
        }
    }

    /// Cached read-only appearance metadata for the live terminal footer:
    /// the current directory, git branch (cached per directory), route
    /// identity, configured context window and how much of it the last
    /// request used, as far as its provider said.
    pub fn session_appearance(&self) -> crate::terminal::frontend::session_port::SessionAppearance {
        let window_source = self.window_source();
        let (directory, provider, model, context_window) = {
            let state = self.state.lock().unwrap();
            let directory = state.directory.clone();
            let route = state.route.as_ref();
            let provider = route.map(|route| {
                route
                    .key
                    .as_ref()
                    .map(|key| key.connection.clone())
                    .unwrap_or_else(|| route.address.connection.clone())
            });
            let model = route.map(|route| {
                route
                    .key
                    .as_ref()
                    .map(|key| key.model.clone())
                    .unwrap_or_else(|| route.address.model.clone())
            });
            let context_window = route
                .map(|route| route.limits.window as u64)
                .filter(|window| *window > 0 && window_source != WindowSource::Unknown);
            (directory, provider, model, context_window)
        };
        let branch = {
            let mut cache = self.branch_cache.lock().unwrap();
            let needs_refresh = cache
                .as_ref()
                .is_none_or(|(cached_dir, _)| *cached_dir != directory);
            if needs_refresh {
                *cache = Some((directory.clone(), read_git_branch(&directory)));
            }
            cache.as_ref().and_then(|(_, branch)| branch.clone())
        };
        let context = self
            .session()
            .map(|session| session.context_use())
            .unwrap_or_default();
        crate::terminal::frontend::session_port::SessionAppearance {
            cwd: Some(directory.to_string_lossy().into_owned()),
            branch,
            provider,
            model,
            context_window,
            context_used: context.tokens(),
            context_unknown: context.unknown(),
            effort: Default::default(),
        }
    }
}

/// The open session, as needed to enter it again.
struct OpenNow {
    id: String,
    fresh: bool,
    unsaved: UnsavedSession,
    /// What to enter it with, where its history would give something else.
    choices: rewind::Choices,
}

/// An empty session, not saved yet.
fn unsaved(id: String, directory: PathBuf) -> SessionDescriptor {
    SessionDescriptor {
        id,
        directory,
        ..SessionDescriptor::default()
    }
}

/// Fill in the name and preview of a session whose store does not list them.
async fn read_labels(
    backend: &LuaSessionBackend,
    descriptor: &mut SessionDescriptor,
) -> ResultOf<()> {
    let named = backend
        .latest(
            &descriptor.id,
            descriptor.confirmed,
            crate::contracts::SESSION_OWNER,
            crate::contracts::SESSION_TITLE_KEY,
        )
        .await?;
    descriptor.title = named.as_ref().and_then(title_of);
    let page = backend
        .read(&descriptor.id, 1, descriptor.confirmed.min(8))
        .await?;
    // The first prompt, or else the first command the user ran.
    let prompt = page.records.iter().find_map(|record| match &record.entry {
        Entry::User(text) => Some(text.clone()),
        _ => None,
    });
    descriptor.preview = prompt.or_else(|| {
        page.records
            .iter()
            .find_map(|record| ShellRecord::from_entry(&record.entry))
            .map(|run| format!("!{}", run.command))
    });
    Ok(())
}

/// The first prompt a fork added after its fork point. Forks of one
/// conversation share its name and first prompt, so this tells them apart.
async fn first_own_prompt(
    backend: &LuaSessionBackend,
    descriptor: &SessionDescriptor,
) -> Option<String> {
    let lineage = &descriptor.lineage;
    let first = lineage
        .forked_through
        .filter(|_| lineage.parent.is_some())?
        + 1;
    if first > descriptor.confirmed {
        return None;
    }
    let last = descriptor.confirmed.min(first + 7);
    let page = backend.read(&descriptor.id, first, last).await.ok()?;
    page.records
        .into_iter()
        .find_map(|record| match record.entry {
            Entry::User(text) => first_line(&text),
            _ => None,
        })
}

fn title_of(record: &crate::contracts::Record) -> Option<String> {
    match &record.entry {
        Entry::Extension(extension) => extension
            .payload
            .get(crate::contracts::SESSION_TITLE_KEY)
            .and_then(|title| title.as_str())
            .map(str::to_string),
        _ => None,
    }
}

/// `text` as one shell word, quoted only when it needs to be.
fn shell_word(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// Read `HEAD` from a repository or linked worktree without invoking git.
/// The result is cached by the caller per directory, so this never runs on
/// the terminal frame path.
fn read_git_branch(directory: &std::path::Path) -> Option<String> {
    let dot_git = directory.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        let contents = std::fs::read_to_string(&dot_git).ok()?;
        let target = contents.trim().strip_prefix("gitdir:")?.trim();
        let path = std::path::Path::new(target);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            directory.join(path)
        }
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    if let Some(reference) = head.strip_prefix("ref:") {
        let reference = reference.trim();
        Some(
            reference
                .strip_prefix("refs/heads/")
                .unwrap_or(reference)
                .to_string(),
        )
    } else if head.is_empty() {
        None
    } else {
        Some(head.chars().take(12).collect())
    }
}

/// Production terminal port over the persistent headless.
///
/// `attach`/`page`/`invoke` delegate to the session/registry
/// without holding the operation guard; `prompt` is acknowledged
/// on acceptance and driven by a spawned driver (see
/// `drive_loop`); `steer`/`followup`/`interrupt` are the session's
/// own inbox controls, so unmatched controls error and the
/// terminal keeps the draft. `Arc<PersistentHeadless>` is supplied
/// to `terminal::run_terminal`/`run_real`.
impl crate::terminal::SessionPort for PersistentHeadless {
    fn attach(&self) -> crate::contracts::Pending<'_, ResultOf<crate::terminal::Attached>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move {
            let session = core.open_session_arc()?;
            let attachment = session.attach().await?;
            Ok(crate::terminal::Attached {
                snapshot: attachment.snapshot,
                source: Box::new(crate::terminal::ReceiverSource(attachment.receiver)),
            })
        })
    }

    fn page(
        &self,
        session: Option<crate::contracts::SessionId>,
        through: Pos,
        cursor: Pos,
        limit: usize,
    ) -> Pending<'_, ResultOf<crate::contracts::Page>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move {
            let handle = core.open_session_arc()?;
            handle.page(session, through, cursor, limit).await
        })
    }

    fn invoke(&self, name: &str, arguments: Vec<String>) -> Pending<'_, ResultOf<InvokeOutcome>> {
        let core = Arc::clone(&self.core);
        let name = name.to_string();
        Box::pin(async move { core.invoke_command(&name, arguments).await })
    }

    fn mcp_overview(&self) -> Pending<'_, ResultOf<McpOverview>> {
        Box::pin(async { Ok(self.core.managed_mcp()?.overview().await) })
    }

    fn mcp_overview_after(&self, seen: McpOverview) -> Pending<'_, ResultOf<McpOverview>> {
        Box::pin(async move { Ok(self.core.managed_mcp()?.overview_after(&seen).await) })
    }

    fn mcp_action(
        &self,
        action: McpAction,
        name: String,
        review: Option<McpReview>,
    ) -> Pending<'_, ResultOf<()>> {
        Box::pin(async move {
            let reply = self
                .core
                .managed_mcp()?
                .run_action(action, &name, review.as_ref())
                .await
                .map_err(|error| Fault::Invalid(format!("{error:#}")))?;
            self.core.notice_mcp_reply(reply);
            Ok(())
        })
    }

    fn command_definitions(&self) -> Pending<'_, ResultOf<Vec<CommandDefinition>>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { Ok(core.command_definitions()) })
    }

    fn complete_argument(
        &self,
        name: &str,
        prefix: &str,
        preceding: Vec<String>,
    ) -> Pending<'_, ResultOf<Vec<String>>> {
        let core = Arc::clone(&self.core);
        let name = name.to_string();
        let prefix = prefix.to_string();
        Box::pin(async move {
            core.complete_command_argument(&name, &prefix, preceding)
                .await
        })
    }

    fn ui_command(
        &self,
        name: &str,
        arguments: Vec<String>,
        draft: String,
    ) -> Pending<'_, ResultOf<Option<String>>> {
        let core = Arc::clone(&self.core);
        let name = name.to_string();
        Box::pin(async move {
            match core
                .invoke_frontend_command(&name, arguments, Some(&draft))
                .await?
            {
                FrontendInvokeOutcome::Handled { replacement_draft } => Ok(replacement_draft),
                FrontendInvokeOutcome::MissingArgs => {
                    Err(Fault::Invalid(format!("/{name} needs arguments")))
                }
                FrontendInvokeOutcome::Unavailable => {
                    Err(Fault::Invalid(format!("/{name} unavailable")))
                }
            }
        })
    }

    fn prompt(&self, text: String) -> Pending<'_, ResultOf<ControlReply>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.submit_and_drive(text).await })
    }

    fn steer(
        &self,
        turn: crate::contracts::TurnId,
        text: String,
    ) -> Pending<'_, ResultOf<ControlReply>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move {
            let session = core.open_session_arc()?;
            session.steer(turn, text).await
        })
    }

    fn followup(&self, text: String) -> Pending<'_, ResultOf<ControlReply>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.port_follow_up(text).await })
    }

    fn retry_turn(&self) -> Pending<'_, ResultOf<ControlReply>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.retry_and_drive().await })
    }

    fn interrupt(&self, turn: crate::contracts::TurnId) -> Pending<'_, ResultOf<ControlReply>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move {
            let session = core.open_session_arc()?;
            session.interrupt(turn).await
        })
    }

    fn resume_followups(&self) -> Pending<'_, ResultOf<()>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.port_resume_follow_ups().await })
    }

    fn run_shell(
        &self,
        shell: ShellCommand,
        cancel: CancelToken,
        sink: ShellOutputSink,
    ) -> Pending<'_, ResultOf<ShellDone>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.run_shell(shell, cancel, sink).await })
    }

    fn save_notice(
        &self,
        payload: serde_json::Value,
    ) -> Pending<'_, ResultOf<crate::contracts::Pos>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.open_session_arc()?.record_notice(payload).await })
    }

    fn queue(&self) -> Vec<PendingInput> {
        self.core.port_queue()
    }

    fn change_queue(&self, change: QueueChange) -> Pending<'_, ResultOf<Vec<String>>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.port_change_queue(change).await })
    }

    fn provider_overview(&self, refresh: bool) -> Pending<'_, ResultOf<ProviderOverview>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.provider_overview(refresh).await })
    }

    fn provider_select(&self, key: ModelKey, save_default: bool) -> Pending<'_, ResultOf<String>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.provider_select(key, save_default).await })
    }

    fn provider_cycle(&self) -> Pending<'_, ResultOf<String>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.provider_cycle().await })
    }

    fn effort_status(&self) -> Pending<'_, ResultOf<crate::contracts::EffortStatus>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.effort_status().await })
    }

    fn effort_command(&self, arguments: Vec<String>) -> Pending<'_, ResultOf<String>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.effort_command(arguments).await })
    }

    fn provider_model(&self, arguments: Vec<String>) -> Pending<'_, ResultOf<String>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.provider_model(arguments).await })
    }

    fn provider_login(&self, arguments: Vec<String>) -> Pending<'_, ResultOf<ProviderActionReply>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.provider_login(arguments).await })
    }

    fn provider_secret(&self, secret: String) -> Pending<'_, ResultOf<ProviderActionReply>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.provider_secret(secret).await })
    }

    fn provider_cancel_secret(&self) -> Pending<'_, ResultOf<()>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.provider_cancel_secret().await })
    }

    fn provider_logout(&self, arguments: Vec<String>) -> Pending<'_, ResultOf<String>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.provider_logout(arguments).await })
    }

    fn session_id(&self) -> Option<crate::contracts::SessionId> {
        HeadlessCore::session_id(&self.core)
    }

    fn ui_host(&self) -> Option<std::sync::Arc<crate::extensions::host::Loaded>> {
        // Delegate to the inherent snapshot accessor: a clone of
        // the installed `Arc<Loaded>` (a fresh identity after any
        // reload/fork/resume), taken without holding the state lock.
        PersistentHeadless::ui_host(self)
    }

    fn session_appearance(&self) -> crate::terminal::frontend::session_port::SessionAppearance {
        HeadlessCore::session_appearance(&self.core)
    }

    fn model_missing(&self) -> Option<String> {
        HeadlessCore::model_missing(&self.core)
    }

    fn session_fresh(&self) -> bool {
        HeadlessCore::session_fresh(&self.core)
    }

    fn session_rows(&self, all_directories: bool) -> Pending<'_, ResultOf<Vec<SessionRow>>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.session_rows(all_directories).await })
    }

    fn saved_prompts(&self, all_directories: bool) -> Pending<'_, ResultOf<Vec<SavedPrompt>>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.saved_prompts(all_directories).await })
    }

    fn session_switch(&self, id: crate::contracts::SessionId) -> Pending<'_, ResultOf<()>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.switch_session(&id).await.map(|_| ()) })
    }

    fn session_new(&self, title: Option<String>) -> Pending<'_, ResultOf<()>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.new_session(title).await.map(|_| ()) })
    }

    fn session_name(&self, title: Option<String>) -> Pending<'_, ResultOf<String>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move {
            match title {
                Some(title) => {
                    let title = core.rename_session(&title).await?;
                    Ok(format!("session named: {title}"))
                }
                None => Ok(match core.session_title().await? {
                    Some(title) => format!("session name: {title}"),
                    None => "this session has no name · /name TEXT sets one".to_string(),
                }),
            }
        })
    }

    fn session_info(&self) -> Pending<'_, ResultOf<String>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.session_info().await })
    }

    fn rewind_targets(&self) -> Pending<'_, ResultOf<Vec<RewindTarget>>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.rewind_targets().await })
    }

    fn session_rewind(&self, prompt: Pos) -> Pending<'_, ResultOf<Rewound>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.rewind(prompt).await })
    }

    fn take_session_picker(&self) -> Option<String> {
        self.core.state.lock().unwrap().session_picker.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{
        DirectRequest, Limits, Model, ModelAddress, ModelError, Preview, Reply,
    };
    use crate::runtime::FixedResolver;
    use std::collections::VecDeque;

    struct RecordingDirectModel {
        seen: Mutex<Option<Option<String>>>,
    }

    impl DirectModel for RecordingDirectModel {
        fn request(
            &self,
            req: DirectRequest,
            _cancel: CancelToken,
        ) -> Pending<'_, ResultOf<Reply>> {
            *self.seen.lock().unwrap() = Some(req.model.clone());
            Box::pin(async {
                Ok(Reply {
                    thinking: String::new(),
                    sources: Vec::new(),
                    effort: None,
                    replay: None,

                    usage: None,
                    metadata: None,
                    text: "ok".to_string(),
                    calls: Vec::new(),
                })
            })
        }
    }

    fn direct_request() -> DirectRequest {
        DirectRequest {
            web_search: false,
            effort: None,
            model: None,
            input: Vec::new(),
            tools: Vec::new(),
        }
    }

    #[tokio::test]
    async fn direct_requests_without_a_model_use_the_conversation_alias_if_any() {
        for alias in [None, Some("conversation".to_string())] {
            let recording = Arc::new(RecordingDirectModel {
                seen: Mutex::new(None),
            });
            let model = ConversationAliasModel {
                inner: Arc::clone(&recording) as Arc<dyn DirectModel>,
                alias: alias.clone(),
            };
            model
                .request(direct_request(), CancelToken::new())
                .await
                .unwrap();
            assert_eq!(*recording.seen.lock().unwrap(), Some(alias));
        }
    }

    /// Scripted model capturing every request's debug text.
    struct CaptureModel {
        replies: Mutex<VecDeque<String>>,
        seen: Mutex<Vec<String>>,
    }

    impl CaptureModel {
        fn new(texts: &[&str]) -> Arc<CaptureModel> {
            Arc::new(CaptureModel {
                replies: Mutex::new(texts.iter().map(|t| t.to_string()).collect()),
                seen: Mutex::new(Vec::new()),
            })
        }
    }

    impl Model for CaptureModel {
        fn attempt(
            &self,
            req: Arc<crate::contracts::Request>,
            _cancel: CancelToken,
            _emit: Arc<dyn Fn(Preview) + Send + Sync>,
        ) -> Pending<'_, Result<Reply, ModelError>> {
            let text = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected extra model attempt");
            self.seen.lock().unwrap().push(format!("{:?}", req.input));
            Box::pin(async move {
                Ok(Reply {
                    thinking: String::new(),
                    sources: Vec::new(),
                    effort: None,
                    replay: None,
                    usage: None,
                    metadata: None,
                    text,
                    calls: Vec::new(),
                })
            })
        }
    }

    /// Fork enters the child on a fresh VM: the child's guidance
    /// cache is rebuilt from disk (decision 0072: parent closures /
    /// caches never cross into the child), and `ui_host()` exposes
    /// the new generation's `Loaded`.
    #[tokio::test]
    async fn fork_enters_fresh_vm_and_rebuilds_cached_guidance() {
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("work");
        let store_root = root.path().join("store");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&store_root).unwrap();
        std::fs::write(work.join("AGENTS.md"), "guides-v1-token\n").unwrap();
        let model = CaptureModel::new(&["one", "two", "child"]);
        let hl = PersistentHeadless::new(PersistentConfig {
            init: None,
            home: None,
            store_root: store_root.clone(),
            directory: work.clone(),
            route: Some(PreparedRoute {
                model: model.clone() as Arc<dyn Model>,
                resolver: Arc::new(FixedResolver::new(ModelAddress {
                    model: "scripted".to_string(),
                    connection: "scripted".to_string(),
                })),
                limits: Limits {
                    window: 100_000,
                    reserve: 1_000,
                    framing: 100,
                },
                effort: EffortRoute::unknown(),
            }),
            model_alias: None,
            observe: Arc::new(|_, _| {}),
        });
        assert!(hl.ui_host().is_none(), "no VM before first session");
        hl.create("s1").await.unwrap();
        let parent_host = hl.ui_host().expect("VM opened");
        hl.turn("first".to_string()).await.unwrap();
        std::fs::write(work.join("AGENTS.md"), "guides-v2-token\n").unwrap();
        hl.turn("second".to_string()).await.unwrap();
        let seen = model.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert!(seen[0].contains("guides-v1-token"), "{}", seen[0]);
        // Same VM: guidance cache still serves v1.
        assert!(seen[1].contains("guides-v1-token"), "{}", seen[1]);
        assert!(!seen[1].contains("guides-v2-token"), "{}", seen[1]);
        let through = hl.confirmed_through();
        let child = hl.fork(through, None).await.unwrap();
        assert_ne!(child.id, "s1");
        let child_host = hl.ui_host().expect("child VM opened");
        assert!(
            !Arc::ptr_eq(&parent_host, &child_host),
            "fork must install a fresh Loaded"
        );
        hl.turn("child turn".to_string()).await.unwrap();
        let seen = model.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 3);
        // Fresh VM: cache rebuilt from disk, so v2 (not cached v1).
        assert!(seen[2].contains("guides-v2-token"), "{}", seen[2]);
        assert!(!seen[2].contains("guides-v1-token"), "{}", seen[2]);
        hl.shutdown().await;
    }

    /// Clients read the failures once they see that a turn has ended, which is
    /// a moment before [`PersistentHeadless::turn`] returns.
    #[tokio::test]
    async fn a_failed_callback_is_known_before_its_turn_returns() {
        let root = tempfile::tempdir().unwrap();
        let hl = PersistentHeadless::new(PersistentConfig {
            init: None,
            home: None,
            store_root: root.path().join("store"),
            directory: root.path().to_path_buf(),
            route: None,
            model_alias: None,
            observe: Arc::new(|_, _| {}),
        });
        hl.create("s1").await.unwrap();
        let before = hl.diagnostics().len();
        let report = hl.failure_report(&hl.ui_host().unwrap());
        report("a.plugin", "no guidance today".to_string());
        report("a.plugin", "no guidance today".to_string());
        let known = hl.diagnostics();
        assert_eq!(known.len(), before + 1, "{known:?}");
        assert_eq!(known[before].owner.as_deref(), Some("a.plugin"));
        assert_eq!(known[before].message, "no guidance today");
        hl.shutdown().await;
    }
}

#[cfg(test)]
mod effort_cycle_tests {
    use super::{EffortChoice, EffortLevel, next_effort_level};
    use EffortLevel::{High, Low, Max, Medium, Off, XHigh};

    #[test]
    fn cycling_advances_from_the_effective_level() {
        let levels = [Off, Low, High, Max];
        let next = |choice| next_effort_level(choice, &levels);
        assert_eq!(next(EffortChoice::ProviderDefault), Off);
        assert_eq!(next(EffortChoice::Level(Low)), High);
        assert_eq!(next(EffortChoice::Level(Max)), Off);
        // Medium runs as high here, so one press must leave high.
        assert_eq!(next(EffortChoice::Level(Medium)), Max);
        // Above every supported level: runs as the highest, so wrap.
        assert_eq!(
            next_effort_level(EffortChoice::Level(XHigh), &[Off, High]),
            Off
        );
    }
}

#[cfg(test)]
mod connection_account_tests {
    use super::*;

    #[test]
    fn tags_only_matching_connection() {
        let mut req = ConnectionHttpRequest {
            connection: "chatgpt".to_string(),
            url: "https://chatgpt.com/backend-api/wham/usage".to_string(),
            account: None,
        };
        let key = ModelKey::new("chatgpt", Some("local-acct".to_string()), "gpt-5");
        tag_connection_account(&mut req, Some(&key));
        assert_eq!(req.account.as_deref(), Some("local-acct"));

        let mut other = ConnectionHttpRequest {
            connection: "other".to_string(),
            url: "https://example.com/usage".to_string(),
            account: None,
        };
        tag_connection_account(&mut other, Some(&key));
        assert_eq!(other.account, None);
    }
}
