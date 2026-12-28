//! Lua VM host: the single owner of one `mlua::Lua` instance.
//!
//! Invariants this implementation upholds:
//! - Exactly one `mlua::Lua` (Lua 5.4 via features `lua54,vendored,async,serde,send`)
//!   is created
//!   during [`load`] and moved to the owner task spawned by
//!   `runtime::spawn_owner`; it is never shared. Outstanding callback
//!   futures are multiplexed by the owner task, and dropping a callback
//!   future is its cancellation.
//! - Specs, enablement, options and explicit role choices are resolved
//!   *before* any `setup(opts)` runs (see `extensions::resolve_role`);
//!   disabled owners never run; a failed setup discards that owner's
//!   pending registrations and reports owner+error. Inline `init.lua`
//!   registrations follow the same transactional rules under owner
//!   `init`. Files that are not named (or explicitly imported) never
//!   load: there is no directory scan.
//! - Each plugin entry evaluates in a private globals table whose only extra
//!   bindings are its own `mote` table and metatable access to the standard
//!   globals (`package`, standard `require`). Mote inserts a `package.searchers`
//!   entry after preload and before the standard filesystem searchers for exact
//!   embedded keys and explicit relative `./x.lua`/`../x.lua` modules;
//!   conventional module names reach the ordinary Lua package loader so
//!   package.path/package.cpath native modules work. Extensions are trusted:
//!   loading native modules grants in-process native access (no sandbox),
//!   while the debug library stays excluded. The public `mote` API is installed from
//!   `req.services` for each invoke: read-only `mote.history` over
//!   `services.history`, `mote.history.record_extension(kind,payload)` over
//!   `services.appender` stamped with the invoking owner,
//!   `mote.tools.call(name,args)` routing through `services.tools.invoke_child`
//!   with a context derived from `services.tool_context` (preserving the
//!   parent chain), and `mote.model.request(...)` over
//!   `services.direct_model` only.
//! - Services are keyed by Lua thread: an invoke registers its
//!   `HostServices` under its coroutine's pointer for exactly the
//!   lifetime of the suspended thread, so concurrent callbacks of the
//!   same plugin that yield on host operations never overwrite each
//!   other's services.
//! - Callbacks run on explicit Lua threads driven by mlua async, so a
//!   callback awaiting a host op suspends its coroutine without blocking
//!   nested callbacks in the same VM (a reviewer check calling a reader
//!   tool re-enters through the handle and completes). Queued custom
//!   events are delivered only after the publisher yields or returns —
//!   the single owner task cannot run a listener mid-resume.
//! - On generation bump the owner task drops suspended callback futures
//!   and the handle rejects stale requests, so late results surface as
//!   `Fault::Cancelled` and stale callbacks cannot mutate the host. A
//!   rebuild is a fresh [`load`]: fresh VM, counters reset.
//! - Bundled specs are injected by `(owner, source)` registry entries —
//!   never by directory scan.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::task::{Context as TaskContext, Poll};
use std::time::{Duration, Instant};

use mlua::{Function, Lua, LuaOptions, MultiValue, StdLib, Table, Value};
use serde_json::json;

mod failure;
mod files;

use crate::commands::{
    BuiltinHandlers, CommandRegistry, CommandTarget, PluginCommand, PluginCommandRunner,
    PluginDispatcher, command_complete_export, command_handler_export, effort_badge,
    effort_choice_label, effort_status_report, is_valid_command_name, normalize_command_name,
    parse_effort_choice,
};
use crate::contracts::{
    ActionCondition, ActionScope, AutocompleteContributorRef, AutocompleteFilterRef,
    AutocompleteRankerRef, Availability, ByteStore, Call, CancelToken, CharEstimator, Definition,
    DirectRequest, EditorRef, Entry, ExtensionEntry, Fault, Generation, JsonValue, MessageData,
    NATIVE_OWNER, OutcomeData, Pending, PendingInput, RecordData, RefreshRequest, ReplyData,
    ResultOf, StoreHandle, TokenEstimator, ToolContext, ViewActionRegistration, ViewData,
    ViewRegistration, ViewSnapshot,
};
use crate::effort::{EffortChoice, EffortSupport};
use crate::extensions::process::{self, Process};
use crate::extensions::settings;
use crate::extensions::{RoleChoice, assets, resolve_role};
use crate::plugins::{self, Pin, PluginPaths, Repo, Source};
use crate::runtime::{CallbackKind, HostHandle, HostServices, InvokeRequest, VmOwner, spawn_owner};
use crate::terminal::frontend::shown::Shown;
use failure::{fault_err, fault_in};

/// Exclusive-role names a registration can fill. `mote.extensions.use(role, owner)`
/// names one of these (or `tool.<name>`) in configuration.
pub const ROLE_CONTEXT_MANAGER: &str = "context.manager";
pub const ROLE_SESSION_STORE: &str = "session.store";
pub const ROLE_PROMPT_BUILDER: &str = "prompt.builder";
/// Exclusive role for the composer editor (6A hook, decision 0026):
/// at most one owner wins; Rust keeps the editing state.
pub const ROLE_COMPOSER_EDITOR: &str = "composer.editor";
/// Exclusive role for the autocomplete ranker (6A hook, decision
/// 0031): exactly one owner orders suggestions; contributors and
/// filters remain independent.
pub const ROLE_AUTOCOMPLETE_RANKER: &str = "autocomplete.ranker";

mod pick;
pub use pick::{PickRequest, PickRow, PickRows, PickTab};
mod promise;
mod prompts;
mod queue;
mod sessions;
mod suggestions;
pub use sessions::{SessionPrograms, SessionRun};

/// Owner attributed to inline registrations made directly by `init.lua`.
pub const INIT_OWNER: &str = "init";

/// A load-time problem attributed to an owner (`None` for host-level
/// issues): failed setup, ambiguous/missing role selection, unreadable
/// spec or import, and queued-event delivery failures after load.
#[derive(Clone, Debug, PartialEq)]
pub struct Diagnostic {
    pub owner: Option<String>,
    pub message: String,
}

impl Diagnostic {
    pub fn new(owner: Option<String>, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            owner,
            message: message.into(),
        }
    }
}

/// One registered completion check: invoke `export` on `owner` (kind
/// `CompletionCheck`) per proposed closure and reduce the outcomes with
/// `extensions::collect_feedback`.
#[derive(Clone, Debug, PartialEq)]
pub struct CheckRef {
    pub owner: String,
    pub source: String,
    pub export: String,
}

/// One registered pre-dispatch tool check: invoke `export` on `owner`
/// (kind `Tool`) with the proposed call before dispatch. A check
/// returns nil/true to allow, or a string/false to reject with a reason.
/// Tool checks are independent of exclusive tool selection.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCheckRef {
    pub owner: String,
    pub tool: String,
    pub export: String,
}

/// One registered dynamic tool-exposure filter: invoke `export` on
/// `owner` with an info table carrying `name`, `source`, `scope`,
/// `server` and `original_name`, and read its boolean result to
/// decide whether that tool is exposed. Filters are independent of
/// exclusive tool selection and of each other. Invocation by the
/// tool registry is not part of this host snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolFilterRef {
    pub owner: String,
    pub export: String,
}

/// One `mote.register_reply_filter` registration, in load order.
#[derive(Clone, Debug, PartialEq)]
pub struct ReplyFilterRef {
    pub owner: String,
    pub export: String,
}

/// Schema recorded for a tool registered through `mote.register_tool`.
/// `schema` is JSON text (`"{}"` when the plugin supplied none).
/// `availability` defaults to [`Availability::Everywhere`].
#[derive(Clone, Debug, PartialEq)]
pub struct ToolDef {
    pub owner: String,
    pub name: String,
    pub schema: String,
    pub availability: Availability,
}

/// One committed `mote.on(event, fn)` listener. Lifecycle events from
/// the session (e.g. `tool_result_accepted`) are delivered to these via
/// [`Loaded::dispatch_event`] or the queued [`Loaded::publish`].
#[derive(Clone, Debug, PartialEq)]
pub struct ListenerRef {
    pub owner: String,
    pub event: String,
    pub export: String,
}

/// Result of [`load`]: the live host handle plus the resolved load-time
/// snapshot. Checks, listeners and non-exclusive registrations from
/// every successfully loaded owner stay live; only exclusive roles are
/// subject to selection.
pub struct Loaded {
    pub host: HostHandle,
    pub diagnostics: Vec<Diagnostic>,
    /// Owners that registered a prompt contribution, in registration
    /// order. Invoke each owner's `prompt.contribute` export (see
    /// [`Loaded::contribution_exports`]) once per agent step.
    pub contribution_owners: Vec<String>,
    selected_roles: BTreeMap<String, String>,
    checks: Vec<CheckRef>,
    contribution_exports: Vec<(String, String)>,
    owners: Vec<String>,
    tool_checks: Vec<ToolCheckRef>,
    tool_filters: Vec<ToolFilterRef>,
    reply_filters: Vec<ReplyFilterRef>,
    tool_defs: Vec<ToolDef>,
    shared: Arc<Shared>,
    _handle_guard: Arc<HostHandle>,
}

fn names_of(stored: &BTreeMap<(String, String), Value>, owner: &str) -> Vec<String> {
    let names = stored.keys().filter(|(by, _)| by == owner);
    names.map(|(_, name)| name.clone()).collect()
}

impl Loaded {
    /// The owner selected for an exclusive role (`context.manager`,
    /// `session.store`, `prompt.builder`, `tool.<name>`), if any.
    /// `None` means no replacement was selected: the caller falls back
    /// to its built-in (and, for required services such as the session
    /// store, must fail the open instead of silently substituting).
    pub fn selected(&self, role: &str) -> Option<&str> {
        self.selected_roles.get(role).map(String::as_str)
    }

    /// Every independently registered completion check, in load order.
    pub fn checks(&self) -> &[CheckRef] {
        &self.checks
    }

    /// `(owner, export)` pairs for prompt contributions; multiple
    /// contributions from one owner appear as successive pairs whose
    /// first export is `prompt.contribute`.
    pub fn contribution_exports(&self) -> &[(String, String)] {
        &self.contribution_exports
    }

    /// Owners whose setup completed (their registrations are live).
    pub fn owners(&self) -> &[String] {
        &self.owners
    }

    /// Names one owner published with `mote.register_export`, sorted.
    pub fn exports_of(&self, owner: &str) -> Vec<String> {
        names_of(&self.shared.exports.lock().unwrap(), owner)
    }

    /// Keys of the functions one owner gave the host, sorted.
    #[cfg(test)]
    fn callbacks_of(&self, owner: &str) -> Vec<String> {
        names_of(&self.shared.callbacks.lock().unwrap(), owner)
    }

    /// Whether the store `owner` registered has the optional `method`.
    pub fn store_implements(&self, owner: &str, method: &str) -> bool {
        let key = (owner.to_string(), format!("store.{method}"));
        self.shared.callbacks.lock().unwrap().contains_key(&key)
    }

    /// Every independently registered pre-dispatch tool check, in load
    /// order. Unlike completion checks these gate tool dispatch and are
    /// not subject to exclusive-role selection.
    pub fn tool_checks(&self) -> &[ToolCheckRef] {
        &self.tool_checks
    }

    /// Tool checks registered for one tool name (exact or `"*"` entries
    /// are both returned; the caller decides wildcard policy).
    pub fn tool_checks_for(&self, tool: &str) -> Vec<ToolCheckRef> {
        self.tool_checks
            .iter()
            .filter(|check| check.tool == tool || check.tool == "*")
            .cloned()
            .collect()
    }

    /// Every independently registered dynamic tool-exposure filter,
    /// in load order. Unlike exclusive tool registrations these are
    /// not subject to role selection.
    pub fn tool_filters(&self) -> &[ToolFilterRef] {
        &self.tool_filters
    }

    /// Every registered reply filter, in load order. Each sees the text the
    /// one before it released.
    pub fn reply_filters(&self) -> &[ReplyFilterRef] {
        &self.reply_filters
    }

    /// Schemas recorded by `mote.register_tool` at load.
    pub fn tool_definitions(&self) -> &[ToolDef] {
        &self.tool_defs
    }

    /// Detail renderers for one exact tool name: the winning explicit UI
    /// override first, followed by its selected tool owner's default. When
    /// no extension owner was selected, the highest-ranked registered
    /// default is used (ties resolve to the latest registration).
    pub fn tool_detail_components(&self, name: &str) -> Vec<UiComponent> {
        let mut components = Vec::with_capacity(2);
        if let Some((_, _, component)) = self.shared.effective_ui(&tool_detail_ui_key(name)) {
            components.push(component);
        }

        // (owner, rank, order, component), with each look's after the
        // committed ones so an owner's look beats its own base default.
        let mut defaults: Vec<(String, UiRank, u64, UiComponent)> = self
            .shared
            .tool_detail_defaults
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.name == name)
            .map(|entry| {
                (
                    entry.owner.clone(),
                    entry.rank,
                    entry.order,
                    entry.component.clone(),
                )
            })
            .collect();
        for (owner, look) in &self.shared.looks.lock().unwrap().active {
            if let Some(component) = look.tool_details.get(name) {
                defaults.push((owner.clone(), look.rank, look.order, component.clone()));
            }
        }
        let default = match self.selected(&format!("tool.{name}")) {
            Some(selected) => defaults
                .into_iter()
                .rev()
                .find(|(owner, ..)| *owner == selected),
            None => defaults
                .into_iter()
                .max_by_key(|(_, rank, order, _)| (*rank, *order)),
        };
        if let Some((.., component)) = default {
            components.push(component);
        }
        components
    }

    /// How one tool asked to be labelled. An explicit
    /// `mote.register_tool_display` wins, then the hint declared by the
    /// selected owner of the tool. `None` leaves presentation to inference
    /// from the recorded call.
    pub fn tool_display(&self, name: &str) -> Option<ToolDisplay> {
        let selected_owner = self.selected(&format!("tool.{name}"));
        let applies = |explicit: bool, owner: &str| {
            explicit
                || selected_owner
                    .as_deref()
                    .is_none_or(|selected| selected == owner)
        };
        let mut best = self
            .shared
            .tool_displays
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.name == name && applies(entry.explicit, &entry.owner))
            .map(|entry| {
                (
                    (entry.explicit, entry.rank, entry.order),
                    entry.display.clone(),
                )
            })
            .max_by_key(|(key, _)| *key);
        for (owner, look) in &self.shared.looks.lock().unwrap().active {
            for (display_name, display, explicit) in &look.tool_displays {
                let key = (*explicit, look.rank, look.order);
                // `>=`: a look's own entry wins over its base one.
                if display_name == name
                    && applies(*explicit, owner)
                    && best.as_ref().is_none_or(|(current, _)| key >= *current)
                {
                    best = Some((key, display.clone()));
                }
            }
        }
        best.map(|(_, display)| display)
    }

    /// Committed `mote.register_command` registrations (live: commands
    /// registered from later callbacks are included). Command names are
    /// exclusive roles resolved by `crate::commands::CommandRegistry`,
    /// not by this host's bundled-aware role resolution, so
    /// [`Loaded::selected`] does not answer for `command.<name>`.
    pub fn command_registrations(&self) -> Vec<PluginCommand> {
        self.shared.commands.lock().unwrap().clone()
    }

    /// Explicit `mote.extensions.use("command.<name>", owner)` choices from
    /// configuration, keyed by command name (no leading `/`, no role
    /// prefix).
    pub fn command_explicit_choices(&self) -> BTreeMap<String, String> {
        self.shared
            .explicit
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(role, owner)| {
                role.strip_prefix("command.")
                    .map(|name| (name.to_string(), owner.clone()))
            })
            .collect()
    }

    /// Build the shared command registry for this VM generation: the
    /// committed plugin registrations resolved against the Rust
    /// built-ins (`/fork`, `/compact`, `/reload`), dispatching plugin
    /// callbacks through this host with services from `services`.
    /// The headless owner binds the real life-cycle methods via
    /// `builtins` and supplies current-session services via the
    /// factory; rebuild (and reinstall) this registry on every
    /// (re)open, including after reload.
    pub fn command_registry(
        &self,
        builtins: BuiltinHandlers,
        services: Arc<dyn Fn() -> HostServices + Send + Sync>,
    ) -> CommandRegistry {
        let runner: Arc<dyn PluginCommandRunner> = Arc::new(self.host.clone());
        CommandRegistry::new(
            builtins,
            self.command_registrations(),
            &self.command_explicit_choices(),
        )
        .with_dispatcher(PluginDispatcher::new(runner, services))
    }

    /// Currently committed event listeners (live registrations made
    /// from callbacks are included).
    pub fn listeners(&self) -> Vec<ListenerRef> {
        self.shared
            .listeners
            .lock()
            .unwrap()
            .iter()
            .map(|listener| ListenerRef {
                owner: listener.owner.clone(),
                event: listener.event.clone(),
                export: listener.export.clone(),
            })
            .collect()
    }

    /// Queue a lifecycle/custom event for delivery to committed
    /// listeners. Delivery happens after the caller yields or returns
    /// (the drainer re-enters through the owner task); the event is
    /// stamped with the current generation and discarded if that
    /// generation retires before delivery.
    pub fn publish(&self, event: &str, payload: JsonValue) {
        self.publish_with_services(event, payload, None);
    }

    pub fn publish_with_services(
        &self,
        event: &str,
        payload: JsonValue,
        services: Option<HostServices>,
    ) {
        let targets: Vec<(String, String)> = self
            .shared
            .listeners
            .lock()
            .unwrap()
            .iter()
            .filter(|listener| listener.event == event)
            .map(|listener| (listener.owner.clone(), listener.export.clone()))
            .collect();
        if targets.is_empty() {
            return;
        }
        let services = services.map(Arc::new);
        let (generation, cancel) = self.shared.event_stamp(&services);
        self.shared
            .events
            .lock()
            .unwrap()
            .queue
            .push_back(QueuedEvent {
                targets,
                payload,
                services,
                generation,
                cancel,
                gate: None,
            });
        maybe_spawn_drain(&self.shared);
    }

    /// Deliver a lifecycle event (e.g. `tool_result_accepted`) to
    /// committed listeners now, awaiting each in registration order.
    /// Returns one result per listener for the event. This is the
    /// awaited counterpart of [`Loaded::publish`] for outcomes the
    /// session has already accepted; queued emits from listeners still
    /// drain after the emitting callback yields or returns.
    pub async fn dispatch_event(
        &self,
        event: &str,
        payload: JsonValue,
        services: Option<HostServices>,
    ) -> Vec<ResultOf<JsonValue>> {
        let generation = self.host.generation();
        let cancel = self.host.cancel_token();
        let services = services.unwrap_or_else(|| {
            HostServices::new(generation, cancel.clone(), Arc::new(CharEstimator))
        });
        let mut results = Vec::new();
        for listener in self.listeners() {
            if listener.event != event {
                continue;
            }
            let req = InvokeRequest::new(
                generation,
                cancel.clone(),
                listener.owner.clone(),
                listener.export.clone(),
                CallbackKind::Event,
                vec![payload.clone()],
            )
            .with_services(services.clone());
            let result = self.host.invoke(req).await;
            if let Err(fault) = &result {
                if !matches!(fault, Fault::Cancelled) {
                    self.shared.diagnostic(
                        Some(&listener.owner),
                        format!("event listener for '{event}' failed: {fault:?}"),
                    );
                }
            }
            results.push(result);
        }
        results
    }

    // --- Phase 6A views/actions/editor/autocomplete hooks ---

    /// Live diagnostics (load-time snapshot plus anything recorded
    /// since, e.g. failed listener/invoke deliveries).
    pub fn live_diagnostics(&self) -> Vec<Diagnostic> {
        self.shared.diagnostics.lock().unwrap().clone()
    }

    /// Record a diagnostic attributed to a live component (for example a
    /// UI callback that failed or returned malformed data).
    ///
    /// A problem already in the list is not added again: what draws a view or
    /// a call runs on every redraw, and fails the same way each time.
    pub fn report_diagnostic(&self, owner: Option<&str>, message: impl Into<String>) {
        let problem = Diagnostic::new(owner.map(str::to_string), message);
        let mut known = self.shared.diagnostics.lock().unwrap();
        if !known.contains(&problem) {
            known.push(problem);
        }
    }

    /// Monotonic revision for committed UI surface registrations.
    /// Presentation caches key on this instead of walking the registry each
    /// frame.
    pub fn ui_revision(&self) -> u64 {
        self.shared.ui_revision.load(Ordering::SeqCst)
    }

    /// Counts `mote.ui.set_look` swaps. A frontend that sees it change drops
    /// every cached row and redraws the transcript.
    pub fn look_revision(&self) -> u64 {
        self.shared.look_revision.load(Ordering::SeqCst)
    }

    /// The session a plugin wants on screen in place of the open one.
    pub fn shown(&self) -> Option<Arc<Shown>> {
        self.shared.shown.lock().unwrap().1.clone()
    }

    pub fn show(&self, shown: Option<Arc<Shown>>) {
        let order = self.shared.next_show();
        self.shared.show(order, shown, self.host.generation());
    }

    /// All committed theme definitions by name. Definitions stay structured;
    /// theme resolution (inheritance, color parsing and fallback) is owned by
    /// the terminal appearance layer and sees the same public data as `/theme`.
    pub fn theme_definitions(&self) -> BTreeMap<String, serde_json::Value> {
        self.shared
            .themes
            .lock()
            .unwrap()
            .iter()
            .map(|(name, registration)| (name.clone(), registration.definition.clone()))
            .collect()
    }

    /// The theme selected by committed configuration (or by a runtime
    /// selection), if any. `None` leaves selection to the appearance default.
    pub fn selected_theme(&self) -> Option<String> {
        self.shared.selected_theme.lock().unwrap().clone()
    }

    /// The committed component for one UI surface, if any.
    pub fn ui_component(&self, surface: &str) -> Option<UiComponent> {
        let (rank, order, component) = self.shared.effective_ui(surface)?;
        if surface == "tool_group"
            && let Some((tools_rank, tools_order, tools)) = self.shared.effective_ui("tools")
        {
            let same_owner = component.owner().is_some() && component.owner() == tools.owner();
            if !same_owner && (tools_rank, tools_order) > (rank, order) {
                return None;
            }
        }
        Some(component)
    }

    /// Invoke or read one UI component. Callback errors are returned to the
    /// caller (never panic); static components clone their structured value.
    /// Generation isolation prevents a stale callback from surfacing output
    /// into a newly loaded host.
    pub async fn invoke_ui_component(
        &self,
        component: &UiComponent,
        args: Vec<JsonValue>,
        services: Option<HostServices>,
    ) -> ResultOf<JsonValue> {
        match component {
            UiComponent::Static { value, .. } => Ok(value.clone()),
            UiComponent::Callback { owner, export } => {
                let generation = self.host.generation();
                let value = self
                    .invoke_with(owner, export, CallbackKind::UiComponent, args, services)
                    .await?;
                if self.host.generation() != generation {
                    return Err(Fault::Cancelled);
                }
                Ok(value)
            }
        }
    }

    /// Committed views in drawing order. An owner's look views sit at its
    /// load position and replace its other views of the same ID.
    pub fn view_registrations(&self) -> Vec<ViewRegistration> {
        let mut views = self.shared.views.lock().unwrap().clone();
        let looks = self.shared.looks.lock().unwrap();
        if !looks.active.is_empty() {
            views.retain(|(_, view)| {
                looks
                    .active
                    .get(&view.owner)
                    .is_none_or(|look| !look.views.iter().any(|over| over.view_id == view.view_id))
            });
            for look in looks.active.values() {
                views.extend(look.views.iter().map(|view| (look.order, view.clone())));
            }
            views.sort_by_key(|(order, _)| *order);
        }
        views.into_iter().map(|(_, view)| view).collect()
    }

    /// The views that start hidden, as `owner/id`, by any plugin or look.
    pub fn hidden_views(&self) -> BTreeSet<String> {
        let mut hidden = self.shared.hidden_views.lock().unwrap().clone();
        let looks = self.shared.looks.lock().unwrap();
        for look in looks.active.values() {
            hidden.extend(look.hidden_views.iter().cloned());
        }
        hidden
    }

    pub fn action_registrations(&self) -> Vec<ViewActionRegistration> {
        self.shared.actions.lock().unwrap().clone()
    }

    /// Install the services factory used by view actions that are invoked
    /// without explicit services. Replaces any earlier factory.
    pub fn set_action_services(&self, factory: ServicesFactory) {
        *self.shared.action_services.lock().unwrap() = Some(factory);
    }

    pub fn editor_refs(&self) -> Vec<EditorRef> {
        self.shared.editors.lock().unwrap().clone()
    }

    /// The selected composer editor (role `composer.editor`), if any
    /// owner won exclusive resolution.
    pub fn selected_editor(&self) -> Option<EditorRef> {
        let owner = self.selected(ROLE_COMPOSER_EDITOR)?;
        self.editor_refs()
            .into_iter()
            .find(|editor| editor.owner == owner)
    }

    pub fn autocomplete_contributors(&self) -> Vec<AutocompleteContributorRef> {
        self.shared
            .autocomplete_contributors
            .lock()
            .unwrap()
            .clone()
    }

    pub fn autocomplete_filters(&self) -> Vec<AutocompleteFilterRef> {
        self.shared.autocomplete_filters.lock().unwrap().clone()
    }

    pub fn autocomplete_ranker_refs(&self) -> Vec<AutocompleteRankerRef> {
        self.shared.autocomplete_rankers.lock().unwrap().clone()
    }

    /// The selected autocomplete ranker (role `autocomplete.ranker`).
    pub fn selected_ranker(&self) -> Option<AutocompleteRankerRef> {
        let owner = self.selected(ROLE_AUTOCOMPLETE_RANKER)?;
        self.autocomplete_ranker_refs()
            .into_iter()
            .find(|ranker| ranker.owner == owner)
    }

    /// Take the notices queued by `mote.ui.notify` since the last call.
    pub fn take_notices(&self) -> Vec<PendingNotice> {
        std::mem::take(&mut *self.shared.notices.lock().unwrap())
    }

    /// Queue a notice from Mote itself, shown like one from `mote.ui.notify`.
    pub fn notice(&self, text: String, level: &str) {
        self.shared.notices.lock().unwrap().push(PendingNotice {
            owner: None,
            text,
            level: level.to_string(),
            persist: false,
        });
    }

    /// Take the `mote.ui.after` requests made since the last call.
    pub fn take_after_requests(&self) -> Vec<AfterRequest> {
        std::mem::take(&mut self.shared.ui_timers.lock().unwrap().requests)
    }

    /// Run the `mote.ui.after` callback of `request` now. A callback that was
    /// replaced or has already run does nothing. One from before a reload or
    /// shutdown is [`Fault::Cancelled`]. It gets the same session services as
    /// an action (for example `mote.effort`).
    pub async fn run_after(&self, request: &AfterRequest) -> ResultOf<()> {
        if self.host.generation() != request.generation {
            return Err(Fault::Cancelled);
        }
        run_timer(&self.host, &self.shared, CallbackKind::UiTimer, request).await
    }

    /// Connect `mote.agent`, `mote.process` and `mote.session` to the open
    /// session.
    pub fn set_session_link(&self, link: SessionLink) {
        *self.shared.session_link.lock().unwrap() = Some(link);
    }

    /// Wait until every process has ended. For use after the generation has
    /// retired, which stops them.
    pub async fn processes_ended(&self) {
        let running: Vec<Process> = std::mem::take(&mut *self.shared.processes.lock().unwrap())
            .into_values()
            .map(|entry| entry.process)
            .collect();
        for process in running {
            process.wait().await;
        }
    }

    /// Refresh a view now, from the frontend's delay timers.
    pub fn request_refresh_now(&self, owner: &str, view_id: &str) {
        self.shared
            .queue_refresh(owner, view_id, self.host.generation());
    }

    /// Take the delayed refresh requests queued since the last call.
    pub fn take_refresh_timers(&self) -> Vec<RefreshTimer> {
        std::mem::take(&mut *self.shared.refresh_timers.lock().unwrap())
    }

    /// Drain coalesced refresh requests for the current generation.
    /// Requests stamped with an older generation are discarded:
    /// generation isolation means a pre-reload request never renders
    /// into the new VM's snapshot.
    pub fn drain_refresh_requests(&self) -> Vec<RefreshRequest> {
        self.take_refresh_requests(self.host.generation())
    }

    /// Remove queued requests stamped `generation` or older and
    /// return the `generation` ones. Newer-generation requests stay
    /// queued for the waiter that owns that generation.
    fn take_refresh_requests(&self, generation: Generation) -> Vec<RefreshRequest> {
        let mut queue = self.shared.refresh_queue.lock().unwrap();
        let mut taken = Vec::new();
        queue.retain(|req| {
            if req.generation == generation {
                taken.push(req.clone());
                false
            } else if req.generation < generation {
                false // stale: discard (generation isolation)
            } else {
                true // newer: leave for its own generation's waiter
            }
        });
        taken
    }

    /// True if any queued request is stamped `generation`.
    fn has_refresh(&self, generation: Generation) -> bool {
        self.shared
            .refresh_queue
            .lock()
            .unwrap()
            .iter()
            .any(|req| req.generation == generation)
    }

    /// Wait until coalesced refresh requests for the current
    /// generation are queued — the idle event loop's no-polling
    /// wakeup. Returns `true` when requests are ready to drain via
    /// [`Loaded::drain_refresh_requests`] (this does *not* drain);
    /// returns `false` when the generation retired while waiting
    /// (the host's cancellation token fired), in which case the
    /// caller must re-read the current host instead of rendering.
    /// Interest is registered with the notify endpoint *before*
    /// the queue is checked, so a request queued concurrently with
    /// the check is never missed. Only committed requests can wake
    /// this (setup-time requests queue on commit; rolled-back
    /// setups never queue). No lock is held across the await.
    pub async fn wait_for_refresh(&self) -> bool {
        let generation = self.host.generation();
        let cancel = self.host.cancel_token();
        loop {
            let notified = self.shared.refresh_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if cancel.is_cancelled() || self.host.generation() != generation {
                return false;
            }
            if self.has_refresh(generation)
                || self.shared.suggestions.stale()
                || self.shared.picks.lock().unwrap().waiting()
            {
                return true;
            }
            tokio::select! {
                _ = &mut notified => {}
                _ = cancel.cancelled() => return false,
            }
        }
    }

    fn invoke_with(
        &self,
        owner: &str,
        export: &str,
        kind: CallbackKind,
        args: Vec<JsonValue>,
        services: Option<HostServices>,
    ) -> Pending<'_, ResultOf<JsonValue>> {
        let generation = self.host.generation();
        let cancel = self.host.cancel_token();
        let services = services.unwrap_or_else(|| {
            HostServices::new(generation, cancel.clone(), Arc::new(CharEstimator))
        });
        let req = InvokeRequest::new(generation, cancel, owner, export, kind, args)
            .with_services(services);
        self.host.invoke(req)
    }

    /// Render one registered view (kind `ViewRender`). The displayed
    /// target identity is re-validated against the live registration
    /// before invoking; invoking an unregistered/removed view is an
    /// `Invalid` fault and Lua is never called. The returned
    /// snapshot carries a fresh per-(owner, view) revision.
    pub async fn refresh_view(
        &self,
        owner: &str,
        view_id: &str,
        args: Vec<JsonValue>,
        services: Option<HostServices>,
    ) -> ResultOf<ViewSnapshot> {
        let registration = self
            .view_registrations()
            .into_iter()
            .find(|view| view.owner == owner && view.view_id == view_id)
            .ok_or_else(|| {
                Fault::Invalid(format!("view '{view_id}' is not registered by '{owner}'"))
            })?;
        let generation = self.host.generation();
        let tree = self
            .invoke_with(
                owner,
                &registration.export,
                CallbackKind::ViewRender,
                args,
                services,
            )
            .await?;
        // Generation isolation: a callback that raced a reload must
        // not surface a snapshot stamped into the new generation.
        if self.host.generation() != generation {
            return Err(Fault::Cancelled);
        }
        let revision = self.shared.next_view_revision(owner, view_id);
        Ok(ViewSnapshot {
            owner: owner.to_string(),
            view_id: view_id.to_string(),
            generation,
            revision,
            tree,
        })
    }

    /// Invoke one named action (kind `ViewAction`). Registration is
    /// re-validated at invoke time; if the displayed target has
    /// disappeared the action is a no-op error, never a call into a
    /// stale export (decision 0049).
    pub async fn invoke_action(
        &self,
        owner: &str,
        action_name: &str,
        args: Vec<JsonValue>,
        services: Option<HostServices>,
    ) -> ResultOf<JsonValue> {
        let registration = self
            .action_registrations()
            .into_iter()
            .find(|action| action.owner == owner && action.action_name == action_name)
            .ok_or_else(|| {
                Fault::Invalid(format!(
                    "action '{action_name}' is not registered by '{owner}'"
                ))
            })?;
        // Without explicit services, a view action gets the session-scoped
        // services (for example `mote.effort`) when a factory is installed.
        let factory = self.shared.action_services.lock().unwrap().clone();
        let services = services.or_else(|| factory.map(|factory| factory()));
        self.invoke_with(
            owner,
            &registration.export,
            CallbackKind::ViewAction,
            args,
            services,
        )
        .await
    }

    /// Offer an editing input to the selected editor (kind
    /// `EditorInput`). Returns the editor's result (handled/deferred
    /// is frontend interpretation in 6B); `None` when no editor is
    /// selected, meaning the input defers unchanged.
    pub async fn handle_editor_input(
        &self,
        args: Vec<JsonValue>,
        services: Option<HostServices>,
    ) -> ResultOf<Option<JsonValue>> {
        let Some(editor) = self.selected_editor() else {
            return Ok(None);
        };
        let result = self
            .invoke_with(
                &editor.owner,
                &editor.export,
                CallbackKind::EditorInput,
                args,
                services,
            )
            .await?;
        Ok(Some(result))
    }

    /// Invoke one autocomplete contributor (kind
    /// `AutocompleteContribute`); contributors are independent.
    pub async fn invoke_autocomplete_contributor(
        &self,
        contributor: &AutocompleteContributorRef,
        mut args: Vec<JsonValue>,
        services: Option<HostServices>,
    ) -> ResultOf<JsonValue> {
        self.add_refresh_token(&contributor.owner, &mut args);
        self.invoke_with(
            &contributor.owner,
            &contributor.export,
            CallbackKind::AutocompleteContribute,
            args,
            services,
        )
        .await
    }

    /// Invoke one autocomplete filter (kind `AutocompleteFilter`).
    pub async fn invoke_autocomplete_filter(
        &self,
        filter: &AutocompleteFilterRef,
        args: Vec<JsonValue>,
        services: Option<HostServices>,
    ) -> ResultOf<JsonValue> {
        self.invoke_with(
            &filter.owner,
            &filter.export,
            CallbackKind::AutocompleteFilter,
            args,
            services,
        )
        .await
    }

    /// Invoke the selected ranker (kind `AutocompleteRanker`);
    /// `None` when no ranker was selected (contributor order stands).
    pub async fn invoke_autocomplete_ranker(
        &self,
        args: Vec<JsonValue>,
        services: Option<HostServices>,
    ) -> ResultOf<Option<JsonValue>> {
        let Some(ranker) = self.selected_ranker() else {
            return Ok(None);
        };
        let result = self
            .invoke_with(
                &ranker.owner,
                &ranker.export,
                CallbackKind::AutocompleteRanker,
                args,
                services,
            )
            .await?;
        Ok(Some(result))
    }
}

// ---------------------------------------------------------------------------
// Shared registry state. Lua closures capture `Arc<PluginCtx>`; the VM
// owner and the event drainer share the same `Arc<Shared>`. Only owned
// handles (`Function`, DTOs, strings) live here — never borrowed Lua
// state — so nothing can form a reference cycle back into itself.
// ---------------------------------------------------------------------------

/// One `mote.register_command` registration collected before commit.
struct PendingCommand {
    name: String,
    description: String,
    target: CommandTarget,
    required_args: usize,
    completions: Vec<String>,
    handler: Value,
    complete: Option<Value>,
}

#[derive(Default)]
struct PendingRegs {
    exports: Vec<(String, Value)>,
    /// Functions of a role or a tool, under the host's own keys.
    callbacks: Vec<(String, Value)>,
    listeners: Vec<(String, Value)>,
    checks: Vec<(String, Value)>,
    candidates: Vec<String>,
    contributions: Vec<(String, Value)>,
    tool_checks: Vec<(String, Value)>,
    tool_filters: Vec<Value>,
    reply_filters: Vec<Value>,
    tool_defs: Vec<(String, String, Availability)>,
    tool_detail_defaults: Vec<(String, Value, UiRank)>,
    tool_displays: Vec<(ToolDisplayReg, UiRank)>,
    explicit: Vec<(String, String)>,
    commands: Vec<PendingCommand>,
    views: Vec<PendingView>,
    hidden_views: Vec<String>,
    actions: Vec<(
        String,
        Option<String>,
        ActionScope,
        Option<String>,
        i64,
        Vec<ActionCondition>,
        Value,
    )>,
    editors: Vec<Value>,
    /// Source, callback and trigger.
    autocomplete_contributors: Vec<(String, Value, Option<String>)>,
    autocomplete_filters: Vec<Value>,
    autocomplete_rankers: Vec<Value>,
    /// View ID, generation and delay in milliseconds (0 is immediate).
    refreshes: Vec<(String, Generation, u64)>,
    themes: Vec<(String, JsonValue)>,
    ui: Vec<PendingUi>,
    selected_theme: Option<String>,
    /// The last `mote.ui.set_look` made during setup (`Some(None)` for nil).
    look: Option<Option<LookRegs>>,
}

struct PendingView {
    view_id: String,
    area: String,
    focusable: bool,
    data: Vec<ViewData>,
    render: Value,
}

impl PendingView {
    fn registered(self, owner: &str, export: String) -> ViewRegistration {
        ViewRegistration {
            owner: owner.to_string(),
            view_id: self.view_id,
            area: self.area,
            focusable: self.focusable,
            data: self.data,
            export,
        }
    }
}

/// Registrations collected while one `mote.ui.set_look` function runs.
#[derive(Default)]
struct LookRegs {
    ui: Vec<PendingUi>,
    views: Vec<PendingView>,
    hidden_views: Vec<String>,
    tool_detail_defaults: Vec<(String, Value)>,
    tool_displays: Vec<ToolDisplayReg>,
}

/// One owner's committed look. It is kept apart from the other
/// registrations, so removing it brings back what was there before.
struct Look {
    rank: UiRank,
    /// The owner's load position, so a swap never changes who wins.
    order: u64,
    ui: BTreeMap<String, UiComponent>,
    views: Vec<ViewRegistration>,
    hidden_views: Vec<String>,
    tool_details: BTreeMap<String, UiComponent>,
    tool_displays: Vec<(String, ToolDisplay, bool)>,
    /// Keys in the function table, dropped after the look is replaced.
    exports: Vec<String>,
}

#[derive(Default)]
struct Looks {
    active: BTreeMap<String, Look>,
    /// Function keys of each owner's previous look. They stay until the next
    /// swap, for a frontend call already on its way.
    retired: BTreeMap<String, Vec<String>>,
}

/// When a registration takes effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum When {
    /// Read again each time it is needed, so a callback may register one.
    Any,
    /// Selected or copied once the plugins are loaded, so a later one would
    /// be lost.
    Setup,
}

/// `mote` functions that register something other than UI, as `(subtable,
/// name)`. `mote.ui.set_look` refuses all of them. The presentation functions
/// that are not here work at any time and inside a look.
const REGISTRATIONS: [(&str, &str, When); 20] = [
    ("", "on", When::Any),
    ("", "register_export", When::Any),
    ("", "register_action", When::Any),
    ("", "register_autocomplete_contributor", When::Any),
    ("", "register_autocomplete_filter", When::Any),
    ("", "register_check", When::Setup),
    ("", "register_tool_check", When::Setup),
    ("", "register_tool_filter", When::Setup),
    ("", "register_reply_filter", When::Setup),
    ("", "register_tool", When::Setup),
    ("", "register_command", When::Setup),
    ("", "register_context", When::Setup),
    ("", "register_store", When::Setup),
    ("", "register_prompt_builder", When::Setup),
    ("", "register_prompt_contributor", When::Setup),
    ("", "register_editor", When::Setup),
    ("", "register_autocomplete_ranker", When::Setup),
    ("", "register_theme", When::Setup),
    ("ui", "set_theme", When::Setup),
    ("extensions", "use", When::Setup),
];

/// Reserved refresh target that wakes the frontend after a look swap.
const LOOK_REFRESH_TARGET: &str = "<look>";
const SHOWN_REFRESH_TARGET: &str = "<shown>";

/// Surface names a UI hook can replace. These are the fields of
/// `mote.ui` that accept components; `display_width` is a helper.
const UI_SURFACES: [&str; 12] = [
    "composer",
    "messages",
    "tools",
    "tool_group",
    "startup",
    "status",
    "picker",
    "markdown",
    "transcript",
    "notice",
    "shown",
    "views",
];

/// Reserved refresh target that re-renders the footer (`status` surface).
/// It cannot be a view ID: view IDs never contain `<` or `>`.
pub const STATUS_REFRESH_TARGET: &str = "<status>";

/// `mote.ui.notify` allows this many notices per owner in each window.
pub const NOTIFY_LIMIT: u32 = 8;
/// Length of the `mote.ui.notify` rate window.
pub const NOTIFY_WINDOW: Duration = Duration::from_secs(5);

/// A notice from `mote.ui.notify`, waiting for the frontend. `owner` is
/// `None` for the rate-limit warning, which Mote itself posts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingNotice {
    pub owner: Option<String>,
    pub text: String,
    pub level: String,
    pub persist: bool,
}

/// A delayed `mote.ui.request_refresh`. The frontend keeps the timer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefreshTimer {
    pub owner: String,
    pub view_id: String,
    pub delay_ms: u64,
}

/// Callbacks one owner may have pending on each clock.
pub const AFTER_LIMIT: usize = 32;
/// Longest delay of `mote.timers.after`, `mote.ui.after` and
/// `mote.ui.request_refresh`: one day.
pub const DELAY_MAX_MS: u64 = 24 * 60 * 60 * 1_000;

/// What a delayed callback waits on.
#[derive(Clone, Copy)]
enum Clock {
    /// `mote.timers.after`: the runtime's, for as long as the plugins are
    /// loaded.
    Runtime,
    /// `mote.ui.after`: the terminal's, which a test can move.
    Frontend,
}

/// A request for a delayed callback. The host keeps the callback until it runs
/// or is replaced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AfterRequest {
    pub owner: String,
    pub key: String,
    pub delay_ms: u64,
    /// This registration, so a replaced one never runs the newer callback.
    pub id: u64,
    /// Host generation it was made in; a reload or shutdown retires it.
    pub generation: Generation,
}

/// The pending callbacks of one clock.
#[derive(Default)]
struct Timers {
    /// Requests whose delay has not begun: the frontend has not taken them, or
    /// the plugins are still loading.
    requests: Vec<AfterRequest>,
    /// Callback and registration id by (owner, key).
    callbacks: BTreeMap<(String, String), (u64, Value)>,
    /// Tasks that wait on the runtime clock, by registration id.
    waiting: BTreeMap<u64, tokio::task::AbortHandle>,
}

impl Timers {
    /// Drop everything `owner` has pending.
    fn forget(&mut self, owner: &str) {
        self.requests.retain(|request| request.owner != owner);
        self.callbacks.retain(|(by, _), _| by != owner);
    }
}

/// Start the runtime-clock delays that have not begun. Each waits in a task of
/// its own that keeps nothing alive.
fn start_timers(shared: &Arc<Shared>) {
    let handle = shared.handle.lock().unwrap().clone();
    let Some(host) = handle.as_ref().and_then(Weak::upgrade) else {
        return;
    };
    let mut timers = shared.timers.lock().unwrap();
    for request in std::mem::take(&mut timers.requests) {
        let id = request.id;
        let retired = host.cancel_token();
        let (host, shared) = (Arc::downgrade(&host), Arc::downgrade(shared));
        let task = tokio::spawn(async move {
            // The shortest sleep is a whole tick of the clock.
            if request.delay_ms > 0 {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(request.delay_ms)) => {}
                    _ = retired.cancelled() => return,
                }
            }
            let (Some(host), Some(shared)) = (host.upgrade(), shared.upgrade()) else {
                return;
            };
            // From here on it cannot be stopped by the next use of the key,
            // which its own callback may make.
            shared.timers.lock().unwrap().waiting.remove(&request.id);
            let ran = run_timer(&host, &shared, CallbackKind::Timer, &request).await;
            if let Err(fault) = ran
                && fault != Fault::Cancelled
            {
                let message = format!("callback for '{}' failed: {fault:?}", request.key);
                shared.diagnostic(Some(&request.owner), message);
            }
        });
        timers.waiting.insert(id, task.abort_handle());
    }
}

/// Run a delayed callback now, with the session services of this moment. One
/// that was replaced or has run does nothing.
async fn run_timer(
    host: &HostHandle,
    shared: &Shared,
    kind: CallbackKind,
    timer: &AfterRequest,
) -> ResultOf<()> {
    let mut request = InvokeRequest::new(
        timer.generation,
        host.cancel_token(),
        &timer.owner,
        &timer.key,
        kind,
        vec![json!(timer.id)],
    );
    let factory = shared.action_services.lock().unwrap().clone();
    if let Some(factory) = factory {
        request = request.with_services(factory());
    }
    host.invoke(request).await.map(|_| ())
}

#[derive(Debug)]
struct NotifyWindow {
    start: Instant,
    count: u32,
    dropped: bool,
}

const UI_HELPER_MAX_WIDTH: usize = u16::MAX as usize;
const UI_HELPER_MAX_TAB_WIDTH: usize = 32;

fn ui_parse_spans(value: &Value) -> mlua::Result<Vec<crate::terminal::frontend::styled::Span>> {
    let json = lua_to_json(value).map_err(runtime_err)?;
    crate::terminal::frontend::views::parse_spans_input(&json).map_err(runtime_err)
}

fn ui_width(value: Option<f64>, default: usize) -> usize {
    let Some(value) = value else {
        return default.min(UI_HELPER_MAX_WIDTH);
    };
    if value.is_nan() {
        return default.min(UI_HELPER_MAX_WIDTH);
    }
    if value <= 0.0 {
        return 0;
    }
    if value >= UI_HELPER_MAX_WIDTH as f64 {
        return UI_HELPER_MAX_WIDTH;
    }
    value.floor() as usize
}

fn ui_token_option(
    tokens: &Option<Table>,
    key: &str,
    fallback: crate::terminal::frontend::styled::Token,
) -> mlua::Result<crate::terminal::frontend::styled::Token> {
    let Some(tokens) = tokens else {
        return Ok(fallback);
    };
    match tokens.get::<Value>(key)? {
        Value::Nil => Ok(fallback),
        Value::String(token) => Ok(crate::terminal::frontend::styled::Token::new(
            token.to_str()?.to_string(),
        )),
        _ => Err(runtime_err(format!(
            "mote.ui.format_diff_rows token '{key}' must be a token string"
        ))),
    }
}

fn ui_optional_token_option(
    tokens: &Option<Table>,
    key: &str,
    fallback: Option<crate::terminal::frontend::styled::Token>,
) -> mlua::Result<Option<crate::terminal::frontend::styled::Token>> {
    let Some(tokens) = tokens else {
        return Ok(fallback);
    };
    match tokens.get::<Value>(key)? {
        Value::Nil => Ok(fallback),
        Value::Boolean(false) => Ok(None),
        Value::String(token) => Ok(Some(crate::terminal::frontend::styled::Token::new(
            token.to_str()?.to_string(),
        ))),
        _ => Err(runtime_err(format!(
            "mote.ui.format_diff_rows token '{key}' must be a token string or false"
        ))),
    }
}

fn ui_diff_style_options(
    options: &Option<Table>,
) -> mlua::Result<(bool, usize, crate::terminal::frontend::styled::DiffRowStyle)> {
    let mut style = crate::terminal::frontend::styled::DiffRowStyle::default();
    let Some(options) = options else {
        return Ok((false, 2, style));
    };
    let final_closes = options.get::<Option<bool>>("final")?.unwrap_or(false);
    let tab_width =
        ui_width(options.get::<Option<f64>>("tab_width")?, 2).min(UI_HELPER_MAX_TAB_WIDTH);
    if let Some(open_gutter) = options.get::<Option<String>>("open_gutter")? {
        style.open_gutter = open_gutter;
    }
    if let Some(close_gutter) = options.get::<Option<String>>("close_gutter")? {
        style.close_gutter = close_gutter;
    }
    let number_width = ui_width(options.get::<Option<f64>>("number_width")?, 0);
    if number_width > 0 {
        style.number_width = Some(number_width);
    }
    let tokens = options.get::<Option<Table>>("tokens")?;
    style.gutter_token = ui_token_option(&tokens, "gutter", style.gutter_token)?;
    style.context_token = ui_token_option(&tokens, "context", style.context_token)?;
    style.added_token = ui_token_option(&tokens, "added", style.added_token)?;
    style.removed_token = ui_token_option(&tokens, "removed", style.removed_token)?;
    style.added_background =
        ui_optional_token_option(&tokens, "added_background", style.added_background)?;
    style.removed_background =
        ui_optional_token_option(&tokens, "removed_background", style.removed_background)?;
    style.added_emphasis =
        ui_optional_token_option(&tokens, "added_emphasis", style.added_emphasis)?;
    style.removed_emphasis =
        ui_optional_token_option(&tokens, "removed_emphasis", style.removed_emphasis)?;
    Ok((final_closes, tab_width, style))
}

fn ui_spans_to_lua(
    lua: &Lua,
    spans: &[crate::terminal::frontend::styled::Span],
) -> mlua::Result<Value> {
    let array = lua.create_table()?;
    for (index, span) in spans.iter().enumerate() {
        let item = lua.create_table()?;
        item.raw_set("text", span.text.as_str())?;
        item.raw_set("token", span.token.as_str())?;
        let attrs = span.attributes;
        if attrs.bold || attrs.dim || attrs.italic || attrs.underline {
            let attributes = lua.create_table()?;
            if attrs.bold {
                attributes.raw_set("bold", true)?;
            }
            if attrs.dim {
                attributes.raw_set("dim", true)?;
            }
            if attrs.italic {
                attributes.raw_set("italic", true)?;
            }
            if attrs.underline {
                attributes.raw_set("underline", true)?;
            }
            item.raw_set("attributes", attributes)?;
        }
        if let Some(background) = &span.background {
            item.raw_set("background", background.as_str())?;
        }
        array.raw_set(index + 1, item)?;
    }
    mark_array(lua, &array)?;
    Ok(Value::Table(array))
}

fn ui_span_rows_to_lua(
    lua: &Lua,
    rows: &[Vec<crate::terminal::frontend::styled::Span>],
) -> mlua::Result<Value> {
    let array = lua.create_table()?;
    for (index, row) in rows.iter().enumerate() {
        array.raw_set(index + 1, ui_spans_to_lua(lua, row)?)?;
    }
    mark_array(lua, &array)?;
    Ok(Value::Table(array))
}

/// One theme registered through `mote.register_theme`. `definition` is
/// kept as structured data; 8B resolves values, inheritance and color
/// parsing.
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeRegistration {
    pub owner: String,
    pub name: String,
    pub definition: JsonValue,
}

/// One component supplied for a UI surface. Static components are ordinary
/// JSON (for example a table of layout choices); callback components are
/// invoked with structured context data and may return styled-line tables or
/// a view component. Both retain the registering owner for diagnostics.
#[derive(Clone, Debug, PartialEq)]
pub enum UiComponent {
    Static { owner: String, value: JsonValue },
    Callback { owner: String, export: String },
}

impl UiComponent {
    /// Owner attributed to diagnostics from this component.
    pub fn owner(&self) -> Option<&str> {
        match self {
            UiComponent::Static { owner, .. } | UiComponent::Callback { owner, .. } => Some(owner),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum UiRank {
    Bundled,
    Plugin,
    Inline,
}

struct PendingUi {
    surface: String,
    component: UiComponent,
    callback: Option<Value>,
    rank: UiRank,
}

struct UiSelection {
    rank: UiRank,
    component: UiComponent,
    order: u64,
}

struct ToolDetailDefault {
    owner: String,
    name: String,
    component: UiComponent,
    rank: UiRank,
    order: u64,
}

/// How a tool wants its calls labelled, whatever preset draws them. Every
/// field is optional; presets infer the rest from the recorded call.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolDisplay {
    /// Shown instead of the registered tool name.
    pub label: Option<String>,
    /// A known kind (`read`, `edit`, `write`, `shell`, `codemode`) whose
    /// presentation fits this tool.
    pub kind: Option<String>,
    /// Name of the argument that identifies a call.
    pub argument: Option<String>,
    /// Lua function that says what one call does. The frontend calls it with
    /// the call's arguments, status and output.
    pub describe: Option<UiComponent>,
}

/// A display hint before its function has a place in the function table.
struct ToolDisplayReg {
    name: String,
    display: ToolDisplay,
    describe: Option<Value>,
    explicit: bool,
}

struct ToolDisplayEntry {
    owner: String,
    name: String,
    display: ToolDisplay,
    explicit: bool,
    rank: UiRank,
    order: u64,
}

const TOOL_DISPLAY_KINDS: [&str; 5] = ["read", "edit", "write", "shell", "codemode"];

fn tool_display_from_value(value: &Value, api: &str) -> mlua::Result<(ToolDisplay, Option<Value>)> {
    let Value::Table(table) = value else {
        return Err(runtime_err(format!(
            "{api}: display must be a table, got {}",
            value.type_name()
        )));
    };
    for pair in table.pairs::<Value, Value>() {
        let (key, _) = pair?;
        let known = matches!(&key, Value::String(name)
            if ["label", "kind", "argument", "describe"].iter().any(|field| name.as_bytes() == field.as_bytes()));
        if !known {
            let shown = match &key {
                Value::String(name) => name
                    .to_str()
                    .map(|text| text.to_string())
                    .unwrap_or_default(),
                other => other.type_name().to_string(),
            };
            return Err(runtime_err(format!(
                "{api}: display.{shown} is not a known field; display accepts label, kind, argument and describe"
            )));
        }
    }
    let field = |name: &str| -> mlua::Result<Option<String>> {
        match table.get::<Value>(name)? {
            Value::Nil => Ok(None),
            Value::String(text) if !text.to_str()?.trim().is_empty() => {
                Ok(Some(text.to_str()?.to_string()))
            }
            _ => Err(runtime_err(format!(
                "{api}: display.{name} must be a non-empty string"
            ))),
        }
    };
    let display = ToolDisplay {
        label: field("label")?,
        kind: field("kind")?,
        argument: field("argument")?,
        describe: None,
    };
    let describe = match table.get::<Value>("describe")? {
        Value::Nil => None,
        value @ Value::Function(_) => Some(value),
        _ => {
            return Err(runtime_err(format!(
                "{api}: display.describe must be a function"
            )));
        }
    };
    if let Some(kind) = &display.kind
        && !TOOL_DISPLAY_KINDS.contains(&kind.as_str())
    {
        return Err(runtime_err(format!(
            "{api}: display.kind must be one of {}",
            TOOL_DISPLAY_KINDS.join(", ")
        )));
    }
    Ok((display, describe))
}

fn tool_detail_ui_key(name: &str) -> String {
    format!("tool_detail:{name}")
}

struct ListenerInfo {
    owner: String,
    event: String,
    export: String,
}

struct QueuedEvent {
    targets: Vec<(String, String)>,
    payload: JsonValue,
    services: Option<Arc<HostServices>>,
    /// Generation and token captured when the event was emitted.
    /// Delivery never re-stamps a queued event into a newer generation.
    generation: Generation,
    cancel: CancelToken,
    /// Emitting plugin context when the event was emitted during its
    /// (not yet committed) setup: the event is dropped unless that
    /// setup commits, so a failed setup leaks no events.
    gate: Option<Arc<PluginCtx>>,
}

#[derive(Default)]
struct EventQueue {
    queue: VecDeque<QueuedEvent>,
    draining: bool,
}

/// Builds the services for one invocation that does not supply its own
/// (session-scoped controls such as `mote.effort`). Installed by the
/// headless core for the current VM generation.
pub type ServicesFactory = Arc<dyn Fn() -> HostServices + Send + Sync>;

/// What the open session gives every callback, whatever services it has.
#[derive(Clone)]
pub struct SessionLink {
    /// The session's folder, where relative process folders start.
    pub directory: PathBuf,
    /// Hand the agent a message. True lets it start or prolong a turn.
    pub send: Arc<dyn Fn(crate::contracts::AgentMessage, bool) + Send + Sync>,
    /// The messages the user wrote that wait to be sent.
    pub queue: Arc<dyn Fn() -> Vec<PendingInput> + Send + Sync>,
    pub change_queue: queue::ChangeQueue,
    /// What the user wrote in the saved sessions, newest first.
    pub prompts: prompts::ReadPrompts,
    /// How to run another session.
    pub programs: SessionPrograms,
}

/// One process and the plugin functions that listen to it, by name.
struct ProcessEntry {
    process: Process,
    callbacks: BTreeMap<&'static str, Value>,
}

struct Shared {
    /// Unset while no session is open.
    session_link: Mutex<Option<SessionLink>>,
    /// Processes that run, or whose listeners are still being called.
    processes: Mutex<BTreeMap<(String, String), ProcessEntry>>,
    /// Where plugin repositories are kept. `None` in tests and embedding
    /// hosts that allow only local folders.
    plugin_paths: Option<PluginPaths>,
    /// Repositories `init.lua` names, in order.
    repos: Mutex<Vec<Repo>>,
    /// Folder of each plugin that came from a repository.
    plugin_folders: Mutex<BTreeMap<String, PathBuf>>,
    /// Per-coroutine services, keyed by Lua thread pointer.
    services: Mutex<HashMap<usize, Arc<HostServices>>>,
    /// Services for view actions invoked without explicit services.
    action_services: Mutex<Option<ServicesFactory>>,
    main_key: OnceLock<usize>,
    /// What `mote.register_export` published, by owner and name.
    exports: Mutex<BTreeMap<(String, String), Value>>,
    /// Functions the host calls for a registration, by owner and key. Apart
    /// from the exports, so a public name never reaches one or hides one.
    callbacks: Mutex<BTreeMap<(String, String), Value>>,
    listeners: Mutex<Vec<ListenerInfo>>,
    checks: Mutex<Vec<CheckRef>>,
    candidates: Mutex<BTreeMap<String, BTreeSet<String>>>,
    explicit: Mutex<BTreeMap<String, String>>,
    diagnostics: Mutex<Vec<Diagnostic>>,
    contributor_owners: Mutex<Vec<String>>,
    contribution_exports: Mutex<Vec<(String, String)>>,
    committed_owners: Mutex<BTreeSet<String>>,
    tool_checks: Mutex<Vec<ToolCheckRef>>,
    tool_filters: Mutex<Vec<ToolFilterRef>>,
    reply_filters: Mutex<Vec<ReplyFilterRef>>,
    tool_defs: Mutex<Vec<ToolDef>>,
    tool_detail_defaults: Mutex<Vec<ToolDetailDefault>>,
    tool_displays: Mutex<Vec<ToolDisplayEntry>>,
    themes: Mutex<BTreeMap<String, ThemeRegistration>>,
    ui: Mutex<BTreeMap<String, UiSelection>>,
    looks: Mutex<Looks>,
    look_revision: AtomicU64,
    /// The number of the newest wish, and what is shown.
    shown: Mutex<(u64, Option<Arc<Shown>>)>,
    /// Where `mote.settings` files live. `None` refuses writes.
    settings_root: Option<PathBuf>,
    /// Owners already told that their settings file is unusable.
    settings_reported: Mutex<BTreeSet<String>>,
    selected_theme: Mutex<Option<String>>,
    commands: Mutex<Vec<PluginCommand>>,
    /// Views with the order they were committed in.
    views: Mutex<Vec<(u64, ViewRegistration)>>,
    /// Views that a plugin suggests to hide, as `owner/id`.
    hidden_views: Mutex<BTreeSet<String>>,
    actions: Mutex<Vec<ViewActionRegistration>>,
    editors: Mutex<Vec<EditorRef>>,
    autocomplete_contributors: Mutex<Vec<AutocompleteContributorRef>>,
    autocomplete_filters: Mutex<Vec<AutocompleteFilterRef>>,
    autocomplete_rankers: Mutex<Vec<AutocompleteRankerRef>>,
    refresh_queue: Mutex<Vec<RefreshRequest>>,
    /// Delayed refresh requests for the frontend to schedule.
    refresh_timers: Mutex<Vec<RefreshTimer>>,
    /// `mote.ui.after`, on the frontend clock.
    ui_timers: Mutex<Timers>,
    /// `mote.timers.after`, on the runtime clock.
    timers: Mutex<Timers>,
    picks: Mutex<pick::Picks>,
    /// Notices from `mote.ui.notify`, drained by the frontend.
    notices: Mutex<Vec<PendingNotice>>,
    /// Rate windows of `mote.ui.notify`, per owner.
    notify_windows: Mutex<HashMap<String, NotifyWindow>>,
    /// Signalled on every effective [`Shared::queue_refresh`] push.
    /// Waiters register interest *before* checking the queue
    /// (`Notified::enable`), so a push racing the check is never
    /// missed.
    refresh_notify: tokio::sync::Notify,
    /// Set when autocomplete suggestions already given are out of date.
    suggestions: suggestions::Suggestions,
    files: files::SessionFiles,
    view_revisions: Mutex<BTreeMap<(String, String), u64>>,
    ui_revision: AtomicU64,
    events: Mutex<EventQueue>,
    /// Weak on purpose: the owner task holds this `Shared` (through the
    /// closures in the VM) and the drainer needs the handle, so a
    /// strong handle here would be a permanent self-cycle keeping the
    /// owner task alive after `Loaded` is dropped. `Loaded` keeps the
    /// strong `Arc<HostHandle>` guard.
    handle: Mutex<Option<Weak<HostHandle>>>,
    counter: AtomicU64,
}

impl Shared {
    fn new() -> Shared {
        Shared {
            plugin_paths: None,
            repos: Mutex::new(Vec::new()),
            plugin_folders: Mutex::new(BTreeMap::new()),
            services: Mutex::new(HashMap::new()),
            main_key: OnceLock::new(),
            exports: Mutex::new(BTreeMap::new()),
            callbacks: Mutex::new(BTreeMap::new()),
            listeners: Mutex::new(Vec::new()),
            checks: Mutex::new(Vec::new()),
            candidates: Mutex::new(BTreeMap::new()),
            explicit: Mutex::new(BTreeMap::new()),
            diagnostics: Mutex::new(Vec::new()),
            contributor_owners: Mutex::new(Vec::new()),
            contribution_exports: Mutex::new(Vec::new()),
            committed_owners: Mutex::new(BTreeSet::new()),
            tool_checks: Mutex::new(Vec::new()),
            tool_filters: Mutex::new(Vec::new()),
            reply_filters: Mutex::new(Vec::new()),
            tool_defs: Mutex::new(Vec::new()),
            tool_detail_defaults: Mutex::new(Vec::new()),
            tool_displays: Mutex::new(Vec::new()),
            themes: Mutex::new(BTreeMap::new()),
            ui: Mutex::new(BTreeMap::new()),
            looks: Mutex::new(Looks::default()),
            look_revision: AtomicU64::new(0),
            shown: Mutex::default(),
            settings_root: None,
            settings_reported: Mutex::new(BTreeSet::new()),
            selected_theme: Mutex::new(None),
            action_services: Mutex::new(None),
            session_link: Mutex::new(None),
            processes: Mutex::new(BTreeMap::new()),
            commands: Mutex::new(Vec::new()),
            views: Mutex::new(Vec::new()),
            hidden_views: Mutex::new(BTreeSet::new()),
            actions: Mutex::new(Vec::new()),
            editors: Mutex::new(Vec::new()),
            autocomplete_contributors: Mutex::new(Vec::new()),
            autocomplete_filters: Mutex::new(Vec::new()),
            autocomplete_rankers: Mutex::new(Vec::new()),
            refresh_queue: Mutex::new(Vec::new()),
            refresh_timers: Mutex::new(Vec::new()),
            ui_timers: Mutex::default(),
            timers: Mutex::default(),
            picks: Mutex::default(),
            notices: Mutex::new(Vec::new()),
            notify_windows: Mutex::new(HashMap::new()),
            refresh_notify: tokio::sync::Notify::new(),
            suggestions: Default::default(),
            files: files::SessionFiles::default(),
            view_revisions: Mutex::new(BTreeMap::new()),
            ui_revision: AtomicU64::new(0),
            events: Mutex::new(EventQueue::default()),
            handle: Mutex::new(None),
            counter: AtomicU64::new(0),
        }
    }

    fn git_repo(&self, location: &str, pin: Pin) -> Result<Repo, String> {
        let paths = self
            .plugin_paths
            .as_ref()
            .ok_or_else(|| format!("{location}: this session cannot use git plugins"))?;
        Repo::git(location, pin, &paths.checkouts)
    }

    fn next_id(&self) -> u64 {
        self.counter.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn diagnostic(&self, owner: Option<&str>, message: impl Into<String>) {
        self.diagnostics
            .lock()
            .unwrap()
            .push(Diagnostic::new(owner.map(str::to_string), message));
    }

    fn insert_callback(&self, owner: &str, export: &str, value: Value) {
        self.callbacks
            .lock()
            .unwrap()
            .insert((owner.to_string(), export.to_string()), value);
    }

    fn apply_pending(&self, owner: &str, pending: PendingRegs) {
        for (name, value) in pending.exports {
            self.exports
                .lock()
                .unwrap()
                .insert((owner.to_string(), name), value);
        }
        for (key, value) in pending.callbacks {
            self.insert_callback(owner, &key, value);
        }
        for (source, value) in pending.checks {
            let export = format!("completion:{source}");
            self.insert_callback(owner, &export, value);
            let mut checks = self.checks.lock().unwrap();
            checks.retain(|check| !(check.owner == owner && check.source == source));
            checks.push(CheckRef {
                owner: owner.to_string(),
                source,
                export,
            });
        }
        for (event, value) in pending.listeners {
            let export = format!("event:{event}:{}", self.next_id());
            self.insert_callback(owner, &export, value);
            self.listeners.lock().unwrap().push(ListenerInfo {
                owner: owner.to_string(),
                event,
                export,
            });
        }
        for (export, value) in pending.contributions {
            self.insert_callback(owner, &export, value);
            self.contribution_exports
                .lock()
                .unwrap()
                .push((owner.to_string(), export));
            let mut owners = self.contributor_owners.lock().unwrap();
            if !owners.iter().any(|existing| existing == owner) {
                owners.push(owner.to_string());
            }
        }
        for (tool, value) in pending.tool_checks {
            let export = format!("tool-check:{tool}:{}", self.next_id());
            self.insert_callback(owner, &export, value);
            self.tool_checks.lock().unwrap().push(ToolCheckRef {
                owner: owner.to_string(),
                tool,
                export,
            });
        }
        for value in pending.tool_filters {
            let export = format!("tool-filter:{}", self.next_id());
            self.insert_callback(owner, &export, value);
            self.tool_filters.lock().unwrap().push(ToolFilterRef {
                owner: owner.to_string(),
                export,
            });
        }
        for value in pending.reply_filters {
            let export = format!("reply-filter:{}", self.next_id());
            self.insert_callback(owner, &export, value);
            self.reply_filters.lock().unwrap().push(ReplyFilterRef {
                owner: owner.to_string(),
                export,
            });
        }
        for (name, schema, availability) in pending.tool_defs {
            let mut defs = self.tool_defs.lock().unwrap();
            defs.retain(|def| !(def.owner == owner && def.name == name));
            defs.push(ToolDef {
                owner: owner.to_string(),
                name,
                schema,
                availability,
            });
        }
        for (name, value, rank) in pending.tool_detail_defaults {
            let export = format!("tool-detail:{name}");
            self.insert_callback(owner, &export, value);
            let mut defaults = self.tool_detail_defaults.lock().unwrap();
            defaults.retain(|entry| !(entry.owner == owner && entry.name == name));
            let order = self.ui_revision.fetch_add(1, Ordering::SeqCst) + 1;
            defaults.push(ToolDetailDefault {
                owner: owner.to_string(),
                name,
                component: UiComponent::Callback {
                    owner: owner.to_string(),
                    export,
                },
                rank,
                order,
            });
        }
        for (registration, rank) in pending.tool_displays {
            let ToolDisplayReg {
                name,
                mut display,
                describe,
                explicit,
            } = registration;
            if let Some(value) = describe {
                // The tool's own function and a hint for it are kept apart.
                let role = if explicit { "display" } else { "tool" };
                let export = format!("tool-describe:{role}:{name}");
                self.insert_callback(owner, &export, value);
                display.describe = Some(UiComponent::Callback {
                    owner: owner.to_string(),
                    export,
                });
            }
            let order = self.ui_revision.fetch_add(1, Ordering::SeqCst) + 1;
            let mut displays = self.tool_displays.lock().unwrap();
            displays.retain(|entry| {
                !(entry.owner == owner && entry.name == name && entry.explicit == explicit)
            });
            displays.push(ToolDisplayEntry {
                owner: owner.to_string(),
                name,
                display,
                explicit,
                rank,
                order,
            });
        }
        for (role, owner) in pending.explicit {
            self.explicit.lock().unwrap().insert(role, owner);
        }
        for pending_command in pending.commands {
            // Handler/completer keys are separate internal namespaces
            // (see `commands::command_handler_export`): a command named
            // `foo.complete` must not overwrite `foo`'s completer.
            let export = command_handler_export(&pending_command.name);
            self.insert_callback(owner, &export, pending_command.handler);
            let complete_export = pending_command.complete.map(|value| {
                let complete_export = command_complete_export(&pending_command.name);
                self.insert_callback(owner, &complete_export, value);
                complete_export
            });
            let mut commands = self.commands.lock().unwrap();
            commands.retain(|existing| {
                !(existing.owner == owner && existing.name == pending_command.name)
            });
            commands.push(PluginCommand {
                owner: owner.to_string(),
                name: pending_command.name,
                description: pending_command.description,
                target: pending_command.target,
                required_args: pending_command.required_args,
                completions: pending_command.completions,
                export,
                complete_export,
            });
        }
        self.hidden_views
            .lock()
            .unwrap()
            .extend(pending.hidden_views);
        for view in pending.views {
            let export = format!("view.{}.render", view.view_id);
            self.insert_callback(owner, &export, view.render.clone());
            let view = view.registered(owner, export);
            let order = self.ui_revision.fetch_add(1, Ordering::SeqCst) + 1;
            let mut views = self.views.lock().unwrap();
            views.retain(|(_, old)| !(old.owner == owner && old.view_id == view.view_id));
            views.push((order, view));
        }
        for (action_name, view_id, scope, shortcut, priority, when, value) in pending.actions {
            let export = format!("action.{action_name}");
            self.insert_callback(owner, &export, value);
            let mut actions = self.actions.lock().unwrap();
            actions.retain(|action| !(action.owner == owner && action.action_name == action_name));
            actions.push(ViewActionRegistration {
                when,
                owner: owner.to_string(),
                action_name,
                view_id,
                scope,
                shortcut,
                priority,
                export,
            });
        }
        for value in pending.editors {
            let export = "editor.input".to_string();
            self.insert_callback(owner, &export, value);
            let mut editors = self.editors.lock().unwrap();
            editors.retain(|editor| editor.owner != owner);
            editors.push(EditorRef {
                owner: owner.to_string(),
                export,
            });
        }
        for (source, value, trigger) in pending.autocomplete_contributors {
            let export = format!("autocomplete.contribute:{source}");
            self.insert_callback(owner, &export, value);
            let mut contributors = self.autocomplete_contributors.lock().unwrap();
            contributors.retain(|c| !(c.owner == owner && c.source == source));
            contributors.push(AutocompleteContributorRef {
                owner: owner.to_string(),
                source,
                export,
                trigger,
            });
        }
        for value in pending.autocomplete_filters {
            let export = format!("autocomplete.filter:{}", self.next_id());
            self.insert_callback(owner, &export, value);
            self.autocomplete_filters
                .lock()
                .unwrap()
                .push(AutocompleteFilterRef {
                    owner: owner.to_string(),
                    export,
                });
        }
        for value in pending.autocomplete_rankers {
            let export = "autocomplete.ranker".to_string();
            self.insert_callback(owner, &export, value);
            let mut rankers = self.autocomplete_rankers.lock().unwrap();
            rankers.retain(|ranker| ranker.owner != owner);
            rankers.push(AutocompleteRankerRef {
                owner: owner.to_string(),
                export,
            });
        }
        for (view_id, generation, delay_ms) in pending.refreshes {
            if delay_ms > 0 {
                self.refresh_timers.lock().unwrap().push(RefreshTimer {
                    owner: owner.to_string(),
                    view_id,
                    delay_ms,
                });
            } else {
                self.queue_refresh(owner, &view_id, generation);
            }
        }
        for (name, definition) in pending.themes {
            let mut themes = self.themes.lock().unwrap();
            let replace = themes
                .get(&name)
                .map(|existing| Self::may_replace(&existing.owner, owner))
                .unwrap_or(true);
            if replace {
                themes.insert(
                    name.clone(),
                    ThemeRegistration {
                        owner: owner.to_string(),
                        name,
                        definition,
                    },
                );
            }
        }
        for registration in pending.ui {
            let mut ui = self.ui.lock().unwrap();
            let replace = match ui.get(&registration.surface) {
                Some(existing) => registration.rank >= existing.rank,
                None => true,
            };
            if !replace {
                continue;
            }
            if let Some(callback) = registration.callback {
                if let UiComponent::Callback {
                    owner: callback_owner,
                    export,
                } = &registration.component
                {
                    self.insert_callback(callback_owner, export, callback);
                }
            }
            let order = self.ui_revision.fetch_add(1, Ordering::SeqCst) + 1;
            ui.insert(
                registration.surface,
                UiSelection {
                    rank: registration.rank,
                    component: registration.component,
                    order,
                },
            );
        }
        if let Some(theme) = pending.selected_theme {
            *self.selected_theme.lock().unwrap() = Some(theme);
        }
        if !pending.candidates.is_empty() {
            let mut candidates = self.candidates.lock().unwrap();
            for role in pending.candidates {
                candidates
                    .entry(role)
                    .or_default()
                    .insert(owner.to_string());
            }
        }
        self.committed_owners
            .lock()
            .unwrap()
            .insert(owner.to_string());
    }

    /// The winning component of one surface among the committed
    /// registrations and the looks: highest rank, then latest position.
    fn effective_ui(&self, surface: &str) -> Option<(UiRank, u64, UiComponent)> {
        let base = self
            .ui
            .lock()
            .unwrap()
            .get(surface)
            .map(|selection| (selection.rank, selection.order, selection.component.clone()));
        let looks = self.looks.lock().unwrap();
        let look = looks
            .active
            .values()
            .filter_map(|look| {
                look.ui
                    .get(surface)
                    .map(|component| (look.rank, look.order, component))
            })
            .max_by_key(|(rank, order, _)| (*rank, *order));
        match (base, look) {
            (Some(base), Some(look)) if (base.0, base.1) > (look.0, look.1) => Some(base),
            (_, Some((rank, order, component))) => Some((rank, order, component.clone())),
            (base, None) => base,
        }
    }

    /// Replace `owner`'s look with `regs`, or remove it with `None`. Returns
    /// whether anything changed.
    fn swap_look(&self, owner: &str, rank: UiRank, order: u64, regs: Option<LookRegs>) -> bool {
        let mut looks = self.looks.lock().unwrap();
        let previous = looks.active.remove(owner);
        if previous.is_none() && regs.is_none() {
            return false;
        }
        if let Some(stale) = looks.retired.remove(owner) {
            let mut callbacks = self.callbacks.lock().unwrap();
            for export in stale {
                callbacks.remove(&(owner.to_string(), export));
            }
        }
        if let Some(previous) = previous {
            looks.retired.insert(owner.to_string(), previous.exports);
        }
        if let Some(regs) = regs {
            let look = self.build_look(owner, rank, order, regs);
            looks.active.insert(owner.to_string(), look);
        }
        self.ui_revision.fetch_add(1, Ordering::SeqCst);
        self.look_revision.fetch_add(1, Ordering::SeqCst);
        true
    }

    /// Give every callback of a look its own function key, so it never
    /// overwrites one registered outside the look.
    fn build_look(&self, owner: &str, rank: UiRank, order: u64, regs: LookRegs) -> Look {
        let prefix = format!("look:{}", self.next_id());
        let mut exports = BTreeSet::new();
        let mut callback = |name: String, value: Value| {
            let export = format!("{prefix}:{name}");
            self.insert_callback(owner, &export, value);
            exports.insert(export.clone());
            export
        };
        let component = |export: String| UiComponent::Callback {
            owner: owner.to_string(),
            export,
        };
        let mut ui = BTreeMap::new();
        for registration in regs.ui {
            let drawn = match registration.callback {
                Some(value) => component(callback(format!("ui.{}", registration.surface), value)),
                None => registration.component,
            };
            ui.insert(registration.surface, drawn);
        }
        let mut views: Vec<ViewRegistration> = Vec::new();
        for view in regs.views {
            let export = callback(format!("view.{}.render", view.view_id), view.render.clone());
            views.retain(|old| old.view_id != view.view_id);
            views.push(view.registered(owner, export));
        }
        let mut tool_details = BTreeMap::new();
        for (name, value) in regs.tool_detail_defaults {
            let export = callback(format!("tool-detail:{name}"), value);
            tool_details.insert(name, component(export));
        }
        let mut tool_displays: Vec<(String, ToolDisplay, bool)> = Vec::new();
        for registration in regs.tool_displays {
            let ToolDisplayReg {
                name,
                mut display,
                describe,
                explicit,
            } = registration;
            if let Some(value) = describe {
                let role = if explicit { "display" } else { "tool" };
                let export = callback(format!("tool-describe:{role}:{name}"), value);
                display.describe = Some(component(export));
            }
            tool_displays
                .retain(|(other, _, was_explicit)| !(*other == name && *was_explicit == explicit));
            tool_displays.push((name, display, explicit));
        }
        Look {
            rank,
            order,
            ui,
            views,
            hidden_views: regs.hidden_views,
            tool_details,
            tool_displays,
            exports: exports.into_iter().collect(),
        }
    }

    /// Bundled definitions establish defaults only: an already committed
    /// user definition wins, and a bundled registration can replace an
    /// earlier bundled registration during a reload. Repeated registration
    /// by the same owner replaces that owner's prior definition.
    fn may_replace(existing_owner: &str, new_owner: &str) -> bool {
        existing_owner == new_owner || assets::is_embedded_owner(existing_owner)
    }

    /// Queue one refresh, coalesced per (owner, view): repeat
    /// requests for a view already pending are dropped (decision
    /// 0048 per-frame coalescing).
    /// Number a wish to show something, so a later one wins even if this one
    /// takes longer to be ready.
    fn next_show(&self) -> u64 {
        let mut shown = self.shown.lock().unwrap();
        shown.0 += 1;
        shown.0
    }

    fn show(&self, order: u64, wanted: Option<Arc<Shown>>, generation: Generation) {
        {
            let mut shown = self.shown.lock().unwrap();
            if shown.0 != order {
                return;
            }
            shown.1 = wanted;
        }
        // Wakes the terminal, which then looks here.
        self.queue_refresh("", SHOWN_REFRESH_TARGET, generation);
    }

    fn queue_refresh(&self, owner: &str, view_id: &str, generation: Generation) {
        {
            let mut queue = self.refresh_queue.lock().unwrap();
            // Coalesce within a generation only: a stale-generation
            // pending entry must not swallow a current-generation
            // request (the drain discards the stale one).
            if queue.iter().any(|req| {
                req.owner == owner && req.view_id == view_id && req.generation == generation
            }) {
                return;
            }
            queue.push(RefreshRequest {
                owner: owner.to_string(),
                view_id: view_id.to_string(),
                generation,
            });
        }
        // Only committed requests reach here: setup-time requests
        // sit in the pending transaction and are applied on commit
        // (rolled-back setups never queue nor notify).
        self.refresh_notify.notify_waiters();
    }

    fn next_view_revision(&self, owner: &str, view_id: &str) -> u64 {
        let mut revisions = self.view_revisions.lock().unwrap();
        let entry = revisions
            .entry((owner.to_string(), view_id.to_string()))
            .or_insert(0);
        *entry += 1;
        *entry
    }

    /// Generation/token stamp for a newly queued event: the emitting
    /// callback's services when present, else the handle's current
    /// generation at emit time.
    fn event_stamp(&self, services: &Option<Arc<HostServices>>) -> (Generation, CancelToken) {
        if let Some(services) = services {
            return (services.generation, services.cancel.clone());
        }
        if let Some(handle) = self.handle.lock().unwrap().as_ref().and_then(Weak::upgrade) {
            return (handle.generation(), handle.cancel_token());
        }
        (1, CancelToken::new())
    }

    fn services_for(&self, lua: &Lua) -> Option<Arc<HostServices>> {
        let key = lua.current_thread().to_pointer() as usize;
        if let Some(services) = self.services.lock().unwrap().get(&key) {
            return Some(services.clone());
        }
        // During load, synchronous top-level code runs on the main
        // thread under the load-time default services.
        let main = *self.main_key.get()?;
        self.services.lock().unwrap().get(&main).cloned()
    }
}

/// Per-plugin registration context captured by its `mote` closures.
/// While `pending` is present (chunk evaluation + setup) registrations
/// collect privately and commit only on success; afterwards (`None`)
/// registrations commit immediately.
struct PluginCtx {
    owner: String,
    shared: Arc<Shared>,
    pending: Mutex<Option<PendingRegs>>,
    contrib_seq: AtomicU64,
    /// `mote.use` is configuration-only: true solely for the `init`
    /// context (and inline spec entries defined by init), whose
    /// pending selections commit only when the init evaluation or the
    /// inline setup succeeds.
    allow_use: bool,
    ui_rank: UiRank,
    committed: std::sync::atomic::AtomicBool,
    /// Load position, set at commit. Looks keep it across swaps.
    slot: AtomicU64,
    /// Present while a `mote.ui.set_look` function runs.
    capture: Mutex<Option<LookRegs>>,
}

impl PluginCtx {
    fn new(owner: &str, shared: Arc<Shared>, allow_use: bool, ui_rank: UiRank) -> Arc<PluginCtx> {
        Arc::new(PluginCtx {
            owner: owner.to_string(),
            shared,
            pending: Mutex::new(Some(PendingRegs::default())),
            contrib_seq: AtomicU64::new(0),
            allow_use,
            ui_rank,
            committed: std::sync::atomic::AtomicBool::new(false),
            slot: AtomicU64::new(0),
            capture: Mutex::new(None),
        })
    }

    fn in_look(&self) -> bool {
        self.capture.lock().unwrap().is_some()
    }

    /// `mote.ui.set_look`. `build` runs to completion on the caller's thread,
    /// so it cannot await and no other callback can register in between.
    fn set_look(&self, lua: &Lua, build: Option<Function>) -> mlua::Result<()> {
        {
            let mut capture = self.capture.lock().unwrap();
            if capture.is_some() {
                return Err(runtime_err("mote.ui.set_look cannot be nested"));
            }
            if build.is_some() {
                *capture = Some(LookRegs::default());
            }
        }
        let regs = match build {
            Some(build) => {
                let result = build.call::<()>(());
                let regs = self.capture.lock().unwrap().take().unwrap_or_default();
                // On failure the collected registrations are dropped, and
                // the old look stays.
                result?;
                Some(regs)
            }
            None => None,
        };
        let mut pending = self.pending.lock().unwrap();
        if let Some(pending) = &mut *pending {
            pending.look = Some(regs);
            return Ok(());
        }
        drop(pending);
        let slot = self.slot.load(Ordering::SeqCst);
        if self.shared.swap_look(&self.owner, self.ui_rank, slot, regs) {
            self.shared
                .queue_refresh(&self.owner, LOOK_REFRESH_TARGET, self.generation_for(lua));
        }
        Ok(())
    }

    fn is_committed(&self) -> bool {
        self.committed.load(Ordering::SeqCst)
    }

    fn add_use(&self, role: String, owner: String) -> mlua::Result<()> {
        if !self.allow_use {
            return Err(runtime_err(
                "mote.use may only be called from init.lua configuration",
            ));
        }
        let mut pending = self.pending.lock().unwrap();
        match &mut *pending {
            Some(pending) => {
                pending.explicit.push((role, owner));
                Ok(())
            }
            None => Err(runtime_err(
                "mote.use may only be called during init.lua configuration",
            )),
        }
    }

    fn commit(&self) {
        let taken = self.pending.lock().unwrap().take();
        if let Some(mut pending) = taken {
            let look = pending.look.take();
            self.shared.apply_pending(&self.owner, pending);
            // Taken after this owner's own registrations, so its look beats
            // them, and before any later owner's.
            let slot = self.shared.ui_revision.fetch_add(1, Ordering::SeqCst) + 1;
            self.slot.store(slot, Ordering::SeqCst);
            if let Some(look) = look {
                self.shared.swap_look(&self.owner, self.ui_rank, slot, look);
            }
        }
        self.committed.store(true, Ordering::SeqCst);
    }

    /// Collect a registration until setup succeeds, or apply it now.
    fn register(&self, add: impl FnOnce(&mut PendingRegs)) {
        let mut pending = self.pending.lock().unwrap();
        if let Some(pending) = &mut *pending {
            return add(pending);
        }
        drop(pending);
        let mut now = PendingRegs::default();
        add(&mut now);
        self.shared.apply_pending(&self.owner, now);
    }

    fn add_ui(&self, surface: String, value: Value) -> mlua::Result<()> {
        let (component, callback) = match value {
            Value::Function(func) => {
                let component = UiComponent::Callback {
                    owner: self.owner.clone(),
                    export: format!("ui.{surface}"),
                };
                (component, Some(Value::Function(func)))
            }
            Value::Table(table) => {
                let json = lua_to_json(&Value::Table(table)).map_err(runtime_err)?;
                let component = UiComponent::Static {
                    owner: self.owner.clone(),
                    value: json,
                };
                (component, None)
            }
            other => {
                return Err(runtime_err(format!(
                    "mote.ui.{surface} expects a function or table, got {}",
                    other.type_name()
                )));
            }
        };
        let registration = PendingUi {
            surface,
            component,
            callback,
            rank: self.ui_rank,
        };
        if let Some(look) = &mut *self.capture.lock().unwrap() {
            look.ui.push(registration);
            return Ok(());
        }
        self.register(|regs| regs.ui.push(registration));
        Ok(())
    }

    fn add_callback(&self, key: impl Into<String>, value: Value) {
        self.register(|regs| regs.callbacks.push((key.into(), value)));
    }

    fn add_candidate(&self, role: impl Into<String>) {
        self.register(|regs| regs.candidates.push(role.into()));
    }

    fn add_tool_detail_default(&self, name: String, value: Value) {
        if let Some(look) = &mut *self.capture.lock().unwrap() {
            look.tool_detail_defaults.push((name, value));
            return;
        }
        self.register(|regs| regs.tool_detail_defaults.push((name, value, self.ui_rank)));
    }

    fn add_tool_display(
        &self,
        name: String,
        (display, describe): (ToolDisplay, Option<Value>),
        explicit: bool,
    ) {
        let registration = ToolDisplayReg {
            name,
            display,
            describe,
            explicit,
        };
        if let Some(look) = &mut *self.capture.lock().unwrap() {
            look.tool_displays.push(registration);
            return;
        }
        self.register(|regs| regs.tool_displays.push((registration, self.ui_rank)));
    }

    fn add_hidden_view(&self, name: String) {
        if let Some(look) = &mut *self.capture.lock().unwrap() {
            look.hidden_views.push(name);
            return;
        }
        self.register(|regs| regs.hidden_views.push(name));
    }

    fn add_view(&self, view: PendingView) {
        if let Some(look) = &mut *self.capture.lock().unwrap() {
            look.views.push(view);
            return;
        }
        self.register(|regs| regs.views.push(view));
    }

    /// The message of a settings failure. An unusable file is also recorded
    /// once as this owner's diagnostic, and shown as a warning when nothing
    /// else would show it (after setup).
    fn report_settings(&self, error: &settings::SettingsError) -> String {
        let message = match error {
            settings::SettingsError::Malformed(message) => message,
            settings::SettingsError::Failed(message) => return message.clone(),
        };
        if self
            .shared
            .settings_reported
            .lock()
            .unwrap()
            .insert(self.owner.clone())
        {
            self.shared.diagnostic(Some(&self.owner), message.clone());
            if self.is_committed() {
                self.shared.notices.lock().unwrap().push(PendingNotice {
                    owner: None,
                    text: format!("{}: {message}", self.owner),
                    level: "warning".to_string(),
                    persist: false,
                });
            }
        }
        message.clone()
    }

    /// Queue a notice from `mote.ui.notify`. Rate-limited per owner: after
    /// [`NOTIFY_LIMIT`] notices in one [`NOTIFY_WINDOW`] the rest are dropped,
    /// and one warning says so.
    fn notify(&self, text: String, level: String, persist: bool) {
        let now = Instant::now();
        let mut windows = self.shared.notify_windows.lock().unwrap();
        let window = windows.entry(self.owner.clone()).or_insert(NotifyWindow {
            start: now,
            count: 0,
            dropped: false,
        });
        if now.duration_since(window.start) >= NOTIFY_WINDOW {
            *window = NotifyWindow {
                start: now,
                count: 0,
                dropped: false,
            };
        }
        let mut queue = self.shared.notices.lock().unwrap();
        if window.count < NOTIFY_LIMIT {
            window.count += 1;
            queue.push(PendingNotice {
                owner: Some(self.owner.clone()),
                text,
                level,
                persist,
            });
        } else if !window.dropped {
            window.dropped = true;
            queue.push(PendingNotice {
                owner: None,
                text: format!(
                    "{} sent more than {NOTIFY_LIMIT} notices in {} s; further notices are dropped for now",
                    self.owner,
                    NOTIFY_WINDOW.as_secs()
                ),
                level: "warning".to_string(),
                persist: false,
            });
        }
    }

    /// Schedule `callback` to run after `delay_ms` on `clock`. A later call
    /// with the same key replaces both the callback and the pending time.
    /// `api` names the Lua function in errors.
    fn after(
        &self,
        lua: &Lua,
        clock: Clock,
        api: &str,
        (key, delay, callback): (Value, Value, Value),
    ) -> mlua::Result<()> {
        let fail = |message: String| Err(runtime_err(format!("{api}: {message}")));
        let Value::String(key) = key else {
            return fail("key must be a string".into());
        };
        let key = key.to_str()?.to_string();
        if key.trim().is_empty() {
            return fail("key must not be empty".into());
        }
        let delay_ms = match delay {
            Value::Integer(ms) if ms >= 0 => Some(ms as u64),
            Value::Number(ms) if ms.is_finite() && ms >= 0.0 => Some(ms.round() as u64),
            _ => None,
        };
        let Some(delay_ms) = delay_ms.filter(|ms| *ms <= DELAY_MAX_MS) else {
            return fail(format!(
                "delay must be a number of milliseconds from 0 to {DELAY_MAX_MS}"
            ));
        };
        if !matches!(callback, Value::Function(_)) {
            return fail("callback must be a function".into());
        }
        let timers = match clock {
            Clock::Runtime => &self.shared.timers,
            Clock::Frontend => &self.shared.ui_timers,
        };
        let request = AfterRequest {
            owner: self.owner.clone(),
            key: key.clone(),
            delay_ms,
            id: self.shared.next_id(),
            generation: self.generation_for(lua),
        };
        {
            let mut timers = timers.lock().unwrap();
            let slot = (self.owner.clone(), key);
            let owned = timers.callbacks.keys();
            if !timers.callbacks.contains_key(&slot)
                && owned.filter(|(owner, _)| *owner == self.owner).count() >= AFTER_LIMIT
            {
                return fail(format!("{AFTER_LIMIT} callbacks are already pending"));
            }
            let replaced = timers.callbacks.insert(slot, (request.id, callback));
            if let Some((id, _)) = replaced {
                timers.requests.retain(|request| request.id != id);
                if let Some(task) = timers.waiting.remove(&id) {
                    task.abort();
                }
            }
            timers.requests.push(request);
        }
        if matches!(clock, Clock::Runtime) {
            start_timers(&self.shared);
        }
        Ok(())
    }

    fn send_to_agent(&self, text: String, wake: bool) -> mlua::Result<()> {
        if text.trim().is_empty() {
            return Err(runtime_err("mote.agent.send: the text is empty"));
        }
        if text.len() > AGENT_MESSAGE_LIMIT {
            return Err(runtime_err(format!(
                "mote.agent.send: the text is longer than {AGENT_MESSAGE_LIMIT} bytes"
            )));
        }
        let link = self.shared.session_link.lock().unwrap().clone();
        let link = link.ok_or_else(|| runtime_err("mote.agent.send: no session is open"))?;
        let from = self.owner.clone();
        (link.send)(crate::contracts::AgentMessage { from, text }, wake);
        Ok(())
    }

    fn spawn_process(&self, lua: &Lua, spec: &Table) -> mlua::Result<ProcessHandle> {
        let fail = |message: String| runtime_err(format!("mote.process.spawn: {message}"));
        if !self.is_committed() {
            return Err(fail("call it from a callback, not during setup".into()));
        }
        let program = match spec.get::<Value>("command")? {
            Value::String(line) if !line.to_str()?.trim().is_empty() => {
                process::Program::Shell(line.to_str()?.to_string())
            }
            Value::Table(words) if words.raw_len() > 0 => {
                process::Program::Direct(words.sequence_values().collect::<Result<_, _>>()?)
            }
            _ => return Err(fail("`command` must be a command line or a list".into())),
        };
        let base = match self.shared.session_link.lock().unwrap().as_ref() {
            Some(link) => link.directory.clone(),
            None => absolute_path(Path::new(".")),
        };
        let cwd = match spec.get::<Option<String>>("cwd")? {
            Some(cwd) => base.join(cwd),
            None => base,
        };
        if !cwd.is_dir() {
            return Err(fail(format!("no folder {}", cwd.display())));
        }
        let env = spec.get::<Option<BTreeMap<String, String>>>("env")?;
        let input = spec.get::<Option<bool>>("input")?.unwrap_or(false);
        let callback = |name: &str| match spec.get::<Value>(name)? {
            Value::Nil => Ok(None),
            value @ Value::Function(_) => Ok(Some(value)),
            _ => Err(fail(format!("`{name}` must be a function"))),
        };
        let (on_lines, on_exit) = (callback("on_lines")?, callback("on_exit")?);
        let (handle, host) = self.live_host().map_err(fail)?;
        let generation = self.generation_for(lua);
        if host.generation() != generation {
            return Err(fault_err(Fault::Cancelled));
        }
        let key = (
            self.owner.clone(),
            format!("process-{}", self.shared.next_id()),
        );
        // Held until the entry is in place, so its first line finds it.
        let mut processes = self.shared.processes.lock().unwrap();
        let process = process::spawn(
            process::Spec {
                program,
                cwd,
                env: env.unwrap_or_default(),
                input,
                grace: process::STOP_GRACE,
            },
            host.cancel_token(),
            process::Hears::Lines(process_listener(
                handle,
                Arc::downgrade(&self.shared),
                key.clone(),
                generation,
                on_lines.is_some(),
                on_exit.is_some(),
            )),
        )
        .map_err(fail)?;
        processes.insert(
            key,
            ProcessEntry {
                process: process.clone(),
                callbacks: [("on_lines", on_lines), ("on_exit", on_exit)]
                    .into_iter()
                    .filter_map(|(name, value)| Some((name, value?)))
                    .collect(),
            },
        );
        Ok(ProcessHandle(process))
    }

    fn live_host(&self) -> Result<(Weak<HostHandle>, Arc<HostHandle>), String> {
        let handle = self.shared.handle.lock().unwrap().clone();
        let host = handle.as_ref().and_then(Weak::upgrade);
        handle
            .zip(host)
            .ok_or_else(|| "the plugin host is closed".to_string())
    }

    /// The host generation a callback running on `lua` belongs to.
    fn generation_for(&self, lua: &Lua) -> Generation {
        self.shared
            .services_for(lua)
            .map(|services| services.generation)
            .or_else(|| {
                self.shared
                    .handle
                    .lock()
                    .unwrap()
                    .as_ref()
                    .and_then(std::sync::Weak::upgrade)
                    .map(|handle| handle.generation())
            })
            .unwrap_or(1)
    }

    /// Queue a refresh. A delay goes to the frontend as a timer. Setup-time
    /// requests have no frontend yet, so they refresh immediately.
    fn request_refresh(&self, view_id: String, generation: Generation, delay_ms: u64) {
        let mut pending = self.pending.lock().unwrap();
        if delay_ms > 0 && pending.is_none() {
            self.shared
                .refresh_timers
                .lock()
                .unwrap()
                .push(RefreshTimer {
                    owner: self.owner.clone(),
                    view_id,
                    delay_ms,
                });
            return;
        }
        match &mut *pending {
            Some(pending) => pending.refreshes.push((view_id, generation, delay_ms)),
            None => {
                drop(pending);
                self.shared.queue_refresh(&self.owner, &view_id, generation);
            }
        }
    }

    fn add_contribution(&self, value: Value) {
        let seq = self.contrib_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let export = if seq == 1 {
            "prompt.contribute".to_string()
        } else {
            format!("prompt.contribute#{seq}")
        };
        self.register(|regs| regs.contributions.push((export, value)));
    }
}

/// Removes a per-thread services registration when the suspended
/// callback future is dropped (completion or cancellation), so a dead
/// thread pointer can never be reused under stale services.
struct ServicesGuard {
    shared: Arc<Shared>,
    key: usize,
    services: Arc<HostServices>,
}

impl Drop for ServicesGuard {
    fn drop(&mut self) {
        let mut map = self.shared.services.lock().unwrap();
        if let Some(existing) = map.get(&self.key) {
            if Arc::ptr_eq(existing, &self.services) {
                map.remove(&self.key);
            }
        }
    }
}

fn runtime_err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(message.into())
}

/// Lua-facing view of an effort status. `effective` is the level the next
/// request resolves to; `pending` is an unconfirmed save; `support` is
/// `levels`, `fixed`, `unsupported` or `unknown`.
fn effort_status_json(status: &crate::contracts::EffortStatus) -> JsonValue {
    let labels = |levels: &[crate::effort::EffortLevel]| -> Vec<String> {
        levels
            .iter()
            .map(|level| effort_choice_label(EffortChoice::Level(*level)))
            .collect()
    };
    let (support, available) = match &status.support {
        EffortSupport::Unknown => ("unknown", Vec::new()),
        EffortSupport::Unsupported => ("unsupported", Vec::new()),
        EffortSupport::Levels(levels) if levels.levels().len() == 1 => {
            ("fixed", labels(levels.levels()))
        }
        EffortSupport::Levels(levels) => ("levels", labels(levels.levels())),
    };
    json!({
        "requested": effort_choice_label(status.state.selected),
        "effective": status.next.effective.map(|level| effort_choice_label(EffortChoice::Level(level))),
        "pending": status.state.pending.map(effort_choice_label),
        "active": status.state.active.as_ref().and_then(|active| active.effective).map(|level| effort_choice_label(EffortChoice::Level(level))),
        "support": support,
        "available": available,
        "badge": effort_badge(&status.state, &status.support, &status.next),
        "report": effort_status_report(status),
    })
}

fn services_or_err(shared: &Shared, lua: &Lua) -> mlua::Result<Arc<HostServices>> {
    shared
        .services_for(lua)
        .ok_or_else(|| runtime_err("no active host services for this callback"))
}

// ---------------------------------------------------------------------------
// JSON <-> Lua conversion. Arrays produced from JSON (or marked with
// `mote.json.array()`) keep their array identity through empty tables, so
// `[]` and `{}` stay distinguishable in both directions.
// ---------------------------------------------------------------------------

fn mark_array(lua: &Lua, table: &Table) -> mlua::Result<()> {
    let meta = lua.create_table()?;
    meta.raw_set("__mote_array", true)?;
    table.set_metatable(Some(meta))
}

fn is_marked_array(table: &Table) -> bool {
    table
        .metatable()
        .and_then(|meta| meta.raw_get::<bool>("__mote_array").ok())
        .unwrap_or(false)
}

/// Per-`Lua` JSON-null sentinel, cached in Lua app-data so every
/// conversion in one VM shares identity (`x == mote.null`). It is a
/// table carrying a `__mote_null` metatable marker (and a `__call`
/// that returns itself, so `lua.null()` also works). Unlike Nil it
/// survives nesting in arrays/objects without dropping fields or
/// punching holes, and round-trips back to JSON null.
struct NullSentinel(Value);

fn null_sentinel(lua: &Lua) -> mlua::Result<Value> {
    if let Some(cached) = lua.app_data_ref::<NullSentinel>() {
        return Ok(cached.0.clone());
    }
    let table = lua.create_table()?;
    let meta = lua.create_table()?;
    meta.raw_set("__mote_null", true)?;
    meta.raw_set(
        "__call",
        lua.create_function(|_lua, args: MultiValue| {
            Ok(args.into_iter().next().unwrap_or(Value::Nil))
        })?,
    )?;
    table.set_metatable(Some(meta))?;
    let value = Value::Table(table);
    let _ = lua.set_app_data(NullSentinel(value.clone()));
    Ok(value)
}

fn is_null_sentinel(table: &Table) -> bool {
    table
        .metatable()
        .and_then(|meta| meta.raw_get::<bool>("__mote_null").ok())
        .unwrap_or(false)
}

fn lua_to_json(value: &Value) -> Result<JsonValue, String> {
    lua_to_json_depth(value, 0)
}

fn lua_to_json_depth(value: &Value, depth: usize) -> Result<JsonValue, String> {
    if depth > 64 {
        return Err("value nested too deeply".to_string());
    }
    match value {
        Value::Nil => Ok(JsonValue::Null),
        Value::Boolean(flag) => Ok(json!(*flag)),
        Value::Integer(number) => Ok(json!(*number)),
        Value::Number(number) => Ok(serde_json::Number::from_f64(*number)
            .map(JsonValue::Number)
            .unwrap_or(JsonValue::Null)),
        Value::String(text) => text
            .to_str()
            .map(|text| JsonValue::String(text.to_string()))
            .map_err(|err| err.to_string()),
        Value::Table(table) => {
            if is_null_sentinel(table) {
                Ok(JsonValue::Null)
            } else {
                table_to_json(table, depth)
            }
        }
        other => Err(format!("cannot convert {} to JSON", other.type_name())),
    }
}

fn table_to_json(table: &Table, depth: usize) -> Result<JsonValue, String> {
    let mut pairs: Vec<(Value, Value)> = Vec::new();
    for pair in table.pairs::<Value, Value>() {
        pairs.push(pair.map_err(|err| err.to_string())?);
    }
    let marked = is_marked_array(table);
    let array_like = marked
        || (!pairs.is_empty()
            && pairs.iter().all(|(key, _)| {
                matches!(key, Value::Integer(n) if *n >= 1 && (*n as usize) <= pairs.len())
            })
            && {
                let mut seen = std::collections::BTreeSet::new();
                pairs.iter().all(|(key, _)| {
                    let Value::Integer(n) = key else { unreachable!() };
                    seen.insert(*n)
                })
            });
    if array_like {
        let mut indexed: Vec<(i64, Value)> = pairs
            .into_iter()
            .filter_map(|(key, value)| match key {
                Value::Integer(n) => Some((n, value)),
                _ => None,
            })
            .collect();
        indexed.sort_by_key(|(n, _)| *n);
        let mut out = Vec::new();
        for (_, value) in indexed {
            out.push(lua_to_json_depth(&value, depth + 1)?);
        }
        return Ok(JsonValue::Array(out));
    }
    let mut object = serde_json::Map::new();
    for (key, value) in pairs {
        let key = match &key {
            Value::String(text) => text.to_str().map_err(|err| err.to_string())?.to_string(),
            Value::Integer(n) => n.to_string(),
            Value::Number(n) => {
                if n.fract() == 0.0 && *n <= i64::MAX as f64 && *n >= i64::MIN as f64 {
                    format!("{}", *n as i64)
                } else {
                    n.to_string()
                }
            }
            Value::Boolean(flag) => flag.to_string(),
            other => {
                return Err(format!(
                    "cannot use {} as a JSON object key",
                    other.type_name()
                ));
            }
        };
        object.insert(key, lua_to_json_depth(&value, depth + 1)?);
    }
    Ok(JsonValue::Object(object))
}

fn json_to_lua(lua: &Lua, value: &JsonValue) -> mlua::Result<Value> {
    Ok(match value {
        JsonValue::Null => null_sentinel(lua)?,
        JsonValue::Bool(flag) => Value::Boolean(*flag),
        JsonValue::Number(number) => {
            if let Some(int) = number.as_i64() {
                Value::Integer(int)
            } else if let Some(uint) = number.as_u64() {
                Value::Integer(uint as i64)
            } else {
                Value::Number(number.as_f64().unwrap_or(0.0))
            }
        }
        JsonValue::String(text) => Value::String(lua.create_string(text)?),
        JsonValue::Array(items) => {
            let table = lua.create_table()?;
            for (index, item) in items.iter().enumerate() {
                table.raw_set(index + 1, json_to_lua(lua, item)?)?;
            }
            mark_array(lua, &table)?;
            Value::Table(table)
        }
        JsonValue::Object(fields) => {
            let table = lua.create_table()?;
            for (key, item) in fields {
                table.raw_set(key.clone(), json_to_lua(lua, item)?)?;
            }
            Value::Table(table)
        }
    })
}

/// Tool roles with a native Rust baseline implementation. Every other
/// tool name is Lua-only: competing registrations activate none of
/// them rather than being reported as retaining a native tool.
const NATIVE_TOOL_NAMES: [&str; 5] = ["read", "edit", "write", "shell", "codemode"];

fn native_tool_role(role: &str) -> bool {
    role.strip_prefix("tool.")
        .map(|name| NATIVE_TOOL_NAMES.contains(&name))
        .unwrap_or(false)
}

/// An empty Lua table where an array is expected decodes as an empty
/// array, not as a missing list.
fn json_as_array(value: JsonValue) -> JsonValue {
    match value {
        JsonValue::Object(fields) if fields.is_empty() => JsonValue::Array(Vec::new()),
        other => other,
    }
}

// ---------------------------------------------------------------------------
// Event queue: `mote.emit` only enqueues (with the publisher's services
// snapshot). Delivery runs as ordinary host invokes from a drainer task,
// so the single owner task delivers strictly after the publisher yields
// or returns, and listeners that themselves emit keep the queue moving.
// ---------------------------------------------------------------------------

fn maybe_spawn_drain(shared: &Arc<Shared>) {
    let Some(handle) = shared
        .handle
        .lock()
        .unwrap()
        .as_ref()
        .and_then(Weak::upgrade)
    else {
        return;
    };
    {
        let mut events = shared.events.lock().unwrap();
        if events.draining || events.queue.is_empty() {
            return;
        }
        events.draining = true;
    }
    if tokio::runtime::Handle::try_current().is_err() {
        shared.events.lock().unwrap().draining = false;
        return;
    }
    let shared = shared.clone();
    tokio::spawn(async move {
        drain_events(handle, shared).await;
    });
}

async fn drain_events(handle: Arc<HostHandle>, shared: Arc<Shared>) {
    loop {
        let event = {
            let mut events = shared.events.lock().unwrap();
            match events.queue.pop_front() {
                Some(event) => event,
                None => {
                    events.draining = false;
                    return;
                }
            }
        };
        if let Some(gate) = &event.gate {
            if !gate.is_committed() {
                continue;
            }
        }
        for (owner, export) in event.targets {
            let generation = event.generation;
            let cancel = event.cancel.clone();
            let services = event
                .services
                .as_ref()
                .map(|services| (**services).clone())
                .unwrap_or_else(|| {
                    HostServices::new(generation, cancel.clone(), Arc::new(CharEstimator))
                });
            let req = InvokeRequest::new(
                generation,
                cancel,
                owner.clone(),
                export,
                CallbackKind::Event,
                vec![event.payload.clone()],
            )
            .with_services(services);
            if let Err(fault) = handle.invoke(req).await {
                if !matches!(fault, Fault::Cancelled) {
                    shared.diagnostic(Some(&owner), format!("event listener failed: {fault:?}"));
                }
            }
        }
    }
}

/// A parsed `mote.register_command` call, before owner attribution.
struct CommandCall {
    name: String,
    handler: Value,
    complete: Option<Value>,
    description: String,
    target: CommandTarget,
    required_args: usize,
    completions: Vec<String>,
}

/// Options shared by the `(name, fn, opts)` and table forms of
/// `register_command`: description, target, minimum arguments and
/// completions (a static string table, or a completer function).
fn apply_command_options(table: &Table, call: &mut CommandCall) -> mlua::Result<()> {
    if let Some(description) = table.get::<Option<String>>("description")? {
        call.description = description;
    }
    if let Some(target) = table.get::<Option<String>>("target")? {
        call.target = CommandTarget::from_name(&target).map_err(fault_in("register_command"))?;
    }
    let required_args = table.get::<Option<usize>>("required_args")?;
    let min_args = table.get::<Option<usize>>("min_args")?;
    if let Some(required_args) = required_args.or(min_args) {
        call.required_args = required_args;
    }
    match table.get::<Option<Value>>("completions")? {
        Some(Value::Function(func)) => call.complete = Some(Value::Function(func)),
        Some(Value::Table(items)) => {
            let mut completions = Vec::new();
            for item in items.sequence_values::<String>() {
                completions.push(item.map_err(|err| err)?);
            }
            call.completions = completions;
        }
        Some(other) => {
            return Err(runtime_err(format!(
                "register_command completions must be a string table or function, got {}",
                other.type_name()
            )));
        }
        None => {}
    }
    if call.complete.is_none() {
        for field in ["complete", "completion"] {
            if let Some(func) = table.get::<Option<Function>>(field)? {
                call.complete = Some(Value::Function(func));
                break;
            }
        }
    }
    Ok(())
}

fn command_call_from_values(values: &[Value]) -> mlua::Result<CommandCall> {
    let base = |name: String, handler: Value| CommandCall {
        name,
        handler,
        complete: None,
        description: String::new(),
        target: CommandTarget::Session,
        required_args: 0,
        completions: Vec::new(),
    };
    let mut call = match values {
        [Value::String(name), Value::Function(func)] => {
            base(name.to_str()?.to_string(), Value::Function(func.clone()))
        }
        [
            Value::String(name),
            Value::Function(func),
            Value::Table(opts),
        ] => {
            let mut call = base(name.to_str()?.to_string(), Value::Function(func.clone()));
            apply_command_options(opts, &mut call)?;
            call
        }
        [Value::Table(table)] => {
            let name = table
                .get::<Option<String>>("name")?
                .ok_or_else(|| runtime_err("command table needs a name"))?;
            let mut handler = None;
            for field in ["handler", "execute", "run", "call"] {
                if let Ok(Some(func)) = table.get::<Option<Function>>(field) {
                    handler = Some(Value::Function(func));
                    break;
                }
            }
            let handler = handler
                .ok_or_else(|| runtime_err("command table needs a handler/execute/run function"))?;
            let mut call = base(name, handler);
            apply_command_options(table, &mut call)?;
            call
        }
        _ => {
            return Err(runtime_err(
                "mote.register_command expects (name, fn[, opts]) or ({name=..., handler=fn, ...})",
            ));
        }
    };
    call.name = normalize_command_name(&call.name);
    if !is_valid_command_name(&call.name) {
        return Err(runtime_err(format!(
            "register_command: invalid command name '{}'",
            call.name
        )));
    }
    Ok(call)
}

fn availability_from_name(value: &str) -> mlua::Result<Availability> {
    match value {
        "everywhere" => Ok(Availability::Everywhere),
        "code_mode_only" => Ok(Availability::CodeModeOnly),
        "outside_code_mode_only" => Ok(Availability::OutsideCodeModeOnly),
        other => Err(runtime_err(format!(
            "register_tool availability must be \"everywhere\", \"code_mode_only\" or \"outside_code_mode_only\", got \"{other}\""
        ))),
    }
}

fn schema_from_value(value: &Value) -> mlua::Result<String> {
    match value {
        Value::String(text) => Ok(text.to_str()?.to_string()),
        Value::Table(_) => {
            let mut json = lua_to_json(value).map_err(runtime_err)?;
            json.sort_all_objects();
            serde_json::to_string(&json).map_err(|err| runtime_err(err.to_string()))
        }
        Value::Nil => Ok("{}".to_string()),
        other => Err(runtime_err(format!(
            "tool schema must be a string or table, got {}",
            other.type_name()
        ))),
    }
}

// ---------------------------------------------------------------------------
// The public `mote` API, installed per plugin owner.
// ---------------------------------------------------------------------------

/// `mote.settings.get` and `mote.settings.set`, stored per owner.
fn install_settings(lua: &Lua, mote: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    fn check_key(key: &str) -> mlua::Result<()> {
        if key.is_empty() || key.len() > settings::MAX_KEY_BYTES {
            return Err(runtime_err(format!(
                "mote.settings: a key must be 1 to {} bytes",
                settings::MAX_KEY_BYTES
            )));
        }
        Ok(())
    }
    let table = lua.create_table()?;
    {
        let c = ctx.clone();
        table.raw_set(
            "get",
            lua.create_function(move |lua, (key, default): (String, Value)| {
                check_key(&key)?;
                let Some(root) = &c.shared.settings_root else {
                    return Ok(default);
                };
                match settings::read(root, &c.owner) {
                    Ok(values) => match values.get(&key) {
                        Some(value) => json_to_lua(lua, value),
                        None => Ok(default),
                    },
                    Err(error) => {
                        c.report_settings(&error);
                        Ok(default)
                    }
                }
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "set",
            lua.create_function(move |lua, (key, value): (String, Value)| {
                check_key(&key)?;
                let value = match value {
                    Value::Nil => None,
                    value => Some(lua_to_json(&value).map_err(runtime_err)?),
                };
                let failure = match &c.shared.settings_root {
                    None => "no settings directory is configured, so nothing was saved".to_string(),
                    Some(root) => match settings::update(root, &c.owner, &key, value) {
                        Ok(()) => return Ok((Value::Boolean(true), Value::Nil)),
                        Err(error) => c.report_settings(&error),
                    },
                };
                let failure = lua.create_string(format!("mote.settings.set: {failure}"))?;
                Ok((Value::Nil, Value::String(failure)))
            })?,
        )?;
    }
    mote.raw_set("settings", table)
}

fn make_mote_table(
    lua: &Lua,
    ctx: &Arc<PluginCtx>,
    install_home: Option<Option<PathBuf>>,
) -> mlua::Result<Table> {
    let mote = lua.create_table()?;
    let ui = lua.create_table()?;
    let history = lua.create_table()?;
    let tokens = lua.create_table()?;
    let extensions = lua.create_table()?;
    let json_table = lua.create_table()?;
    let text = lua.create_table()?;
    text.raw_set(
        "graphemes",
        lua.create_function(|lua, text: String| {
            use unicode_segmentation::UnicodeSegmentation as _;
            lua.create_sequence_from(text.graphemes(true))
        })?,
    )?;
    mote.raw_set("text", text)?;
    mote.raw_set("ui", ui.clone())?;
    mote.raw_set("history", history.clone())?;
    mote.raw_set("tokens", tokens.clone())?;
    mote.raw_set("extensions", extensions.clone())?;
    mote.raw_set("json", json_table.clone())?;
    {
        let shared = ctx.shared.clone();
        crate::sqlite::install(lua, &mote, move |lua| {
            let services = shared.services_for(lua);
            services.and_then(|services| {
                services
                    .store_io
                    .as_ref()
                    .and_then(|store| store.root().map(Path::to_path_buf))
            })
        })?;
    }

    // --- registration (synchronous, transactional until commit) ---
    {
        let c = ctx.clone();
        mote.raw_set(
            "on",
            lua.create_function(move |_lua, (event, func): (String, Function)| {
                c.register(|regs| regs.listeners.push((event, Value::Function(func))));
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        mote.raw_set(
            "emit",
            lua.create_function(move |lua, (event, payload): (String, Value)| {
                let json = lua_to_json(&payload).map_err(runtime_err)?;
                let services = c.shared.services_for(lua);
                let targets: Vec<(String, String)> = c
                    .shared
                    .listeners
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|listener| listener.event == event)
                    .map(|listener| (listener.owner.clone(), listener.export.clone()))
                    .collect();
                if !targets.is_empty() {
                    let (generation, cancel) = c.shared.event_stamp(&services);
                    c.shared
                        .events
                        .lock()
                        .unwrap()
                        .queue
                        .push_back(QueuedEvent {
                            targets,
                            payload: json,
                            services,
                            generation,
                            cancel,
                            gate: Some(c.clone()),
                        });
                    let shared = c.shared.clone();
                    maybe_spawn_drain(&shared);
                }
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        mote.raw_set(
            "register_export",
            lua.create_function(move |_lua, (name, value): (String, Value)| {
                // Its fields are exports of their own, as `name.field`.
                let mut exports = Vec::new();
                match &value {
                    Value::Table(table) => {
                        for pair in table.pairs::<String, Value>() {
                            let (field, field_value) = pair?;
                            exports.push((format!("{name}.{field}"), field_value));
                        }
                    }
                    Value::Function(_) => {}
                    _ => {
                        return Err(runtime_err(
                            "mote.register_export expects a table or function",
                        ));
                    }
                }
                exports.push((name, value));
                c.register(|regs| regs.exports.extend(exports));
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        let make_check = |c: Arc<PluginCtx>| {
            move |_lua: &Lua, (source, func): (String, Function)| {
                c.register(|regs| regs.checks.push((source, Value::Function(func))));
                Ok(())
            }
        };
        mote.raw_set(
            "register_check",
            lua.create_function(make_check(c.clone()))?,
        )?;
    }
    {
        let c = ctx.clone();
        let make_tool_check = |c: Arc<PluginCtx>| {
            move |_lua: &Lua, (tool, func): (String, Function)| {
                c.register(|regs| regs.tool_checks.push((tool, Value::Function(func))));
                Ok(())
            }
        };
        mote.raw_set(
            "register_tool_check",
            lua.create_function(make_tool_check(c))?,
        )?;
    }
    {
        let c = ctx.clone();
        mote.raw_set(
            "register_tool_filter",
            lua.create_function(move |_lua, func: Function| {
                c.register(|regs| regs.tool_filters.push(Value::Function(func)));
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        mote.raw_set(
            "register_reply_filter",
            lua.create_function(move |lua, factory: Function| {
                // Only the newest reply is live. A new id means the last one
                // ended or was abandoned, so its filter state is dropped.
                let dispatch: Function = lua
                    .load(
                        r#"local factory = ...
local current, stream
return function(op, id, text)
    if id ~= current then
        current, stream = nil, factory()
        if type(stream) ~= "table" or type(stream.push) ~= "function" or type(stream.flush) ~= "function" then
            error("a reply filter factory must return push and flush functions")
        end
        current = id
    end
    if op == "push" then return stream.push(text) end
    local rest = stream.flush()
    current, stream = nil, nil
    return rest
end"#,
                    )
                    .set_name("reply-filter")
                    .call(factory)?;
                c.register(|regs| regs.reply_filters.push(Value::Function(dispatch)));
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        mote.raw_set(
            "register_tool_detail",
            lua.create_function(move |_lua, (name, callback): (String, Value)| {
                if name.trim().is_empty() {
                    return Err(runtime_err("register_tool_detail: name must not be empty"));
                }
                if !matches!(&callback, Value::Function(_)) {
                    return Err(runtime_err(
                        "register_tool_detail: callback must be a function",
                    ));
                }
                c.add_tool_detail_default(name, callback);
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        mote.raw_set(
            "register_tool_display",
            lua.create_function(move |_lua, (name, value): (String, Value)| {
                if name.trim().is_empty() {
                    return Err(runtime_err("register_tool_display: name must not be empty"));
                }
                let display = tool_display_from_value(&value, "register_tool_display")?;
                c.add_tool_display(name, display, true);
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        mote.raw_set(
            "register_tool",
            lua.create_function(move |_lua, args: MultiValue| {
                let values: Vec<Value> = args.into_iter().collect();
                let mut display = None;
                let (name, func, schema, availability) = match values.as_slice() {
                    [Value::String(name), Value::Function(func)] => (
                        name.to_str()?.to_string(),
                        func.clone(),
                        "{}".to_string(),
                        Availability::Everywhere,
                    ),
                    [Value::String(name), Value::Function(func), schema_value] => (
                        name.to_str()?.to_string(),
                        func.clone(),
                        schema_from_value(schema_value)?,
                        Availability::Everywhere,
                    ),
                    [Value::Table(table)] => {
                        let name = table
                            .get::<Option<String>>("name")?
                            .ok_or_else(|| runtime_err("tool table needs a name"))?;
                        let mut found = None;
                        for field in ["execute", "run", "handler", "call"] {
                            if let Ok(Some(func)) = table.get::<Option<Function>>(field) {
                                found = Some(func);
                                break;
                            }
                        }
                        let func = found.ok_or_else(|| {
                            runtime_err("tool table needs an execute/run/handler function")
                        })?;
                        let schema = match table.get::<Option<Value>>("schema") {
                            Ok(Some(value)) => schema_from_value(&value)?,
                            _ => "{}".to_string(),
                        };
                        let availability = match table.get::<Option<Value>>("availability")? {
                            Some(Value::String(text)) => availability_from_name(&text.to_str()?)?,
                            Some(other) => {
                                return Err(runtime_err(format!(
                                    "register_tool availability must be a string, got {}",
                                    other.type_name()
                                )));
                            }
                            None => Availability::Everywhere,
                        };
                        if let Some(value) = table.get::<Option<Value>>("display")? {
                            display = Some(tool_display_from_value(&value, "register_tool")?);
                        }
                        (name, func, schema, availability)
                    }
                    _ => {
                        return Err(runtime_err(
                            "mote.register_tool expects (name, fn) or ({name=..., execute=fn})",
                        ));
                    }
                };
                if let Some(display) = display {
                    c.add_tool_display(name.clone(), display, false);
                }
                c.add_callback(format!("tool.{name}"), Value::Function(func));
                c.register(|regs| regs.tool_defs.push((name.clone(), schema, availability)));
                c.add_candidate(format!("tool.{name}"));
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        let make_command = |c: Arc<PluginCtx>| {
            move |_lua: &Lua, args: MultiValue| {
                let values: Vec<Value> = args.into_iter().collect();
                let call = command_call_from_values(&values)?;
                let command = PendingCommand {
                    name: call.name,
                    description: call.description,
                    target: call.target,
                    required_args: call.required_args,
                    completions: call.completions,
                    handler: call.handler,
                    complete: call.complete,
                };
                c.register(|regs| regs.commands.push(command));
                Ok(())
            }
        };
        mote.raw_set(
            "register_command",
            lua.create_function(make_command(c.clone()))?,
        )?;
    }
    {
        let c = ctx.clone();
        mote.raw_set(
            "register_context",
            lua.create_function(move |_lua, value: Value| {
                let table = value.as_table().ok_or_else(|| {
                    runtime_err("mote.register_context expects {select=fn, compact=fn}")
                })?;
                let mut registered = false;
                if let Ok(Some(func)) = table.get::<Option<Function>>("select") {
                    c.add_callback("context.select".to_string(), Value::Function(func));
                    registered = true;
                }
                if let Ok(Some(func)) = table.get::<Option<Function>>("compact") {
                    c.add_callback("context.compact".to_string(), Value::Function(func));
                    registered = true;
                }
                if !registered {
                    return Err(runtime_err(
                        "mote.register_context needs a select and/or compact function",
                    ));
                }
                c.add_candidate(ROLE_CONTEXT_MANAGER.to_string());
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        mote.raw_set(
            "register_store",
            lua.create_function(move |lua, value: Value| {
                let table = value.as_table().ok_or_else(|| {
                    runtime_err("mote.register_store expects {list=fn, create=fn, ...}")
                })?;
                let mut registered = false;
                for field in ["list", "create", "open", "read", "fork", "append", "latest"] {
                    if let Ok(Some(func)) = table.get::<Option<Function>>(field) {
                        c.add_callback(format!("store.{field}"), Value::Function(func));
                        registered = true;
                    }
                }
                if !registered {
                    return Err(runtime_err("mote.register_store needs store functions"));
                }
                let fork_metadata =
                    if let Some(func) = table.get::<Option<Function>>("fork_metadata")? {
                        func
                    } else {
                        let read = table.get::<Option<Function>>("read")?;
                        let helpers: Table = lua.named_registry_value("mote.store.helpers")?;
                        let record_metadata: Function = helpers.raw_get("record_metadata")?;
                        let array: Function = helpers.raw_get("array")?;
                        lua.load(
                            r#"local read, record_metadata, array = ...
return function(parent, through)
    if read == nil then error("store read is required for fork validation") end
    local page = read(parent, 1, through)
    local records = (page and page.records) or {}
    local out = array()
    for i = 1, #records do
        local record = records[i]
        if type(record) ~= "table" or record.pos ~= i then
            error("store.read returned invalid fork record sequence at position " .. tostring(i))
        end
        out[i] = record_metadata(record)
    end
    if #records > through then
        error("store.read returned records beyond fork boundary")
    end
    return out
end"#,
                        )
                        .set_name("store-fork-metadata")
                        .call((read, record_metadata, array))?
                    };
                c.add_callback(
                    "store.fork_metadata".to_string(),
                    Value::Function(fork_metadata),
                );
                c.add_candidate(ROLE_SESSION_STORE.to_string());
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        mote.raw_set(
            "register_prompt_builder",
            lua.create_function(move |_lua, func: Function| {
                c.add_callback("prompt.build".to_string(), Value::Function(func));
                c.add_candidate(ROLE_PROMPT_BUILDER.to_string());
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        mote.raw_set(
            "register_prompt_contributor",
            lua.create_function(move |_lua, func: Function| {
                c.add_contribution(Value::Function(func));
                Ok(())
            })?,
        )?;
    }
    // --- views, actions, editor, autocomplete (Phase 6A hooks) ---
    {
        let c = ctx.clone();
        mote.raw_set(
            "register_view",
            lua.create_function(move |_lua, args: MultiValue| {
                let values: Vec<Value> = args.into_iter().collect();
                let id_of = |table: &Table| {
                    for field in ["id", "view_id", "name"] {
                        if let Ok(Some(id)) = table.get::<Option<String>>(field) {
                            return Ok(id);
                        }
                    }
                    Err(runtime_err("register_view table needs an id"))
                };
                let (view_id, opts, func) = match values.as_slice() {
                    [Value::Table(table), Value::Function(func)] => {
                        (id_of(table)?, Some(table), func.clone())
                    }
                    [Value::String(id), Value::Function(func)] => {
                        (id.to_str()?.to_string(), None, func.clone())
                    }
                    [Value::String(id), Value::Table(opts), Value::Function(func)] => {
                        (id.to_str()?.to_string(), Some(opts), func.clone())
                    }
                    [Value::Table(table)] => {
                        let mut fields = ["render", "draw", "view", "handler"].iter();
                        let func = fields
                            .find_map(|field| table.get::<Option<Function>>(*field).ok().flatten())
                            .ok_or_else(|| {
                                runtime_err("register_view table needs a render function")
                            })?;
                        (id_of(table)?, Some(table), func)
                    }
                    _ => {
                        return Err(runtime_err("mote.register_view expects (id, fn), (id, opts, fn) or ({id=..., render=fn, ...})"));
                    }
                };
                let (mut area, mut focusable, mut data) = (None, None, Vec::new());
                if let Some(opts) = opts {
                    area = opts.get::<Option<String>>("area")?;
                    focusable = opts.get::<Option<bool>>("focusable")?;
                    for name in opts.get::<Option<Vec<String>>>("data")?.unwrap_or_default() {
                        let known = ViewData::NAMES.iter().find(|(known, _)| *known == name);
                        let Some((_, kind)) = known else {
                            let names = ViewData::NAMES.map(|(name, _)| name).join(", ");
                            return Err(runtime_err(format!(
                                "register_view: no data '{name}'; there is {names}"
                            )));
                        };
                        if !data.contains(kind) {
                            data.push(*kind);
                        }
                    }
                }
                if view_id.is_empty() {
                    return Err(runtime_err("register_view: view id must not be empty"));
                }
                c.add_view(PendingView {
                    view_id,
                    area: area.unwrap_or_else(|| "main".to_string()),
                    focusable: focusable.unwrap_or(false),
                    data,
                    render: Value::Function(func),
                });
                Ok(())
            })?,
        )?;
        let c = ctx.clone();
        mote.raw_set(
            "register_hidden_view",
            lua.create_function(move |_lua, name: String| {
                if !name.rsplit_once('/').is_some_and(|(owner, id)| !owner.is_empty() && !id.is_empty()) {
                    return Err(runtime_err(format!(
                        "register_hidden_view: '{name}' is not the name of a view, such as 'mote/queue'"
                    )));
                }
                c.add_hidden_view(name);
                Ok(())
            })?,
        )?;
    }
    // --- themes and UI surfaces (terminal appearance, Phase 8C) ---
    {
        let c = ctx.clone();
        mote.raw_set(
            "register_theme",
            lua.create_function(move |_lua, args: MultiValue| {
                let values: Vec<Value> = args.into_iter().collect();
                let (name, definition) = match values.as_slice() {
                    [Value::String(name), Value::Table(definition)] => {
                        (name.to_str()?.to_string(), definition)
                    }
                    _ => {
                        return Err(runtime_err(
                            "mote.register_theme expects (name, definition table)",
                        ));
                    }
                };
                if name.is_empty() {
                    return Err(runtime_err("register_theme: theme name must not be empty"));
                }
                let json = lua_to_json(&Value::Table(definition.clone())).map_err(runtime_err)?;
                let object = json
                    .as_object()
                    .ok_or_else(|| runtime_err("register_theme: definition must be a table"))?;
                if let Some(extends) = object.get("extends") {
                    if !extends.is_string() {
                        return Err(runtime_err("register_theme: extends must be a string"));
                    }
                }
                if let Some(colors) = object.get("colors") {
                    if !colors.is_object() {
                        return Err(runtime_err("register_theme: colors must be a table"));
                    }
                }
                c.register(|regs| regs.themes.push((name, json)));
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        ui.raw_set(
            "set_theme",
            lua.create_function(move |_lua, name: String| {
                if name.is_empty() {
                    return Err(runtime_err("theme: theme name must not be empty"));
                }
                c.register(|regs| regs.selected_theme = Some(name));
                Ok(())
            })?,
        )?;
    }
    {
        for surface in UI_SURFACES {
            let c = ctx.clone();
            let name = surface.to_string();
            mote.raw_set(
                format!("register_ui_{surface}"),
                lua.create_function(move |_lua, value: Value| {
                    c.add_ui(name.clone(), value)?;
                    Ok(())
                })?,
            )?;
        }
        {
            let c = ctx.clone();
            mote.raw_set(
                "register_ui_tool_detail",
                lua.create_function(move |_lua, (name, callback): (String, Value)| {
                    if name.trim().is_empty() {
                        return Err(runtime_err(
                            "mote.register_ui_tool_detail: name must not be empty",
                        ));
                    }
                    let Value::Function(_) = callback else {
                        return Err(runtime_err(
                            "mote.register_ui_tool_detail: callback must be a function",
                        ));
                    };
                    c.add_ui(tool_detail_ui_key(&name), callback)?;
                    Ok(())
                })?,
            )?;
        }
        ui.raw_set(
            "display_width",
            lua.create_function(|_lua, text: String| {
                Ok(crate::terminal::frontend::styled::display_width(&text) as i64)
            })?,
        )?;
        ui.raw_set(
            "sanitize_text",
            lua.create_function(|_lua, text: String| {
                Ok(crate::terminal::frontend::styled::sanitize_text(&text))
            })?,
        )?;
        ui.raw_set(
            "strip_ansi",
            lua.create_function(|_lua, text: String| {
                Ok(crate::terminal::frontend::ui_helpers::strip_ansi(&text))
            })?,
        )?;
        ui.raw_set(
            "split_span_lines",
            lua.create_function(|lua, value: Value| {
                let spans = ui_parse_spans(&value)?;
                let rows = crate::terminal::frontend::ui_helpers::split_span_lines(&spans, 2);
                ui_span_rows_to_lua(lua, &rows)
            })?,
        )?;
        ui.raw_set(
            "spans_width",
            lua.create_function(|_lua, value: Value| {
                let spans = ui_parse_spans(&value)?;
                Ok(crate::terminal::frontend::styled::spans_width(&spans) as i64)
            })?,
        )?;
        ui.raw_set(
            "truncate_text",
            lua.create_function(
                |_lua, (text, width, option): (String, Option<f64>, Option<Value>)| {
                    let width = ui_width(width, 0);
                    let ellipsis = match option {
                        Some(Value::Boolean(ellipsis)) => ellipsis,
                        Some(Value::Table(options)) => {
                            options.get::<Option<bool>>("ellipsis")?.unwrap_or(true)
                        }
                        Some(Value::Nil) | None => true,
                        Some(_) => {
                            return Err(runtime_err(
                                "mote.ui.truncate_text ellipsis option must be a boolean or table",
                            ));
                        }
                    };
                    Ok(crate::terminal::frontend::styled::truncate_text(
                        &text, width, ellipsis,
                    ))
                },
            )?,
        )?;
        ui.raw_set(
            "truncate_spans",
            lua.create_function(
                |lua, (spans, width, option): (Value, Option<f64>, Option<Value>)| {
                    let spans = ui_parse_spans(&spans)?;
                    let width = ui_width(width, 0);
                    let ellipsis = match option {
                        Some(Value::Boolean(ellipsis)) => ellipsis,
                        Some(Value::Table(options)) => {
                            options.get::<Option<bool>>("ellipsis")?.unwrap_or(true)
                        }
                        Some(Value::Nil) | None => true,
                        Some(_) => {
                            return Err(runtime_err(
                                "mote.ui.truncate_spans ellipsis option must be a boolean or table",
                            ));
                        }
                    };
                    let clipped =
                        crate::terminal::frontend::styled::truncate_spans(&spans, width, ellipsis);
                    ui_spans_to_lua(lua, &clipped)
                },
            )?,
        )?;
        ui.raw_set(
            "pad_spans",
            lua.create_function(
                |lua, (spans, width, options): (Value, Option<f64>, Option<Table>)| {
                    let spans = ui_parse_spans(&spans)?;
                    let width = ui_width(width, 0);
                    let token = options
                        .as_ref()
                        .map(|table| table.get::<Option<Value>>("token"))
                        .transpose()?
                        .flatten();
                    let token = match token {
                        None | Some(Value::Nil) => {
                            crate::terminal::frontend::styled::Token::new("text.primary")
                        }
                        Some(Value::String(token)) => {
                            crate::terminal::frontend::styled::Token::new(
                                token.to_str()?.to_string(),
                            )
                        }
                        Some(_) => {
                            return Err(runtime_err(
                                "mote.ui.pad_spans token must be a token string",
                            ));
                        }
                    };
                    let background = options
                        .as_ref()
                        .map(|table| table.get::<Option<Value>>("background"))
                        .transpose()?
                        .flatten();
                    let background = match background {
                        None | Some(Value::Nil) | Some(Value::Boolean(false)) => None,
                        Some(Value::String(token)) => {
                            Some(crate::terminal::frontend::styled::Token::new(
                                token.to_str()?.to_string(),
                            ))
                        }
                        Some(_) => {
                            return Err(runtime_err(
                                "mote.ui.pad_spans background must be a token string or false",
                            ));
                        }
                    };
                    let padded = crate::terminal::frontend::styled::pad_spans(
                        &spans,
                        width,
                        &token,
                        background.as_ref(),
                    );
                    ui_spans_to_lua(lua, &padded)
                },
            )?,
        )?;
        ui.raw_set(
            "fit_spans_right",
            lua.create_function(
                |lua,
                 (left, right, width, options): (
                    Value,
                    Option<Value>,
                    Option<f64>,
                    Option<Table>,
                )| {
                    let left = ui_parse_spans(&left)?;
                    let right = right.as_ref().map(ui_parse_spans).transpose()?;
                    let width = ui_width(width, 0);
                    let min_left = ui_width(
                        options
                            .as_ref()
                            .map(|table| table.get::<Option<f64>>("min_left"))
                            .transpose()?
                            .flatten(),
                        0,
                    );
                    let gap = ui_width(
                        options
                            .as_ref()
                            .map(|table| table.get::<Option<f64>>("gap"))
                            .transpose()?
                            .flatten(),
                        2,
                    );
                    let fill_token = options
                        .as_ref()
                        .map(|table| table.get::<Option<String>>("fill_token"))
                        .transpose()?
                        .flatten()
                        .unwrap_or_else(|| "text.muted".to_string());
                    let gap_token = options
                        .as_ref()
                        .map(|table| table.get::<Option<String>>("gap_token"))
                        .transpose()?
                        .flatten()
                        .unwrap_or_else(|| "text.muted".to_string());
                    let fill_token = crate::terminal::frontend::styled::Token::new(fill_token);
                    let gap_token = crate::terminal::frontend::styled::Token::new(gap_token);
                    let fitted = crate::terminal::frontend::styled::fit_spans_right(
                        &left,
                        right.as_deref(),
                        width,
                        min_left,
                        gap,
                        &fill_token,
                        &gap_token,
                    );
                    ui_spans_to_lua(lua, &fitted)
                },
            )?,
        )?;
        ui.raw_set(
            "row",
            lua.create_function(|lua, (value, width): (Value, Option<f64>)| {
                let json = lua_to_json(&value).map_err(runtime_err)?;
                let spec = crate::terminal::frontend::ui_helpers::parse_row_spec(&json);
                let row = crate::terminal::frontend::ui_helpers::row(&spec, ui_width(width, 0));
                let output = lua.create_table()?;
                output.raw_set("spans", ui_spans_to_lua(lua, &row)?)?;
                Ok(output)
            })?,
        )?;
        ui.raw_set(
            "detail_diff_rows",
            lua.create_function(|lua, (value, width): (Value, Option<f64>)| {
                let width = ui_width(width, 0);
                if width == 0 {
                    return Ok(Value::Table(lua.create_table()?));
                }
                let json = lua_to_json(&value).map_err(runtime_err)?;
                let parsed = crate::terminal::frontend::views::parse_diff_row_formats(&json)
                    .map_err(runtime_err)?;
                let rows: Vec<crate::terminal::frontend::tool_presentation::DiffRow> = parsed
                    .into_iter()
                    .map(|row| {
                        use crate::terminal::frontend::tool_presentation::{DiffLineKind, DiffRow};
                        let kind = match row.sign {
                            '+' => DiffLineKind::Addition,
                            '-' => DiffLineKind::Removal,
                            _ => DiffLineKind::Context,
                        };
                        let text = row
                            .spans
                            .into_iter()
                            .map(|span| span.text)
                            .collect::<String>()
                            .replace(
                                '\t',
                                crate::terminal::frontend::tool_presentation::TAB_REPLACEMENT,
                            );
                        DiffRow {
                            kind,
                            sign: kind.gutter_sign(),
                            old_line: (kind == DiffLineKind::Removal).then_some(row.number),
                            new_line: (kind != DiffLineKind::Removal).then_some(row.number),
                            text,
                            text_token: kind.text_token(),
                            background_token: kind.background_token(),
                        }
                    })
                    .collect();
                let mut lines =
                    crate::terminal::frontend::tool_presentation::diff_styled_lines(&rows, width)
                        .into_iter()
                        .flat_map(|line| {
                            crate::terminal::frontend::styled::wrap_styled_line(&line, width)
                        })
                        .collect::<Vec<_>>();
                for line in &mut lines {
                    while crate::terminal::frontend::styled::spans_width(&line.spans) > width {
                        let Some(span) = line.spans.last_mut() else {
                            break;
                        };
                        if span.text.is_empty() {
                            line.spans.pop();
                        } else if span
                            .text
                            .chars()
                            .next_back()
                            .is_some_and(char::is_whitespace)
                        {
                            span.text.pop();
                        } else {
                            break;
                        }
                    }
                }
                let serialized =
                    serde_json::to_value(lines).map_err(|error| runtime_err(error.to_string()))?;
                json_to_lua(lua, &serialized)
            })?,
        )?;
        ui.raw_set(
            "format_diff_rows",
            lua.create_function(
                |lua, (value, width, options): (Value, Option<f64>, Option<Table>)| {
                    let json = lua_to_json(&value).map_err(runtime_err)?;
                    let rows = crate::terminal::frontend::views::parse_diff_row_formats(&json)
                        .map_err(runtime_err)?;
                    let width = ui_width(width, 0);
                    let (final_closes, tab_width, style) = ui_diff_style_options(&options)?;
                    let formatted = crate::terminal::frontend::styled::format_diff_rows_styled(
                        &rows,
                        width,
                        final_closes,
                        tab_width,
                        &style,
                    );
                    ui_span_rows_to_lua(lua, &formatted)
                },
            )?,
        )?;
    }
    {
        let c = ctx.clone();
        mote.raw_set(
            "register_action",
            lua.create_function(move |_lua, args: MultiValue| {
                let values: Vec<Value> = args.into_iter().collect();
                let parse_opts = |table: &Table| -> mlua::Result<(Option<String>, ActionScope, Option<String>, i64, Vec<ActionCondition>)> {
                    let view_id = table
                        .get::<Option<String>>("view")?
                        .or_else(|| table.get::<Option<String>>("view_id").ok().flatten());
                    let scope = match table.get::<Option<String>>("scope")? {
                        Some(text) if text == "global" => ActionScope::Global,
                        Some(text) if text == "local" => ActionScope::Local,
                        Some(other) => {
                            return Err(runtime_err(format!(
                                "register_action scope must be \"local\" or \"global\", got \"{other}\""
                            )))
                        }
                        None => ActionScope::Local,
                    };
                    let shortcut = table
                        .get::<Option<String>>("shortcut")?
                        .or_else(|| table.get::<Option<String>>("key").ok().flatten());
                    let priority = table.get::<Option<i64>>("priority")?.unwrap_or(0);
                    let when = table
                        .get::<Option<Vec<String>>>("when")?
                        .unwrap_or_default()
                        .into_iter()
                        .map(|name| {
                            let known = ActionCondition::NAMES;
                            known.iter().find(|(known, _)| *known == name).map(|(_, c)| *c).ok_or_else(|| {
                                runtime_err(format!(
                                    "register_action: no condition \"{name}\"; use {}",
                                    known.map(|(name, _)| name).join(", ")
                                ))
                            })
                        })
                        .collect::<mlua::Result<Vec<ActionCondition>>>()?;
                    if view_id.is_none() && when.contains(&ActionCondition::ViewVisible) {
                        return Err(runtime_err("register_action: \"view_visible\" needs a `view`"));
                    }
                    Ok((view_id, scope, shortcut, priority, when))
                };
                let (name, view_id, scope, shortcut, priority, when, func) = match values.as_slice() {
                    [Value::String(name), Value::Function(func)] => (
                        name.to_str()?.to_string(),
                        None,
                        ActionScope::Local,
                        None,
                        0,
                        Vec::new(),
                        func.clone(),
                    ),
                    [Value::String(name), Value::Function(func), Value::Table(opts)] => {
                        let (view_id, scope, shortcut, priority, when) = parse_opts(opts)?;
                        (name.to_str()?.to_string(), view_id, scope, shortcut, priority, when, func.clone())
                    }
                    [Value::Table(table)] => {
                        let name = table
                            .get::<Option<String>>("name")?
                            .or_else(|| table.get::<Option<String>>("action").ok().flatten())
                            .ok_or_else(|| runtime_err("register_action table needs a name"))?;
                        let mut found = None;
                        for field in ["handler", "execute", "run", "action", "fn"] {
                            if let Ok(Some(func)) = table.get::<Option<Function>>(field) {
                                found = Some(func);
                                break;
                            }
                        }
                        let func = found.ok_or_else(|| {
                            runtime_err("register_action table needs a handler function")
                        })?;
                        let (view_id, scope, shortcut, priority, when) = parse_opts(table)?;
                        (name, view_id, scope, shortcut, priority, when, func)
                    }
                    _ => {
                        return Err(runtime_err("mote.register_action expects (name, fn[, opts]) or ({name=..., handler=fn, ...})"));
                    }
                };
                if name.is_empty() {
                    return Err(runtime_err("register_action: action name must not be empty"));
                }
                let action = (name, view_id, scope, shortcut, priority, when, Value::Function(func));
                c.register(|regs| regs.actions.push(action));
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        let make_editor = |c: Arc<PluginCtx>| {
            move |_lua: &Lua, value: Value| {
                let func = match &value {
                    Value::Function(func) => func.clone(),
                    Value::Table(table) => {
                        let mut found = None;
                        for field in ["input", "handle", "handle_input", "on_input"] {
                            if let Ok(Some(func)) = table.get::<Option<Function>>(field) {
                                found = Some(func);
                                break;
                            }
                        }
                        found.ok_or_else(|| {
                            runtime_err("register_editor table needs an input function")
                        })?
                    }
                    _ => {
                        return Err(runtime_err(
                            "mote.register_editor expects a function or {input=fn}",
                        ));
                    }
                };
                c.add_candidate(ROLE_COMPOSER_EDITOR.to_string());
                c.register(|regs| regs.editors.push(Value::Function(func)));
                Ok(())
            }
        };
        mote.raw_set(
            "register_editor",
            lua.create_function(make_editor(c.clone()))?,
        )?;
    }
    {
        let c = ctx.clone();
        let make_contributor = |c: Arc<PluginCtx>| {
            move |_lua: &Lua, (source, func, opts): (String, Function, Option<Table>)| {
                let trigger = match opts {
                    Some(opts) => opts.get::<Option<String>>("trigger")?,
                    None => None,
                };
                let contributor = (source, Value::Function(func), trigger);
                c.register(|regs| regs.autocomplete_contributors.push(contributor));
                Ok(())
            }
        };
        mote.raw_set(
            "register_autocomplete_contributor",
            lua.create_function(make_contributor(c.clone()))?,
        )?;
    }
    {
        let c = ctx.clone();
        let make_filter = |c: Arc<PluginCtx>| {
            move |_lua: &Lua, func: Function| {
                c.register(|regs| regs.autocomplete_filters.push(Value::Function(func)));
                Ok(())
            }
        };
        mote.raw_set(
            "register_autocomplete_filter",
            lua.create_function(make_filter(c.clone()))?,
        )?;
    }
    {
        let c = ctx.clone();
        let make_ranker = |c: Arc<PluginCtx>| {
            move |_lua: &Lua, func: Function| {
                c.add_candidate(ROLE_AUTOCOMPLETE_RANKER.to_string());
                c.register(|regs| regs.autocomplete_rankers.push(Value::Function(func)));
                Ok(())
            }
        };
        mote.raw_set(
            "register_autocomplete_ranker",
            lua.create_function(make_ranker(c.clone()))?,
        )?;
    }
    {
        let c = ctx.clone();
        ui.raw_set(
            "notify",
            lua.create_function(move |_lua, (text, options): (Value, Option<mlua::Table>)| {
                let Value::String(text) = text else {
                    return Err(runtime_err("mote.ui.notify: text must be a string"));
                };
                let text = text.to_str().map_err(|error| runtime_err(format!("mote.ui.notify: {error}")))?.to_string();
                if text.trim().is_empty() {
                    return Err(runtime_err("mote.ui.notify: text must not be empty"));
                }
                let mut level = "info".to_string();
                let mut persist = false;
                if let Some(options) = options {
                    match options.get::<Value>("level")? {
                        Value::Nil => {}
                        Value::String(value) => {
                            level = value.to_str()?.to_string();
                            if !matches!(level.as_str(), "info" | "warning" | "error") {
                                return Err(runtime_err(
                                    "mote.ui.notify: level must be \"info\", \"warning\" or \"error\"",
                                ));
                            }
                        }
                        _ => {
                            return Err(runtime_err(
                                "mote.ui.notify: level must be a string",
                            ));
                        }
                    }
                    match options.get::<Value>("persist")? {
                        Value::Nil => {}
                        Value::Boolean(value) => persist = value,
                        _ => {
                            return Err(runtime_err(
                                "mote.ui.notify: persist must be true or false",
                            ));
                        }
                    }
                }
                c.notify(text, level, persist);
                Ok(())
            })?,
        )?;
        let c = ctx.clone();
        ui.raw_set(
            "after",
            lua.create_function(move |lua: &Lua, args: (Value, Value, Value)| {
                c.after(lua, Clock::Frontend, "mote.ui.after", args)
            })?,
        )?;
        let timers = lua.create_table()?;
        let c = ctx.clone();
        timers.raw_set(
            "after",
            lua.create_function(move |lua: &Lua, args: (Value, Value, Value)| {
                c.after(lua, Clock::Runtime, "mote.timers.after", args)
            })?,
        )?;
        mote.raw_set("timers", timers)?;
        pick::install(lua, &ui, ctx)?;
        let c = ctx.clone();
        ui.raw_set(
            "request_refresh",
            lua.create_async_function(move |lua: Lua, (view_id, delay): (String, Option<f64>)| {
                let c = c.clone();
                async move {
                    let delay_ms = match delay {
                        None => 0,
                        Some(ms) if ms.is_finite() && ms >= 0.0 && ms <= DELAY_MAX_MS as f64 => {
                            ms.round() as u64
                        }
                        Some(_) => {
                            return Err(runtime_err(format!(
                                "mote.ui.request_refresh: delay must be a number of milliseconds from 0 to {DELAY_MAX_MS}"
                            )));
                        }
                    };
                    let generation = c.generation_for(&lua);
                    c.request_refresh(view_id, generation, delay_ms);
                    Ok(())
                }
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        extensions.raw_set(
            "use",
            lua.create_function(move |_lua, (role, owner): (String, String)| {
                c.add_use(role, owner)
            })?,
        )?;
    }

    // --- discovery (committed exports only) ---
    {
        let c = ctx.clone();
        extensions.raw_set(
            "get",
            lua.create_function(move |_lua, (owner, name): (String, String)| {
                Ok(c.shared
                    .exports
                    .lock()
                    .unwrap()
                    .get(&(owner, name))
                    .cloned()
                    .unwrap_or(Value::Nil))
            })?,
        )?;
        let c = ctx.clone();
        extensions.raw_set(
            "exports",
            lua.create_function(move |lua: &Lua, ()| {
                let snapshot: Vec<((String, String), Value)> = c
                    .shared
                    .exports
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect();
                let out = lua.create_table()?;
                let mut by_owner: BTreeMap<String, Table> = BTreeMap::new();
                for ((owner, export), value) in snapshot {
                    if !by_owner.contains_key(&owner) {
                        by_owner.insert(owner.clone(), lua.create_table()?);
                    }
                    let table = by_owner.get(&owner).expect("just inserted");
                    let _ = table.raw_set(export, value);
                }
                for (owner, table) in by_owner {
                    out.raw_set(owner, table)?;
                }
                Ok(Value::Table(out))
            })?,
        )?;
        let c = ctx.clone();
        extensions.raw_set(
            "providers",
            lua.create_function(move |lua: &Lua, name: String| {
                // The map is ordered by owner.
                let found: Vec<(String, Value)> = {
                    let exports = c.shared.exports.lock().unwrap();
                    let named = exports
                        .iter()
                        .filter(|((_, export), value)| *export == name && value.is_function());
                    named
                        .map(|((owner, _), value)| (owner.clone(), value.clone()))
                        .collect()
                };
                let out = lua.create_table()?;
                for (owner, value) in found {
                    let provider = lua.create_table()?;
                    provider.raw_set("owner", owner)?;
                    provider.raw_set("call", value)?;
                    out.raw_push(provider)?;
                }
                Ok(out)
            })?,
        )?;
        let c = ctx.clone();
        extensions.raw_set(
            "owners",
            lua.create_function(move |lua: &Lua, ()| {
                let owners: Vec<String> = c
                    .shared
                    .committed_owners
                    .lock()
                    .unwrap()
                    .iter()
                    .cloned()
                    .collect();
                json_to_lua(lua, &json!(owners))
            })?,
        )?;
    }

    // --- synchronous services ---
    {
        let c = ctx.clone();
        tokens.raw_set(
            "estimate",
            lua.create_function(move |lua, text: String| {
                let estimator: Arc<dyn TokenEstimator> = c
                    .shared
                    .services_for(lua)
                    .map(|services| services.estimator.clone())
                    .unwrap_or_else(|| Arc::new(CharEstimator));
                Ok(estimator.text(&text))
            })?,
        )?;
        let c = ctx.clone();
        tokens.raw_set(
            "estimate_message",
            lua.create_function(move |lua, message: Value| {
                let json = lua_to_json(&message).map_err(runtime_err)?;
                let data: MessageData = serde_json::from_value(json)
                    .map_err(|error| runtime_err(format!("invalid message: {error}")))?;
                let message: crate::contracts::Message = data.into();
                let estimator: Arc<dyn TokenEstimator> = c
                    .shared
                    .services_for(lua)
                    .map(|services| services.estimator.clone())
                    .unwrap_or_else(|| Arc::new(CharEstimator));
                Ok(estimator.message(&message))
            })?,
        )?;
        prompts::install(lua, &history, ctx)?;
        {
            let c = ctx.clone();
            history.raw_set(
                "bound",
                lua.create_function(move |lua, ()| {
                    Ok(c.shared
                        .services_for(lua)
                        .and_then(|services| services.history.clone())
                        .map(|view| view.bound())
                        .unwrap_or(0))
                })?,
            )?;
        }
        history.raw_set(
            "boundaries",
            lua.create_function(move |lua, records: Value| {
                let json = lua_to_json(&records).map_err(runtime_err)?;
                let data: Vec<RecordData> = serde_json::from_value(json)
                    .map_err(|error| runtime_err(format!("invalid history records: {error}")))?;
                let records: Vec<crate::contracts::Record> =
                    data.into_iter().map(Into::into).collect();
                let bounds = crate::store::history_boundaries(&records);
                json_to_lua(
                    &lua,
                    &serde_json::to_value(bounds).unwrap_or(JsonValue::Array(vec![])),
                )
            })?,
        )?;
        {
            let c = ctx.clone();
            history.raw_set(
                "read",
                lua.create_async_function(move |lua: Lua, (first, last): (u64, u64)| {
                    let c = c.clone();
                    async move {
                        let services = services_or_err(&c.shared, &lua)?;
                        services.cancel.check().map_err(fault_err)?;
                        let view = services
                            .history
                            .clone()
                            .ok_or_else(|| runtime_err("no history view in this callback"))?;
                        let records = view
                            .read(first, last)
                            .await
                            .map_err(fault_in("history.read"))?;
                        let data: Vec<RecordData> = records.iter().map(RecordData::from).collect();
                        json_to_lua(
                            &lua,
                            &serde_json::to_value(&data).unwrap_or(JsonValue::Array(vec![])),
                        )
                    }
                })?,
            )?;
        }
        {
            let c = ctx.clone();
            history.raw_set(
                "latest",
                lua.create_async_function(move |lua: Lua, (owner, key): (String, String)| {
                    let c = c.clone();
                    async move {
                        let services = services_or_err(&c.shared, &lua)?;
                        services.cancel.check().map_err(fault_err)?;
                        let view = services
                            .history
                            .clone()
                            .ok_or_else(|| runtime_err("no history view in this callback"))?;
                        let latest = view
                            .latest(&owner, &key)
                            .await
                            .map_err(fault_in("history.latest"))?;
                        match latest {
                            Some(record) => {
                                let data = RecordData::from(&record);
                                json_to_lua(
                                    &lua,
                                    &serde_json::to_value(&data).unwrap_or(JsonValue::Null),
                                )
                            }
                            None => Ok(Value::Nil),
                        }
                    }
                })?,
            )?;
        }
    }
    {
        let c = ctx.clone();
        history.raw_set(
            "record_extension",
            lua.create_async_function(move |lua: Lua, (kind, payload): (String, Value)| {
                let c = c.clone();
                async move {
                    let services = services_or_err(&c.shared, &lua)?;
                    services.cancel.check().map_err(fault_err)?;
                    let appender = services
                        .appender
                        .clone()
                        .ok_or_else(|| runtime_err("no appender in this callback"))?;
                    let payload = lua_to_json(&payload).map_err(runtime_err)?;
                    let pos = appender
                        .append(Entry::Extension(ExtensionEntry {
                            owner: c.owner.clone(),
                            kind,
                            payload,
                        }))
                        .await
                        .map_err(fault_in("record_extension"))?;
                    Ok(Value::Integer(pos as i64))
                }
            })?,
        )?;
    }

    // --- tools ---
    {
        let tools_table = lua.create_table()?;
        {
            let c = ctx.clone();
            tools_table.raw_set(
                "definitions",
                lua.create_function(move |lua, ()| {
                    let definitions = c
                        .shared
                        .services_for(lua)
                        .and_then(|services| services.tools.clone())
                        .map(|tools| tools.definitions())
                        .unwrap_or_default();
                    json_to_lua(
                        lua,
                        &serde_json::to_value(&definitions).unwrap_or(json!([])),
                    )
                })?,
            )?;
        }
        {
            let c = ctx.clone();
            tools_table.raw_set(
                "call",
                lua.create_async_function(move |lua: Lua, (name, args): (String, Value)| {
                    let c = c.clone();
                    async move {
                        let services = services_or_err(&c.shared, &lua)?;
                        services.cancel.check().map_err(fault_err)?;
                        let tools = services
                            .tools
                            .clone()
                            .ok_or_else(|| runtime_err("no tools service in this callback"))?;
                        let args_text = match &args {
                            Value::Nil => String::new(),
                            Value::String(text) => text.to_str()?.to_string(),
                            other => {
                                let json = lua_to_json(other).map_err(runtime_err)?;
                                serde_json::to_string(&json)
                                    .map_err(|err| err.to_string())
                                    .map_err(runtime_err)?
                            }
                        };
                        // Rust assigns the child id and inherits
                        // generation, cancellation, parent and the
                        // Code Mode scope from the enclosing call;
                        // dispatch still reports provisional/settled
                        // activity through the checked router.
                        let outcome = match &services.tool_context {
                            Some(parent_ctx) => {
                                tools
                                    .invoke_child(parent_ctx.clone(), name, args_text)
                                    .await
                            }
                            None => {
                                let seq = c.shared.next_id();
                                let call_id = format!("{}:{seq}", c.owner);
                                let tool_context = ToolContext {
                                    scope: crate::contracts::ToolScope::OutsideCodeMode,
                                    call_id: call_id.clone(),
                                    generation: services.generation,
                                    cancel: services.cancel.clone(),
                                    parent: None,
                                };
                                tools
                                    .run_ctx(
                                        Call {
                                            id: call_id,
                                            name,
                                            args: args_text,
                                        },
                                        tool_context,
                                    )
                                    .await
                            }
                        };
                        let data = OutcomeData::from(&outcome);
                        json_to_lua(
                            &lua,
                            &serde_json::to_value(&data).unwrap_or(JsonValue::Null),
                        )
                    }
                })?,
            )?;
        }
        mote.raw_set("tools", tools_table)?;
    }

    // --- direct model ---
    {
        let model_table = lua.create_table()?;
        let c = ctx.clone();
        model_table.raw_set(
            "request",
            lua.create_async_function(move |lua: Lua, value: Value| {
                let c = c.clone();
                async move {
                    let services = services_or_err(&c.shared, &lua)?;
                    services.cancel.check().map_err(fault_err)?;
                    let direct = services
                        .direct_model
                        .clone()
                        .ok_or_else(|| runtime_err("no direct model in this callback"))?;
                    let object = lua_to_json(&value).map_err(runtime_err)?;
                    let model = object
                        .get("model")
                        .and_then(JsonValue::as_str)
                        .map(str::to_string);
                    let input_json = object.get("input").cloned().unwrap_or(json!([]));
                    let input: Vec<MessageData> = serde_json::from_value(json_as_array(input_json))
                        .map_err(|err| {
                            runtime_err(format!("model.request input is not MessageData: {err}"))
                        })?;
                    let tools: Vec<Definition> = match object.get("tools") {
                        Some(raw) => {
                            serde_json::from_value(json_as_array(raw.clone())).map_err(|err| {
                                runtime_err(format!("model.request tools invalid: {err}"))
                            })?
                        }
                        None => Vec::new(),
                    };
                    // Optional explicit effort. Omitted inherits the session
                    // choice for the active target; it never changes the session.
                    let effort = match object.get("effort") {
                        None | Some(JsonValue::Null) => None,
                        Some(JsonValue::String(text)) => {
                            Some(parse_effort_choice(text).map_err(runtime_err)?)
                        }
                        Some(_) => {
                            return Err(runtime_err("model.request effort must be a string"));
                        }
                    };
                    let web_search = match object.get("web_search") {
                        None | Some(JsonValue::Null) => false,
                        Some(JsonValue::Bool(on)) => *on,
                        Some(_) => {
                            return Err(runtime_err("model.request web_search must be a boolean"));
                        }
                    };
                    let reply = direct
                        .request(
                            DirectRequest {
                                web_search,
                                model,
                                effort,
                                input: input
                                    .into_iter()
                                    .map(crate::contracts::Message::from)
                                    .collect(),
                                tools,
                            },
                            services.cancel.clone(),
                        )
                        .await
                        .map_err(fault_in("model.request"))?;
                    let data = ReplyData::from(&reply);
                    json_to_lua(
                        &lua,
                        &serde_json::to_value(&data).unwrap_or(JsonValue::Null),
                    )
                }
            })?,
        )?;
        mote.raw_set("model", model_table)?;
    }

    // --- processes and messages to the agent ---
    {
        let process_table = lua.create_table()?;
        let c = ctx.clone();
        process_table.raw_set(
            "spawn",
            lua.create_function(move |lua: &Lua, spec: Table| c.spawn_process(lua, &spec))?,
        )?;
        mote.raw_set("process", process_table)?;
        let agent_table = lua.create_table()?;
        let c = ctx.clone();
        agent_table.raw_set(
            "send",
            lua.create_function(move |_, (text, opts): (String, Option<Table>)| {
                let wake = match opts {
                    Some(opts) => opts.get::<Option<bool>>("wake")?.unwrap_or(true),
                    None => true,
                };
                c.send_to_agent(text, wake)
            })?,
        )?;
        mote.raw_set("agent", agent_table)?;
        failure::install(lua, &mote)?;
        sessions::install(lua, &mote, ctx)?;
        queue::install(lua, &mote, ctx)?;
        promise::install(lua, &mote, ctx)?;
    }

    // --- effort: session-scoped, never saves a default ---
    {
        let effort_table = lua.create_table()?;
        let c = ctx.clone();
        effort_table.raw_set(
            "get",
            lua.create_async_function(move |lua: Lua, ()| {
                let c = c.clone();
                async move {
                    let services = services_or_err(&c.shared, &lua)?;
                    services.cancel.check().map_err(fault_err)?;
                    let control = services
                        .effort
                        .clone()
                        .ok_or_else(|| runtime_err("no effort control in this callback"))?;
                    let status = control.status().await.map_err(fault_err)?;
                    json_to_lua(&lua, &effort_status_json(&status))
                }
            })?,
        )?;
        let c = ctx.clone();
        effort_table.raw_set(
            "set",
            lua.create_async_function(move |lua: Lua, choice: String| {
                let c = c.clone();
                async move {
                    let services = services_or_err(&c.shared, &lua)?;
                    services.cancel.check().map_err(fault_err)?;
                    let control = services
                        .effort
                        .clone()
                        .ok_or_else(|| runtime_err("no effort control in this callback"))?;
                    let choice = parse_effort_choice(&choice).map_err(runtime_err)?;
                    let change = control.set(choice).await.map_err(fault_err)?;
                    Ok(Value::Boolean(matches!(
                        change,
                        crate::contracts::EffortChange::Recorded(_)
                    )))
                }
            })?,
        )?;
        let c = ctx.clone();
        effort_table.raw_set(
            "cycle",
            lua.create_async_function(move |lua: Lua, ()| {
                let c = c.clone();
                async move {
                    let services = services_or_err(&c.shared, &lua)?;
                    services.cancel.check().map_err(fault_err)?;
                    let control = services
                        .effort
                        .clone()
                        .ok_or_else(|| runtime_err("no effort control in this callback"))?;
                    let change = control.cycle().await.map_err(fault_err)?;
                    Ok(Value::Boolean(matches!(
                        change,
                        crate::contracts::EffortChange::Recorded(_)
                    )))
                }
            })?,
        )?;
        mote.raw_set("effort", effort_table)?;
    }

    // --- byte store IO ---
    let array_fn = lua.create_function(move |lua, ()| {
        let table = lua.create_table()?;
        mark_array(lua, &table)?;
        Ok(Value::Table(table))
    })?;
    {
        let io_table = lua.create_table()?;
        // list(path) -> [{name, len}]
        {
            let c = ctx.clone();
            io_table.raw_set(
                "list",
                lua.create_async_function(move |lua: Lua, path: String| {
                    let c = c.clone();
                    async move {
                        let services = services_or_err(&c.shared, &lua)?;
                        let store = store_io(&services)?;
                        let files = store.list(Path::new(&path)).await.map_err(fault_err)?;
                        json_to_lua(&lua, &serde_json::to_value(&files).unwrap_or(json!([])))
                    }
                })?,
            )?;
        }
        {
            let c = ctx.clone();
            io_table.raw_set(
                "open",
                lua.create_async_function(move |lua: Lua, path: String| {
                    let c = c.clone();
                    async move {
                        let services = services_or_err(&c.shared, &lua)?;
                        let store = store_io(&services)?;
                        let handle = store.open(PathBuf::from(path)).await.map_err(fault_err)?;
                        Ok(Value::Integer(handle.0 as i64))
                    }
                })?,
            )?;
        }
        {
            let c = ctx.clone();
            io_table.raw_set(
                "create_exclusive",
                lua.create_async_function(move |lua: Lua, path: String| {
                    let c = c.clone();
                    async move {
                        let services = services_or_err(&c.shared, &lua)?;
                        let store = store_io(&services)?;
                        let handle = store
                            .create_exclusive(Path::new(&path))
                            .await
                            .map_err(fault_err)?;
                        Ok(Value::Integer(handle.0 as i64))
                    }
                })?,
            )?;
        }
        {
            let c = ctx.clone();
            io_table.raw_set(
                "read_at",
                lua.create_async_function(
                    move |lua: Lua, (handle, offset, len): (u64, u64, usize)| {
                        let c = c.clone();
                        async move {
                            let services = services_or_err(&c.shared, &lua)?;
                            let store = store_io(&services)?;
                            let bytes = store
                                .read_at(StoreHandle(handle), offset, len)
                                .await
                                .map_err(fault_err)?;
                            Ok(Value::String(lua.create_string(&bytes)?))
                        }
                    },
                )?,
            )?;
        }
        {
            let c = ctx.clone();
            io_table.raw_set(
                "append",
                lua.create_async_function(
                    move |lua: Lua, (handle, expected, bytes): (u64, u64, mlua::LuaString)| {
                        let c = c.clone();
                        async move {
                            let services = services_or_err(&c.shared, &lua)?;
                            let store = store_io(&services)?;
                            let confirmed = store
                                .append(StoreHandle(handle), expected, bytes.as_bytes().to_vec())
                                .await
                                .map_err(fault_err)?;
                            Ok(confirmed
                                .map(|len| Value::Integer(len as i64))
                                .unwrap_or(Value::Nil))
                        }
                    },
                )?,
            )?;
        }
        {
            let c = ctx.clone();
            io_table.raw_set(
                "len",
                lua.create_async_function(move |lua: Lua, handle: u64| {
                    let c = c.clone();
                    async move {
                        let services = services_or_err(&c.shared, &lua)?;
                        let store = store_io(&services)?;
                        let len = store.len(StoreHandle(handle)).await.map_err(fault_err)?;
                        Ok(Value::Integer(len as i64))
                    }
                })?,
            )?;
        }
        {
            let c = ctx.clone();
            io_table.raw_set(
                "close",
                lua.create_async_function(move |lua: Lua, handle: u64| {
                    let c = c.clone();
                    async move {
                        let services = services_or_err(&c.shared, &lua)?;
                        let store = store_io(&services)?;
                        store.close(StoreHandle(handle)).await.map_err(fault_err)?;
                        Ok(Value::Boolean(true))
                    }
                })?,
            )?;
        }
        let record_metadata_fn = lua.create_function(move |lua, value: Value| {
            let json = lua_to_json(&value).map_err(runtime_err)?;
            let entry = crate::store::ForkEntry::from_record_json(&json).map_err(runtime_err)?;
            let serialized =
                serde_json::to_value(entry).map_err(|err| runtime_err(err.to_string()))?;
            json_to_lua(lua, &serialized)
        })?;
        let encode_record_fn = lua.create_function(move |_lua, value: Value| {
            let mut json = lua_to_json(&value).map_err(runtime_err)?;
            crate::store::canonicalize_record_json(&mut json);
            serde_json::to_string(&json).map_err(|err| runtime_err(err.to_string()))
        })?;
        let decode_record_fn = lua.create_function(move |lua, text: String| {
            let mut json: JsonValue = serde_json::from_str(&text)
                .map_err(|err| runtime_err(format!("store.decode_record: {err}")))?;
            crate::store::canonicalize_record_json(&mut json);
            json_to_lua(lua, &json)
        })?;
        let fork_check_fn =
            lua.create_function(move |_lua, (entries, through): (Value, u64)| {
                let json = lua_to_json(&entries).map_err(runtime_err)?;
                let entries: Vec<crate::store::ForkEntry> =
                    serde_json::from_value(json_as_array(json)).map_err(|err| {
                        runtime_err(format!("store.fork_check invalid metadata: {err}"))
                    })?;
                crate::store::validate_fork_entries(&entries, through).map_err(runtime_err)?;
                Ok(true)
            })?;
        let store_table = lua.create_table()?;
        store_table.raw_set("io", io_table)?;
        store_table.raw_set("encode_record", encode_record_fn)?;
        store_table.raw_set("decode_record", decode_record_fn.clone())?;
        store_table.raw_set("record_metadata", record_metadata_fn.clone())?;
        store_table.raw_set("fork_check", fork_check_fn)?;
        let helpers = lua.create_table()?;
        helpers.raw_set("record_metadata", record_metadata_fn)?;
        helpers.raw_set("array", array_fn.clone())?;
        lua.set_named_registry_value("mote.store.helpers", helpers)?;
        mote.raw_set("store", store_table)?;
    }

    // --- JSON ---
    {
        json_table.raw_set(
            "encode",
            lua.create_function(move |_lua, value: Value| {
                let json = lua_to_json(&value).map_err(runtime_err)?;
                serde_json::to_string(&json).map_err(|err| runtime_err(err.to_string()))
            })?,
        )?;
        json_table.raw_set(
            "decode",
            lua.create_function(move |lua, text: String| {
                let json: JsonValue = serde_json::from_str(&text)
                    .map_err(|err| runtime_err(format!("json.decode: {err}")))?;
                json_to_lua(lua, &json)
            })?,
        )?;
        json_table.raw_set("array", array_fn)?;
    }

    mote.raw_set("null", null_sentinel(lua)?)?;

    match &install_home {
        // `load`: real home via context::install_api ($HOME resolution).
        None => crate::context::install_api(lua, &mote)?,
        // `load_with_home`: explicit home (tests/embedders inject fixtures).
        Some(home) => crate::context::install_api_with_home(lua, &mote, home.clone())?,
    }
    let home = match &install_home {
        None => std::env::var_os("HOME").map(PathBuf::from),
        Some(home) => home.clone(),
    };
    files::install(lua, &mote, ctx, home)?;
    suggestions::install(lua, &mote, ctx)?;

    // --- looks and settings (decision 0090) ---
    {
        let c = ctx.clone();
        ui.raw_set(
            "set_look",
            lua.create_function(move |lua, value: Value| {
                let build = match value {
                    Value::Nil => None,
                    Value::Function(func) => Some(func),
                    other => {
                        return Err(runtime_err(format!(
                            "mote.ui.set_look expects a function or nil, got {}",
                            other.type_name()
                        )));
                    }
                };
                c.set_look(lua, build)
            })?,
        )?;
    }
    install_settings(lua, &mote, ctx)?;
    for (table, name, when) in REGISTRATIONS {
        let target = match table {
            "" => mote.clone(),
            table => mote.raw_get::<Table>(table)?,
        };
        let inner: Function = target.raw_get(name)?;
        let c = ctx.clone();
        let dot = if table.is_empty() { "" } else { "." };
        let shown = format!("mote.{table}{dot}{name}");
        target.raw_set(
            name,
            lua.create_function(move |_lua, args: MultiValue| {
                if c.in_look() {
                    return Err(runtime_err(format!(
                        "{shown} is not allowed inside mote.ui.set_look: \
                         only UI registrations are"
                    )));
                }
                if when == When::Setup && c.is_committed() {
                    return Err(runtime_err(format!(
                        "{shown} only works during setup: what it registers is \
                         settled once the plugins are loaded"
                    )));
                }
                inner.call::<MultiValue>(args)
            })?,
        )?;
    }
    Ok(mote)
}

/// Longest text of one `mote.agent.send`. It goes into the model's context.
const AGENT_MESSAGE_LIMIT: usize = 32 * 1024;

/// Calls a process's Lua listeners, and forgets the process once they have
/// heard of its end.
fn process_listener(
    host: Weak<HostHandle>,
    shared: Weak<Shared>,
    key: (String, String),
    generation: Generation,
    hears_lines: bool,
    hears_exit: bool,
) -> process::Listener {
    Arc::new(move |update| {
        let (host, shared, key) = (host.clone(), shared.clone(), key.clone());
        Box::pin(async move {
            let ended = matches!(update, process::Update::Exit(_));
            let (name, args) = match update {
                process::Update::Lines(..) if !hears_lines => return false,
                process::Update::Lines(lines, dropped) => {
                    let lines: Vec<JsonValue> = lines
                        .into_iter()
                        .map(|(stream, text)| {
                            let stream = match stream {
                                process::Stream::Stdout => "stdout",
                                process::Stream::Stderr => "stderr",
                            };
                            json!({ "stream": stream, "text": text })
                        })
                        .collect();
                    ("on_lines", vec![json!(lines), json!(dropped)])
                }
                process::Update::Exit(exit) => ("on_exit", vec![exit_json(exit)]),
            };
            let heard = (!ended || hears_exit)
                && call_back(&host, &shared, &key, generation, name, args).await;
            if ended && let Some(shared) = shared.upgrade() {
                shared.processes.lock().unwrap().remove(&key);
            }
            heard
        })
    })
}

/// Call the function `name` that a plugin gave with a process. False when it
/// failed or is gone.
async fn call_back(
    host: &Weak<HostHandle>,
    shared: &Weak<Shared>,
    key: &(String, String),
    generation: Generation,
    name: &'static str,
    mut args: Vec<JsonValue>,
) -> bool {
    let (Some(host), Some(shared)) = (host.upgrade(), shared.upgrade()) else {
        return false;
    };
    args.insert(0, json!(name));
    let mut request = InvokeRequest::new(
        generation,
        host.cancel_token(),
        key.0.clone(),
        key.1.clone(),
        CallbackKind::Process,
        args,
    );
    let factory = shared.action_services.lock().unwrap().clone();
    if let Some(factory) = factory {
        request = request.with_services(factory());
    }
    match host.invoke(request).await {
        Ok(_) => true,
        Err(Fault::Cancelled) => false,
        Err(fault) => {
            shared.diagnostic(Some(&key.0), format!("{name} failed: {fault:?}"));
            false
        }
    }
}

fn exit_json(exit: process::Exit) -> JsonValue {
    let mut value = json!({ "stopped": exit.stopped });
    if let Some(code) = exit.code {
        value["code"] = json!(code);
    }
    if let Some(signal) = exit.signal {
        value["signal"] = json!(signal);
    }
    value
}

/// What `mote.process.spawn` returns.
struct ProcessHandle(Process);

impl mlua::UserData for ProcessHandle {
    fn add_fields<F: mlua::UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("pid", |_, this| Ok(this.0.pid));
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("output", |_, this, max: Option<usize>| {
            Ok(this.0.output(max.unwrap_or(process::KEPT_OUTPUT)))
        });
        methods.add_method("exit", |lua, this, ()| match this.0.exit() {
            Some(exit) => json_to_lua(lua, &exit_json(exit)),
            None => Ok(Value::Nil),
        });
        methods.add_async_method("wait", |lua, this, timeout: Option<f64>| async move {
            let process = this.0.clone();
            drop(this);
            let exit = match timeout {
                None => process.wait().await,
                Some(ms) => {
                    let limit = Duration::from_millis(ms.max(0.0).min(DELAY_MAX_MS as f64) as u64);
                    match tokio::time::timeout(limit, process.wait()).await {
                        Ok(exit) => exit,
                        Err(_) => return Ok(Value::Nil),
                    }
                }
            };
            json_to_lua(&lua, &exit_json(exit))
        });
        methods.add_async_method("stop", |lua, this, ()| async move {
            let process = this.0.clone();
            drop(this);
            json_to_lua(&lua, &exit_json(process.stop().await))
        });
        methods.add_async_method("write", |_, this, text: String| async move {
            let process = this.0.clone();
            drop(this);
            process
                .write(&text)
                .await
                .map_err(|error| runtime_err(format!("cannot write to the process: {error}")))
        });
        methods.add_async_method("close_input", |_, this, ()| async move {
            let process = this.0.clone();
            drop(this);
            process.close_input().await;
            Ok(())
        });
    }
}

fn store_io(services: &Arc<HostServices>) -> mlua::Result<Arc<dyn ByteStore>> {
    services
        .store_io
        .clone()
        .ok_or_else(|| runtime_err("no byte store in this callback"))
}

fn new_lua_vm() -> Lua {
    // SAFETY: Mote hosts trusted extensions, matching the Lua 5.4 runtime
    // policy. The VM still excludes the DEBUG library via ALL_SAFE; loading
    // native modules grants in-process native access with no sandbox.
    unsafe { Lua::unsafe_new_with(StdLib::ALL_SAFE, LuaOptions::default()) }
}

fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

fn is_explicit_module_path(name: &str) -> bool {
    name.starts_with("./") || name.starts_with("../") || Path::new(name).is_absolute()
}

fn resolve_embedded_module(owner: &str, name: &str) -> Option<String> {
    let owner = owner.replace('\\', "/");
    // An owner without a slash is a folder of its own: `mote.ui.presets` owns
    // `mote.ui.presets/<name>` modules, so `./<name>` from its init means them.
    let base = owner
        .rsplit_once('/')
        .map_or(owner.as_str(), |(base, _)| base);
    let name = name.replace('\\', "/");
    if name.starts_with('/') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in base.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

fn caller_origin(lua: &Lua, bundled: &BTreeMap<String, String>) -> Option<ModuleOrigin> {
    for level in 0..64 {
        if let Some(source) =
            lua.inspect_stack(level, |debug| debug.source().source.map(|s| s.into_owned()))
        {
            let Some(source) = source else { continue };
            if let Some(path) = source.strip_prefix('@') {
                if bundled.contains_key(path) {
                    return Some(ModuleOrigin::Bundled(path.to_string()));
                }
                return Some(ModuleOrigin::File(PathBuf::from(path)));
            }
        }
    }
    None
}

enum ModuleOrigin {
    File(PathBuf),
    Bundled(String),
}

fn make_module_loader(lua: &Lua, name: &str, chunk: &str, source: &str) -> mlua::Result<Function> {
    lua.load(source)
        .set_name(format!("@{chunk}"))
        .into_function()
        .map_err(|err| runtime_err(format!("require '{name}' failed: {err}")))
}

/// The module an explicit relative `name` means to the caller: an embedded
/// name, or a canonical file path. `None` when there is no such module.
fn resolve_relative(lua: &Lua, bundled: &BTreeMap<String, String>, name: &str) -> Option<String> {
    match caller_origin(lua, bundled)? {
        ModuleOrigin::Bundled(owner) => {
            resolve_embedded_module(&owner, name).filter(|found| bundled.contains_key(found))
        }
        ModuleOrigin::File(source) => {
            let parent = source.parent().unwrap_or_else(|| Path::new(""));
            let found = std::fs::canonicalize(parent.join(name)).ok()?;
            Some(found.to_str()?.to_string())
        }
    }
}

/// `package.loaded` is keyed by the spelling, so `./draw.lua` asked for from
/// two folders would be one module. Cache relative names by what they resolve
/// to instead. This is a metatable and not a `require` wrapper because a Lua
/// frame there would hide the caller of `return require(...)`.
fn install_relative_cache(
    lua: &Lua,
    loaded: &Table,
    bundled: Arc<BTreeMap<String, String>>,
) -> mlua::Result<()> {
    let resolve = lua.create_function(move |lua, name: Value| {
        let Value::String(name) = &name else {
            return Ok(None);
        };
        let name = name.to_str()?;
        if !(name.starts_with("./") || name.starts_with("../")) {
            return Ok(None);
        }
        Ok(resolve_relative(lua, &bundled, &name))
    })?;
    // The chunk name has no `@`, so it is never taken for the calling file.
    let metatable: Table = lua
        .load(
            r#"local resolve = ...
local rawset = rawset
local modules = {}
return {
    __index = function(_, name)
        local key = resolve(name)
        if key then return modules[key] end
    end,
    __newindex = function(loaded, name, value)
        local key = resolve(name)
        if key then modules[key] = value else rawset(loaded, name, value) end
    end,
}"#,
        )
        .set_name("=mote.require")
        .call(resolve)?;
    loaded.set_metatable(Some(metatable))
}

/// The file `<plugin>/<path>` means, for a plugin from a repository.
fn plugin_module(shared: &Shared, name: &str) -> Option<PathBuf> {
    let (plugin, rest) = name.split_once('/')?;
    let inside = Path::new(rest)
        .components()
        .all(|part| matches!(part, std::path::Component::Normal(_)));
    let folders = shared.plugin_folders.lock().unwrap();
    let file = folders.get(plugin)?.join(rest);
    (inside && file.is_file()).then_some(file)
}

fn install_mote_searcher(
    lua: &Lua,
    bundled: Arc<BTreeMap<String, String>>,
    shared: Arc<Shared>,
) -> mlua::Result<()> {
    let globals = lua.globals();
    let package: Table = globals.get("package")?;
    let searchers: Table = package.get("searchers")?;
    install_relative_cache(lua, &package.get::<Table>("loaded")?, bundled.clone())?;
    // Like the standard file searcher, this hands a module its name and its file.
    type Found = (Value, Option<String>);
    let searcher = lua.create_function(move |lua, name: String| -> mlua::Result<Found> {
        if let Some(source) = bundled.get(&name) {
            let loader = make_module_loader(lua, &name, &name, source)?;
            return Ok((Value::Function(loader), None));
        }
        if let Some(file) = plugin_module(&shared, &name) {
            let source = std::fs::read_to_string(&file)
                .map_err(|err| runtime_err(format!("cannot require '{name}': {err}")))?;
            let file = file.display().to_string();
            let loader = make_module_loader(lua, &name, &file, &source)?;
            return Ok((Value::Function(loader), Some(file)));
        }
        if !is_explicit_module_path(&name) {
            let missing = lua.create_string(format!("\n\tno Mote module '{name}'"))?;
            return Ok((Value::String(missing), None));
        }
        let Some(origin) = caller_origin(lua, &bundled) else {
            return Err(runtime_err(format!(
                "cannot require '{name}': no base directory"
            )));
        };
        match origin {
            ModuleOrigin::Bundled(owner) => {
                let resolved = resolve_embedded_module(&owner, &name).ok_or_else(|| {
                    runtime_err(format!("cannot require '{name}': no embedded module"))
                })?;
                let source = bundled.get(&resolved).ok_or_else(|| {
                    runtime_err(format!("cannot require '{name}': no embedded module"))
                })?;
                let loader = make_module_loader(lua, &name, &resolved, source)?;
                Ok((Value::Function(loader), None))
            }
            ModuleOrigin::File(source_path) => {
                let parent = source_path.parent().unwrap_or_else(|| Path::new(""));
                let candidate = parent.join(&name);
                let source = std::fs::read_to_string(&candidate)
                    .map_err(|err| runtime_err(format!("cannot require '{name}': {err}")))?;
                let resolved = std::fs::canonicalize(&candidate).unwrap_or(candidate);
                let resolved = resolved.display().to_string();
                let loader = make_module_loader(lua, &name, &resolved, &source)?;
                Ok((Value::Function(loader), Some(resolved)))
            }
        }
    })?;
    // Insert after the preload searcher and before the standard
    // filesystem searchers, preserving the order of later searchers.
    let len = searchers.raw_len() as i64;
    let insert_at = if len >= 1 { 2 } else { 1 };
    for index in (insert_at..=len).rev() {
        let entry: Value = searchers.raw_get(index)?;
        searchers.raw_set(index + 1, entry)?;
    }
    searchers.raw_set(insert_at, searcher)?;
    Ok(())
}

fn make_env(
    lua: &Lua,
    ctx: &Arc<PluginCtx>,
    install_home: Option<Option<PathBuf>>,
) -> mlua::Result<Table> {
    let env = lua.create_table()?;
    env.raw_set("mote", make_mote_table(lua, ctx, install_home)?)?;
    let lua_table = lua.create_table()?;
    lua_table.raw_set("null", null_sentinel(lua)?)?;
    env.raw_set("lua", lua_table)?;
    env.raw_set("_G", env.clone())?;
    let meta = lua.create_table()?;
    meta.raw_set("__index", lua.globals())?;
    env.set_metatable(Some(meta))?;
    Ok(env)
}

// ---------------------------------------------------------------------------
// Running Lua functions on threads with per-coroutine services.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Spec resolution (before any setup runs).
// ---------------------------------------------------------------------------

struct Spec {
    owner: String,
    path: Option<PathBuf>,
    source: Option<String>,
    inline: Option<(Function, Table)>,
    enabled: bool,
    /// The entry's `opts` as written, functions included. `None` when it
    /// has none; `setup` then gets an empty table.
    opts: Option<Value>,
    /// Plugins that must be set up before this one.
    needs: Vec<String>,
}

fn spec_index(specs: &[Spec], owner: &str) -> Option<usize> {
    specs.iter().position(|spec| spec.owner == owner)
}

fn upsert_named_spec(
    lua: &Lua,
    specs: &mut Vec<Spec>,
    shared: &Shared,
    name: &str,
    enabled: bool,
    opts: Option<Value>,
    base_dir: &Path,
) {
    if let Some(index) = spec_index(specs, name) {
        specs[index].enabled = enabled;
        add_opts(lua, shared, &mut specs[index], opts);
        return;
    }
    let mut candidate = absolute_path(&user_path(name, base_dir));
    if candidate.is_dir() {
        candidate.push("init.lua");
    }
    match std::fs::read_to_string(&candidate) {
        Ok(text) => {
            specs.push(Spec {
                owner: name.to_string(),
                path: Some(std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone())),
                source: Some(text),
                inline: None,
                enabled,
                opts: None,
                needs: Vec::new(),
            });
            add_opts(lua, shared, specs.last_mut().expect("just added"), opts);
        }
        Err(err) => {
            shared.diagnostic(Some(name), format!("cannot load extension '{name}': {err}"));
        }
    }
}

/// A path as written in `init.lua`: absolute, from the home folder with `~/`,
/// or relative to `base_dir`.
fn user_path(written: &str, base_dir: &Path) -> PathBuf {
    match (written.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => base_dir.join(written),
    }
}

fn table_string_field(table: &Table, field: &str) -> Option<String> {
    table.get::<Option<String>>(field).ok().flatten()
}

fn table_bool_field(table: &Table, field: &str) -> Option<bool> {
    table.get::<Option<bool>>(field).ok().flatten()
}

fn table_opts(table: &Table) -> Option<Value> {
    ["opts", "options"]
        .into_iter()
        .find_map(|field| match table.raw_get::<Value>(field) {
            Ok(Value::Nil) | Err(_) => None,
            Ok(value) => Some(value),
        })
}

/// Combine an entry's `opts` with those of earlier entries for the same
/// plugin, so a look can configure a plugin and the user can adjust it. Tables
/// merge key by key and lists are replaced whole. A function gets the options
/// so far, and may change them or return new ones.
fn add_opts(lua: &Lua, shared: &Shared, spec: &mut Spec, opts: Option<Value>) {
    let Some(opts) = opts else { return };
    let result = match (&spec.opts, &opts) {
        (before, Value::Function(change)) => (|| {
            let nothing = Value::Table(lua.create_table()?);
            let so_far = merged(lua, &nothing, before.as_ref().unwrap_or(&nothing))?;
            Ok(match change.call::<Value>(so_far.clone())? {
                Value::Nil => so_far,
                returned => returned,
            })
        })(),
        (Some(before), after) => merged(lua, before, after),
        (None, after) => Ok(after.clone()),
    };
    match result {
        Ok(value) => spec.opts = Some(value),
        Err(error) => shared.diagnostic(
            Some(&spec.owner),
            format!("`opts` failed, so this entry's options are ignored: {error}"),
        ),
    }
}

/// `after` over `before`, as new tables all the way down, so that neither
/// input can change through the result.
fn merged(lua: &Lua, before: &Value, after: &Value) -> mlua::Result<Value> {
    let keyed = |value: &Value| match value {
        Value::Table(table) if table.raw_len() == 0 && table.metatable().is_none() => {
            Some(table.clone())
        }
        _ => None,
    };
    let Some(after_table) = keyed(after) else {
        return Ok(after.clone());
    };
    let out = lua.create_table()?;
    let nothing = Value::Table(lua.create_table()?);
    if let Some(before) = keyed(before) {
        for pair in before.pairs::<Value, Value>() {
            let (key, value) = pair?;
            out.raw_set(key, merged(lua, &nothing, &value)?)?;
        }
    }
    for pair in after_table.pairs::<Value, Value>() {
        let (key, value) = pair?;
        let old = out.raw_get::<Value>(key.clone())?;
        out.raw_set(key, merged(lua, &old, &value)?)?;
    }
    Ok(Value::Table(out))
}

/// Fresh environment for one inline spec entry: a shallow copy of the
/// init environment (globals defined by init remain visible) whose
/// `mote` field is this entry's own table. The setup function's
/// environment is rebound to the copy, so callbacks created by this
/// inline owner keep recording under it instead of whichever inline
/// entry happened to run last against the shared init env. The init
/// env itself is never mutated by inline setups.
fn inline_env_for(lua: &Lua, func: &Function, init_env: &Table) -> Table {
    let copy = lua.create_table();
    match copy {
        Ok(copy) => {
            let copied = (|| -> mlua::Result<()> {
                for pair in init_env.pairs::<Value, Value>() {
                    let (key, value) = pair?;
                    copy.raw_set(key, value)?;
                }
                if let Some(meta) = init_env.metatable() {
                    copy.set_metatable(Some(meta))?;
                }
                copy.raw_set("_G", copy.clone())?;
                Ok(())
            })();
            if copied.is_ok() {
                let _ = func.set_environment(copy.clone());
                return copy;
            }
        }
        Err(_) => {}
    }
    init_env.clone()
}

/// Owner id for an unnamed inline entry, unique within this load so
/// successive unnamed inline specs never replace each other.
fn fresh_inline_owner(specs: &[Spec]) -> String {
    let mut n = specs.len();
    loop {
        let candidate = format!("{INIT_OWNER}:inline:{n}");
        if spec_index(specs, &candidate).is_none() {
            return candidate;
        }
        n += 1;
    }
}

#[allow(clippy::too_many_arguments)]
fn process_spec_value(
    lua: &Lua,
    value: &Value,
    base_dir: &Path,
    init_env: &Table,
    bundled: &Arc<BTreeMap<String, String>>,
    shared: &Shared,
    specs: &mut Vec<Spec>,
    depth: usize,
    visited: &mut BTreeSet<String>,
) {
    if depth > 16 {
        shared.diagnostic(None, "extension spec imports nested too deeply");
        return;
    }
    let Value::Table(table) = value else {
        // Empty or side-effect-only init/imports (registrations made
        // directly, no spec list returned) are normal quiet defaults.
        if matches!(value, Value::Nil | Value::Boolean(true)) {
            return;
        }
        shared.diagnostic(
            Some(INIT_OWNER),
            format!(
                "init.lua must return a list of specs, got {}",
                value.type_name()
            ),
        );
        return;
    };
    // A single spec table (with setup/import/name) is a one-entry list.
    let single = table_string_field(table, "import").is_some()
        || matches!(table.raw_get::<Value>("setup"), Ok(Value::Function(_)))
        || matches!(table.raw_get::<Value>("register"), Ok(Value::Function(_)));
    let entries: Vec<Value> = if single {
        vec![Value::Table(table.clone())]
    } else {
        let mut indexed: Vec<(i64, Value)> = Vec::new();
        for pair in table.pairs::<Value, Value>() {
            match pair {
                Ok((Value::Integer(n), entry)) => indexed.push((n, entry)),
                Ok(_) => {}
                Err(err) => {
                    shared.diagnostic(Some(INIT_OWNER), err.to_string());
                }
            }
        }
        indexed.sort_by_key(|(n, _)| *n);
        indexed.into_iter().map(|(_, entry)| entry).collect()
    };
    for entry in entries {
        process_spec_entry(
            lua, entry, base_dir, init_env, bundled, shared, specs, depth, visited,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn process_spec_entry(
    lua: &Lua,
    entry: Value,
    base_dir: &Path,
    init_env: &Table,
    bundled: &Arc<BTreeMap<String, String>>,
    shared: &Shared,
    specs: &mut Vec<Spec>,
    depth: usize,
    visited: &mut BTreeSet<String>,
) {
    match entry {
        Value::String(name) => {
            let name = name
                .to_str()
                .map(|text| text.to_string())
                .unwrap_or_default();
            if plugins::is_shorthand(&name) {
                let repo = shared.git_repo(&name, Pin::Default);
                process_repo(lua, repo, None, true, None, shared, specs);
                return;
            }
            upsert_named_spec(lua, specs, shared, &name, true, None, base_dir);
        }
        Value::Function(func) => {
            let owner = fresh_inline_owner(specs);
            let env = inline_env_for(lua, &func, init_env);
            specs.push(Spec {
                owner,
                path: None,
                source: None,
                inline: Some((func, env)),
                enabled: true,
                opts: None,
                needs: Vec::new(),
            });
        }
        Value::Table(table) => {
            if let Some(import) = table_string_field(&table, "import") {
                process_import(
                    lua, &import, base_dir, init_env, bundled, shared, specs, depth, visited,
                );
                return;
            }
            let setup_fn = table
                .get::<Option<Function>>("setup")
                .ok()
                .flatten()
                .or_else(|| table.get::<Option<Function>>("register").ok().flatten());
            let enabled = table_bool_field(&table, "enabled").unwrap_or(true);
            let opts = table_opts(&table);
            if let Some(repo) = repo_of_entry(&table, base_dir, shared) {
                let list = table.get::<Option<Table>>("plugins").ok().flatten();
                process_repo(lua, repo, list, enabled, opts, shared, specs);
                return;
            }
            if let Some(func) = setup_fn {
                let owner =
                    table_string_field(&table, "name").unwrap_or_else(|| fresh_inline_owner(specs));
                let env = inline_env_for(lua, &func, init_env);
                if let Some(index) = spec_index(specs, &owner) {
                    specs[index].enabled = enabled;
                    add_opts(lua, shared, &mut specs[index], opts);
                    specs[index].inline = Some((func, env));
                } else {
                    specs.push(Spec {
                        owner,
                        path: None,
                        source: None,
                        inline: Some((func, env)),
                        enabled,
                        opts,
                        needs: Vec::new(),
                    });
                }
                return;
            }
            let name = ["name", "path", "source"]
                .iter()
                .find_map(|field| table_string_field(&table, field))
                .or_else(|| match table.raw_get::<Value>(1) {
                    Ok(Value::String(text)) => Some(
                        text.to_str()
                            .map(|text| text.to_string())
                            .unwrap_or_default(),
                    ),
                    _ => None,
                });
            match name {
                Some(name) => upsert_named_spec(lua, specs, shared, &name, enabled, opts, base_dir),
                None => shared.diagnostic(
                    Some(INIT_OWNER),
                    "unrecognized extension spec entry in init.lua",
                ),
            }
        }
        other => {
            shared.diagnostic(
                Some(INIT_OWNER),
                format!("unrecognized extension spec entry ({})", other.type_name()),
            );
        }
    }
}

/// The repository an entry names: `dir`, `url`, or `owner/repo` first.
fn repo_of_entry(table: &Table, base_dir: &Path, shared: &Shared) -> Option<Result<Repo, String>> {
    if let Some(written) = table_string_field(table, "dir") {
        let path = user_path(&written, base_dir);
        return Some(Ok(Repo::local(&written, path)));
    }
    let location = table_string_field(table, "url").or_else(|| {
        table
            .raw_get::<Option<String>>(1)
            .ok()
            .flatten()
            .filter(|text| plugins::is_shorthand(text))
    })?;
    let mut pins = [
        ("branch", Pin::Branch as fn(String) -> Pin),
        ("tag", Pin::Tag),
        ("commit", Pin::Commit),
    ]
    .into_iter()
    .filter_map(|(field, pin)| table_string_field(table, field).map(pin));
    let pin = pins.next().unwrap_or_default();
    if pins.next().is_some() {
        return Some(Err(format!(
            "{location}: use only one of branch, tag and commit"
        )));
    }
    Some(shared.git_repo(&location, pin))
}

/// Add the plugins an entry enables from its repository. `list` is the
/// entry's `plugins`; without one the repository must hold a single plugin.
fn process_repo(
    lua: &Lua,
    repo: Result<Repo, String>,
    list: Option<Table>,
    enabled: bool,
    opts: Option<Value>,
    shared: &Shared,
    specs: &mut Vec<Spec>,
) {
    let report = |message: String| shared.diagnostic(Some(INIT_OWNER), message);
    let repo = match repo {
        Ok(repo) => repo,
        Err(message) => return report(message),
    };
    {
        let mut repos = shared.repos.lock().unwrap();
        match repos.iter().find(|known| known.root == repo.root) {
            Some(known) if known.source != repo.source => {
                drop(repos);
                return report(format!(
                    "{} is listed twice with different settings; the first one is used",
                    repo.name
                ));
            }
            Some(_) => {}
            None => repos.push(repo.clone()),
        }
    }
    if !enabled {
        return;
    }
    if !repo.is_installed() {
        return report(match repo.source {
            Source::Local => format!("there is no folder '{}'", repo.root.display()),
            Source::Git { .. } => format!(
                "{} is not installed; run `mote plugins install`, then /reload",
                repo.name
            ),
        });
    }
    let manifest = match repo.manifest() {
        Ok(manifest) => manifest,
        Err(message) => return report(message),
    };
    let offered = || {
        manifest
            .plugins
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut wanted: Vec<(String, bool, Option<Value>)> = Vec::new();
    match list {
        Some(list) => {
            for entry in list.sequence_values::<Value>() {
                match entry {
                    Ok(Value::String(name)) => {
                        wanted.push((name.to_string_lossy().to_string(), true, None));
                    }
                    Ok(Value::Table(entry)) => {
                        let name = table_string_field(&entry, "name")
                            .or_else(|| entry.raw_get::<Option<String>>(1).ok().flatten());
                        match name {
                            Some(name) => wanted.push((
                                name,
                                table_bool_field(&entry, "enabled").unwrap_or(true),
                                table_opts(&entry),
                            )),
                            None => report(format!("{}: a plugin entry has no name", repo.name)),
                        }
                    }
                    _ => report(format!("{}: `plugins` holds names or tables", repo.name)),
                }
            }
        }
        None if manifest.plugins.len() == 1 => {
            wanted.extend(
                manifest
                    .plugins
                    .keys()
                    .map(|name| (name.clone(), true, opts.clone())),
            );
        }
        None => {
            return report(format!(
                "{} holds several plugins; list the ones you want in `plugins`: {}",
                repo.name,
                offered()
            ));
        }
    }
    for (name, enabled, opts) in wanted {
        let Some(plugin) = manifest.plugins.get(&name) else {
            report(format!(
                "{} has no plugin '{name}'; it has: {}",
                repo.name,
                offered()
            ));
            continue;
        };
        let folder = repo.root.join(&plugin.path);
        let folder = std::fs::canonicalize(&folder).unwrap_or(folder);
        let path = folder.join("init.lua");
        if let Some(index) = spec_index(specs, &name) {
            if specs[index].path.as_ref() != Some(&path) {
                report(format!(
                    "{}: the name '{name}' is already used by another plugin",
                    repo.name
                ));
                continue;
            }
            specs[index].enabled = enabled;
            add_opts(lua, shared, &mut specs[index], opts);
            continue;
        }
        if assets::is_reserved_owner(&name) {
            report(format!(
                "{}: the name '{name}' is reserved for Mote",
                repo.name
            ));
            continue;
        }
        let source = match std::fs::read_to_string(&path) {
            Ok(source) => source,
            Err(error) => {
                report(format!("cannot read '{}': {error}", path.display()));
                continue;
            }
        };
        shared
            .plugin_folders
            .lock()
            .unwrap()
            .insert(name.clone(), folder);
        specs.push(Spec {
            owner: name,
            path: Some(path),
            source: Some(source),
            inline: None,
            enabled,
            opts: None,
            needs: plugin.needs.clone(),
        });
        add_opts(lua, shared, specs.last_mut().expect("just added"), opts);
    }
}

/// Order specs so that what a plugin needs is set up first, otherwise keeping
/// the written order. A plugin whose needs cannot be met is switched off.
fn order_by_needs(specs: Vec<Spec>, shared: &Shared) -> Vec<Spec> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        Open,
        Done,
        Off,
    }
    fn visit(
        index: usize,
        specs: &[Spec],
        marks: &mut [Mark],
        order: &mut Vec<usize>,
        shared: &Shared,
    ) {
        marks[index] = Mark::Open;
        let spec = &specs[index];
        let mut usable = spec.enabled;
        for need in spec.needs.iter().filter(|_| spec.enabled) {
            let problem = match spec_index(specs, need) {
                None => Some("which is not enabled in init.lua"),
                Some(other) => {
                    if marks[other] == Mark::New {
                        visit(other, specs, marks, order, shared);
                    }
                    match marks[other] {
                        Mark::Open => Some("which needs it in turn"),
                        Mark::Off => Some("which is off"),
                        Mark::New | Mark::Done => None,
                    }
                }
            };
            if let Some(problem) = problem {
                shared.diagnostic(
                    Some(&spec.owner),
                    format!("not loaded: it needs '{need}', {problem}"),
                );
                usable = false;
            }
        }
        marks[index] = if usable { Mark::Done } else { Mark::Off };
        order.push(index);
    }
    let mut marks = vec![Mark::New; specs.len()];
    let mut order = Vec::with_capacity(specs.len());
    for index in 0..specs.len() {
        if marks[index] == Mark::New {
            visit(index, &specs, &mut marks, &mut order, shared);
        }
    }
    let mut slots: Vec<Option<Spec>> = specs.into_iter().map(Some).collect();
    order
        .into_iter()
        .map(|index| {
            let mut spec = slots[index].take().expect("each spec is placed once");
            spec.enabled = marks[index] == Mark::Done;
            spec
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn process_import(
    lua: &Lua,
    import: &str,
    base_dir: &Path,
    init_env: &Table,
    bundled: &Arc<BTreeMap<String, String>>,
    shared: &Shared,
    specs: &mut Vec<Spec>,
    depth: usize,
    visited: &mut BTreeSet<String>,
) {
    let (key, source, name, dir) = if let Some(text) = bundled.get(import) {
        (
            format!("bundled:{import}"),
            text.clone(),
            import.to_string(),
            base_dir.to_path_buf(),
        )
    } else {
        let candidate = absolute_path(&if Path::new(import).is_absolute() {
            PathBuf::from(import)
        } else {
            base_dir.join(import)
        });
        // `{ import = "plugins" }` resolves `plugins.lua` when no
        // exact file exists.
        let read_exact = std::fs::read_to_string(&candidate);
        let (candidate, text) = match read_exact {
            Ok(text) => (candidate, text),
            Err(err) => {
                let with_extension = candidate.with_extension("lua");
                let fallback = if with_extension != candidate {
                    std::fs::read_to_string(&with_extension)
                        .ok()
                        .map(|text| (with_extension, text))
                } else {
                    None
                };
                match fallback {
                    Some(resolved) => resolved,
                    None => {
                        shared.diagnostic(
                            Some(INIT_OWNER),
                            format!("cannot import extension specs from '{import}': {err}"),
                        );
                        return;
                    }
                }
            }
        };
        let resolved = std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
        (
            candidate.display().to_string(),
            text,
            format!("@{}", resolved.display()),
            candidate
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| base_dir.to_path_buf()),
        )
    };
    if !visited.insert(key) {
        shared.diagnostic(
            Some(INIT_OWNER),
            format!("cyclic extension spec import '{import}' skipped"),
        );
        return;
    }
    match lua
        .load(&source)
        .set_name(name)
        .set_environment(init_env.clone())
        .call::<Value>(())
    {
        Ok(value) => process_spec_value(
            lua,
            &value,
            &dir,
            init_env,
            bundled,
            shared,
            specs,
            depth + 1,
            visited,
        ),
        Err(err) => shared.diagnostic(
            Some(INIT_OWNER),
            format!("importing extension specs from '{import}' failed: {err}"),
        ),
    }
}

// ---------------------------------------------------------------------------
// The VM owner.
// ---------------------------------------------------------------------------

pub struct LuaHostOwner {
    lua: Lua,
    shared: Arc<Shared>,
    generation: Generation,
}

impl LuaHostOwner {
    pub fn new() -> LuaHostOwner {
        LuaHostOwner {
            lua: new_lua_vm(),
            shared: Arc::new(Shared::new()),
            generation: 1,
        }
    }

    /// Host with only the Lua VM and registry (no plugins loaded);
    /// [`load`] is the normal constructor.
    fn with_shared(lua: Lua, shared: Arc<Shared>) -> LuaHostOwner {
        LuaHostOwner {
            lua,
            shared,
            generation: 1,
        }
    }

    pub fn generation(&self) -> Generation {
        self.generation
    }
}

impl Default for LuaHostOwner {
    fn default() -> LuaHostOwner {
        LuaHostOwner::new()
    }
}

impl VmOwner for LuaHostOwner {
    fn invoke(&mut self, req: InvokeRequest) -> Pending<'static, ResultOf<JsonValue>> {
        let owner = req.owner.clone();
        let export = req.export.clone();
        if req.generation != self.generation {
            return Box::pin(async move { Err(Fault::Cancelled) });
        }
        let clock = match req.kind {
            CallbackKind::Timer => Some(&self.shared.timers),
            CallbackKind::UiTimer => Some(&self.shared.ui_timers),
            _ => None,
        };
        let stored = if let Some(timers) = clock {
            // Taken as it starts, so the callback may arm the same key again.
            let id = req.args.first().and_then(JsonValue::as_u64);
            let mut timers = timers.lock().unwrap();
            let slot = (owner.clone(), export.clone());
            if timers.callbacks.get(&slot).map(|(id, _)| *id) != id {
                return Box::pin(async { Ok(JsonValue::Null) });
            }
            timers.callbacks.remove(&slot).map(|(_, callback)| callback)
        } else if req.kind == CallbackKind::Process {
            let processes = self.shared.processes.lock().unwrap();
            let entry = processes.get(&(owner.clone(), export.clone()));
            let name = req.args.first().and_then(JsonValue::as_str);
            entry
                .zip(name)
                .and_then(|(entry, name)| entry.callbacks.get(name).cloned())
        } else if req.kind == CallbackKind::Pick {
            let name = req.args.first().and_then(JsonValue::as_str);
            let picks = self.shared.picks.lock().unwrap();
            name.and_then(|name| picks.function(&export, name))
        } else {
            let stored = match req.kind {
                CallbackKind::Export => &self.shared.exports,
                _ => &self.shared.callbacks,
            };
            let key = (owner.clone(), export.clone());
            stored.lock().unwrap().get(&key).cloned()
        };
        let lua = self.lua.clone();
        let shared = self.shared.clone();
        let kind = req.kind.clone();
        Box::pin(async move {
            let Some(stored) = stored else {
                let what = match kind {
                    CallbackKind::Export => "export",
                    _ => "callback",
                };
                return Err(Fault::extension(
                    owner,
                    format!("no {what} '{export}' is registered for this owner"),
                ));
            };
            let Value::Function(func) = stored else {
                return lua_to_json(&stored).map_err(|err| Fault::extension(owner, err));
            };
            let mut args = Vec::new();
            let passed = match kind {
                CallbackKind::Timer | CallbackKind::UiTimer => &[][..],
                CallbackKind::Process | CallbackKind::Pick => &req.args[1..],
                _ => &req.args[..],
            };
            for arg in passed {
                args.push(
                    json_to_lua(&lua, arg)
                        .map_err(|err| Fault::extension(owner.clone(), err.to_string()))?,
                );
            }
            let services = Arc::new(req.services.clone());
            let result = call_lua_services(&lua, &shared, services, &func, args).await;
            let value = result.map_err(|message| Fault::extension(owner.clone(), message))?;
            let mut json =
                lua_to_json(&value).map_err(|err| Fault::extension(owner.clone(), err))?;
            // An empty table returned where a list is expected is an
            // empty list (Lua cannot distinguish the two empty forms
            // unless the plugin marks it with `mote.json.array()`).
            if matches!(kind, CallbackKind::ContextSelect | CallbackKind::StoreList) {
                json = json_as_array(json);
            }
            maybe_spawn_drain(&shared);
            Ok(json)
        })
    }

    fn cancel(&mut self, generation: Generation, _cancel: CancelToken) {
        self.generation = generation;
    }
}

/// Runs one Lua function on a fresh thread with `services` registered
/// under that thread for the duration of the call.
async fn call_lua_services(
    lua: &Lua,
    shared: &Arc<Shared>,
    services: Arc<HostServices>,
    func: &Function,
    args: Vec<Value>,
) -> Result<Value, String> {
    let call = LuaCall::start(lua, func, args, |key| {
        shared
            .services
            .lock()
            .unwrap()
            .insert(key, services.clone());
        ServicesGuard {
            shared: shared.clone(),
            key,
            services: services.clone(),
        }
    });
    let (call, _guard) = call.map_err(|err| err.to_string())?;
    call.await.map_err(|err| err.to_string())
}

/// A Lua call that ends when it is dropped. What it holds, such as its turn
/// at a database, would otherwise stay held until Lua collects garbage.
struct LuaCall {
    lua: Lua,
    /// The thread that `current_thread` gives inside the call.
    _thread: mlua::Thread,
    running: Option<mlua::function::AsyncCallFuture<Value>>,
}

impl LuaCall {
    /// `enter` gets the key of the call's thread before `func` runs.
    fn start<T>(
        lua: &Lua,
        func: &Function,
        args: Vec<Value>,
        enter: impl FnOnce(usize) -> T,
    ) -> mlua::Result<(Self, T)> {
        // mlua closes only the threads it makes itself, in `call_async`, and
        // files each under the thread that asked for it. So ask from a thread
        // of this call's own.
        let started = Arc::new(Mutex::new(None));
        let (func, slot) = (func.clone(), started.clone());
        let thread = lua.create_thread(lua.create_function(move |_, args: MultiValue| {
            *slot.lock().unwrap() = Some(func.call_async::<Value>(args));
            Ok(())
        })?)?;
        thread.resume::<()>(MultiValue::from_vec(args))?;
        let entered = enter(thread.to_pointer() as usize);
        let running = started.lock().unwrap().take();
        let call = Self {
            lua: lua.clone(),
            _thread: thread,
            running,
        };
        Ok((call, entered))
    }
}

impl Future for LuaCall {
    type Output = mlua::Result<Value>;

    fn poll(mut self: std::pin::Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Self::Output> {
        match &mut self.running {
            Some(running) => std::pin::Pin::new(running).poll(cx),
            None => Poll::Pending,
        }
    }
}

impl Drop for LuaCall {
    fn drop(&mut self) {
        // mlua closes the thread only if no other thread is in Lua just now.
        // Inside a Lua function that is certain.
        let mut running = self.running.take();
        let end = self.lua.create_function_mut(move |_, ()| {
            running.take();
            Ok(())
        });
        if let Ok(end) = end {
            let _ = end.call::<()>(());
        }
    }
}

// ---------------------------------------------------------------------------
// Loading: resolve specs first, then run each enabled setup once on a
// thread (so a setup awaiting a host operation suspends cleanly), commit
// successful registrations transactionally, resolve exclusive roles,
// and hand the single VM to the owner task.
// ---------------------------------------------------------------------------

/// Load the extension host from `bundled` (owner, source) registry
/// entries plus the optional `init.lua` at `init`.
///
/// The returned [`Loaded`] owns the live `HostHandle`; dropping it (and
/// the last handle clone) closes the owner channel. Reload/session
/// switch is a fresh `load` — callers must reject it while a turn is
/// active (the session layer's guard), then bump the old generation so
/// outstanding callbacks are cancelled and late results discarded.
pub async fn load(init: Option<&Path>, bundled: Vec<(String, String)>) -> ResultOf<Loaded> {
    load_inner(init, bundled, None, None, None).await
}

/// [`load`] with an explicit home directory, which `mote.env.home` gives
/// every owner. Offline tests and embedding hosts inject fixture homes so
/// nothing reads the real `$HOME`. `home: None` means no home directory,
/// unlike [`load`] which resolves the real home.
pub async fn load_with_home(
    init: Option<&Path>,
    bundled: Vec<(String, String)>,
    home: Option<PathBuf>,
) -> ResultOf<Loaded> {
    load_inner(init, bundled, Some(home), None, None).await
}

/// [`load_with_home`] with the directory `mote.settings` writes under.
/// Without one, settings read as their defaults and cannot be saved.
pub async fn load_with_settings(
    init: Option<&Path>,
    bundled: Vec<(String, String)>,
    home: Option<PathBuf>,
    settings_root: Option<PathBuf>,
    plugin_paths: Option<PluginPaths>,
) -> ResultOf<Loaded> {
    load_inner(init, bundled, Some(home), settings_root, plugin_paths).await
}

/// The plugin repositories `init` names, and what is wrong with its entries.
/// Runs `init.lua` but sets up no plugin.
pub async fn plugin_repos(
    init: &Path,
    bundled: Vec<(String, String)>,
    plugin_paths: PluginPaths,
) -> ResultOf<(Vec<Repo>, Vec<Diagnostic>)> {
    let vm = LoadVm::new(&bundled, None, Some(plugin_paths))?;
    vm.resolve_specs(Some(init), &bundled, None);
    let repos = vm.shared.repos.lock().unwrap().clone();
    let diagnostics = vm.shared.diagnostics.lock().unwrap().clone();
    Ok((repos, diagnostics))
}

fn is_embedded_module(owner: &str) -> bool {
    assets::embedded_modules().any(|module| module.owner == owner)
}

/// A fresh VM ready to read `init.lua`.
struct LoadVm {
    lua: Lua,
    shared: Arc<Shared>,
    bundled_map: Arc<BTreeMap<String, String>>,
    services: Arc<HostServices>,
    main_key: usize,
}

impl LoadVm {
    fn new(
        bundled: &[(String, String)],
        settings_root: Option<PathBuf>,
        plugin_paths: Option<PluginPaths>,
    ) -> ResultOf<LoadVm> {
        let lua = new_lua_vm();
        let shared = Arc::new(Shared {
            settings_root,
            plugin_paths,
            ..Shared::new()
        });
        let main_key = lua.current_thread().to_pointer() as usize;
        let _ = shared.main_key.set(main_key);
        let services = Arc::new(HostServices::new(
            1,
            CancelToken::new(),
            Arc::new(CharEstimator),
        ));
        shared
            .services
            .lock()
            .unwrap()
            .insert(main_key, services.clone());
        let mut bundled_map: BTreeMap<String, String> = bundled.iter().cloned().collect();
        // Public modules are there whichever components are loaded.
        for module in assets::embedded_modules() {
            bundled_map
                .entry(module.owner.to_string())
                .or_insert_with(|| module.embedded.to_string());
        }
        let bundled_map = Arc::new(bundled_map);
        install_mote_searcher(&lua, bundled_map.clone(), shared.clone()).map_err(|err| {
            Fault::extension(
                INIT_OWNER,
                format!("installing module searchers failed: {err}"),
            )
        })?;
        Ok(LoadVm {
            lua,
            shared,
            bundled_map,
            services,
            main_key,
        })
    }

    /// Embedded extensions plus what `init.lua` adds, in setup order.
    fn resolve_specs(
        &self,
        init: Option<&Path>,
        bundled: &[(String, String)],
        install_home: Option<Option<PathBuf>>,
    ) -> Vec<Spec> {
        let LoadVm {
            lua,
            shared,
            bundled_map,
            ..
        } = self;
        let mut specs: Vec<Spec> = Vec::new();
        for (owner, source) in bundled {
            if is_embedded_module(owner) {
                continue;
            }
            if spec_index(&specs, owner).is_none() {
                specs.push(Spec {
                    owner: owner.clone(),
                    path: None,
                    source: Some(source.clone()),
                    inline: None,
                    enabled: true,
                    opts: None,
                    needs: Vec::new(),
                });
            }
        }

        // --- init.lua: inline registrations + declarative specs ---
        if let Some(init_path) = init {
            let resolved_init = absolute_path(init_path);
            let base_dir = resolved_init
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."));
            match std::fs::read_to_string(init_path) {
                Ok(source) => {
                    let init_ctx = PluginCtx::new(INIT_OWNER, shared.clone(), true, UiRank::Inline);
                    let env_result = make_env(lua, &init_ctx, install_home.clone());
                    match env_result {
                        Ok(env) => {
                            let chunk = lua
                                .load(&source)
                                .set_name(format!("@{}", resolved_init.display()))
                                .set_environment(env.clone());
                            match chunk.call::<Value>(()) {
                                Ok(returned) => {
                                    let mut visited = BTreeSet::new();
                                    process_spec_value(
                                        lua,
                                        &returned,
                                        &base_dir,
                                        &env,
                                        bundled_map,
                                        shared,
                                        &mut specs,
                                        0,
                                        &mut visited,
                                    );
                                    init_ctx.commit();
                                }
                                Err(err) => {
                                    shared.diagnostic(
                                        Some(INIT_OWNER),
                                        format!("init.lua failed: {err}"),
                                    );
                                }
                            }
                        }
                        Err(err) => {
                            shared.diagnostic(
                                Some(INIT_OWNER),
                                format!("creating init environment failed: {err}"),
                            );
                        }
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    // No init file is a normal quiet default: bundled set only.
                }
                Err(err) => {
                    shared.diagnostic(None, format!("cannot read {}: {err}", init_path.display()));
                }
            }
        }
        specs.retain(|spec| {
            let reserved = spec.owner == NATIVE_OWNER;
            if reserved {
                let message = format!("init.lua: the plugin name '{NATIVE_OWNER}' is reserved");
                shared.diagnostic(None, message);
            }
            !reserved
        });
        order_by_needs(specs, shared)
    }
}

async fn load_inner(
    init: Option<&Path>,
    bundled: Vec<(String, String)>,
    install_home: Option<Option<PathBuf>>,
    settings_root: Option<PathBuf>,
    plugin_paths: Option<PluginPaths>,
) -> ResultOf<Loaded> {
    let vm = LoadVm::new(&bundled, settings_root, plugin_paths)?;
    let specs = vm.resolve_specs(init, &bundled, install_home.clone());
    let LoadVm {
        lua,
        shared,
        bundled_map,
        services: load_services,
        main_key,
    } = vm;
    let bundled_names: BTreeSet<String> = bundled
        .iter()
        .filter(|(owner, _)| !is_embedded_module(owner))
        .map(|(owner, _)| owner.clone())
        .collect();

    // --- setup phase: each enabled spec exactly once, transactional ---
    let mut failed: BTreeSet<String> = BTreeSet::new();
    for spec in &specs {
        if spec.owner == crate::contracts::MODEL_OWNER {
            shared.diagnostic(Some(&spec.owner), "reserved model selection namespace");
            continue;
        }
        if spec.owner == crate::contracts::EFFORT_OWNER {
            shared.diagnostic(Some(&spec.owner), "reserved effort namespace");
            continue;
        }
        if !spec.enabled {
            continue;
        }
        if let Some(need) = spec.needs.iter().find(|need| failed.contains(*need)) {
            shared.diagnostic(
                Some(&spec.owner),
                format!("not loaded: it needs '{need}', which failed to load"),
            );
            failed.insert(spec.owner.clone());
            continue;
        }
        let ui_rank = if spec.inline.is_none() && bundled_map.contains_key(&spec.owner) {
            UiRank::Bundled
        } else {
            UiRank::Plugin
        };
        let ctx = PluginCtx::new(&spec.owner, shared.clone(), spec.inline.is_some(), ui_rank);
        let result: Result<(), String> = async {
            let (setup_fn, returned) = if let Some((func, inline_env)) = &spec.inline {
                let mote_table = make_mote_table(&lua, &ctx, install_home.clone())
                    .map_err(|err| err.to_string())?;
                inline_env
                    .raw_set("mote", mote_table)
                    .map_err(|err| err.to_string())?;
                (Some(func.clone()), Value::Nil)
            } else {
                let source = spec.source.clone().unwrap_or_default();
                let env =
                    make_env(&lua, &ctx, install_home.clone()).map_err(|err| err.to_string())?;
                let chunk_name = spec
                    .path
                    .as_ref()
                    .map(|path| format!("@{}", path.display()))
                    .unwrap_or_else(|| format!("@{}", spec.owner));
                let chunk_fn = lua
                    .load(&source)
                    .set_name(chunk_name)
                    .set_environment(env)
                    .into_function()
                    .map_err(|err| err.to_string())?;
                let returned =
                    call_lua_services(&lua, &shared, load_services.clone(), &chunk_fn, Vec::new())
                        .await?;
                let setup_fn = match &returned {
                    Value::Function(func) => Some(func.clone()),
                    Value::Table(table) => table
                        .get::<Option<Function>>("setup")
                        .ok()
                        .flatten()
                        .or_else(|| table.get::<Option<Function>>("register").ok().flatten()),
                    _ => None,
                };
                (setup_fn, returned)
            };
            let _ = returned;
            if let Some(setup_fn) = setup_fn {
                let opts = match &spec.opts {
                    Some(opts) => opts.clone(),
                    None => Value::Table(lua.create_table().map_err(|err| err.to_string())?),
                };
                call_lua_services(&lua, &shared, load_services.clone(), &setup_fn, vec![opts])
                    .await?;
            }
            Ok(())
        }
        .await;
        match result {
            Ok(()) => ctx.commit(),
            Err(message) => {
                shared.diagnostic(Some(&spec.owner), message);
                shared.timers.lock().unwrap().forget(&spec.owner);
                shared.ui_timers.lock().unwrap().forget(&spec.owner);
                failed.insert(spec.owner.clone());
            }
        }
    }

    shared.services.lock().unwrap().remove(&main_key);

    // --- resolve exclusive roles (checks/listeners already committed) ---
    let mut selected_roles: BTreeMap<String, String> = BTreeMap::new();
    {
        let candidates = shared.candidates.lock().unwrap().clone();
        let explicit = shared.explicit.lock().unwrap().clone();
        let mut roles: Vec<String> = vec![
            ROLE_CONTEXT_MANAGER.to_string(),
            ROLE_SESSION_STORE.to_string(),
            ROLE_PROMPT_BUILDER.to_string(),
            ROLE_COMPOSER_EDITOR.to_string(),
            ROLE_AUTOCOMPLETE_RANKER.to_string(),
        ];
        for role in candidates.keys().chain(explicit.keys()) {
            if !roles.contains(role) {
                roles.push(role.clone());
            }
        }
        for role in roles {
            let role_candidates: Vec<String> = candidates
                .get(&role)
                .map(|set| set.iter().cloned().collect())
                .unwrap_or_default();
            // Bundled defaults are the baseline implementation, not
            // competitors: only user candidates compete against each
            // other (and a sole user candidate wins over the bundled
            // default automatically). The native Rust tools `read`,
            // `edit`, `write` and `shell` are the baseline for their
            // `tool.*` roles;
            // `write` and `shell` are baselines likewise; every
            // other tool name has no native baseline.
            let bundled_candidates: Vec<String> = role_candidates
                .iter()
                .filter(|owner| bundled_names.contains(*owner))
                .cloned()
                .collect();
            let user_candidates: Vec<String> = role_candidates
                .iter()
                .filter(|owner| !bundled_names.contains(*owner))
                .cloned()
                .collect();
            let retain_bundled = if bundled_candidates.len() == 1 {
                Some(bundled_candidates[0].clone())
            } else {
                None
            };
            if let Some(explicit_owner) = explicit.get(&role) {
                if role_candidates.iter().any(|owner| owner == explicit_owner) {
                    selected_roles.insert(role, explicit_owner.clone());
                } else {
                    // Reported even when nothing registered for the role
                    // at all; the built-in (if any) is retained, never a
                    // quietly substituted competitor.
                    shared.diagnostic(
                        None,
                        format!(
                            "role '{role}' explicitly selected '{explicit_owner}', but that owner did not register it"
                        ),
                    );
                    if let Some(bundled) = retain_bundled {
                        selected_roles.insert(role, bundled);
                    }
                }
                continue;
            }
            let builtin_present = !bundled_candidates.is_empty() || native_tool_role(&role);
            match resolve_role(None, &user_candidates, builtin_present) {
                RoleChoice::Selected(owner) | RoleChoice::SoleAuto(owner) => {
                    selected_roles.insert(role, owner);
                }
                RoleChoice::Ambiguous { owners, .. } => {
                    shared.diagnostic(
                        None,
                        format!(
                            "multiple extensions register role '{role}' ({}) with no selection; {}",
                            owners.join(", "),
                            match &retain_bundled {
                                Some(bundled) => {
                                    format!("keeping the built-in implementation ({bundled})")
                                }
                                None if native_tool_role(&role) => {
                                    "keeping the native built-in tool".to_string()
                                }
                                None => "activating none of them".to_string(),
                            }
                        ),
                    );
                    if let Some(bundled) = retain_bundled {
                        selected_roles.insert(role, bundled);
                    }
                }
                RoleChoice::None => {
                    if bundled_candidates.len() == 1 {
                        selected_roles.insert(role, bundled_candidates[0].clone());
                    } else if bundled_candidates.len() > 1 {
                        shared.diagnostic(
                            None,
                            format!(
                                "multiple bundled extensions register role '{role}' ({})",
                                bundled_candidates.join(", ")
                            ),
                        );
                    }
                }
                RoleChoice::MissingExplicit { .. } => {
                    unreachable!("explicit selection handled above; no explicit owner here")
                }
            }
        }
    }

    let diagnostics = shared.diagnostics.lock().unwrap().clone();
    let checks = shared.checks.lock().unwrap().clone();
    let contribution_owners = shared.contributor_owners.lock().unwrap().clone();
    let contribution_exports = shared.contribution_exports.lock().unwrap().clone();
    let owners: Vec<String> = shared
        .committed_owners
        .lock()
        .unwrap()
        .iter()
        .cloned()
        .collect();

    let tool_checks = shared.tool_checks.lock().unwrap().clone();
    let tool_filters = shared.tool_filters.lock().unwrap().clone();
    let reply_filters = shared.reply_filters.lock().unwrap().clone();
    let tool_defs = shared.tool_defs.lock().unwrap().clone();

    let owner = LuaHostOwner::with_shared(lua, shared.clone());
    let handle = spawn_owner(owner);
    // `Shared` (reachable from the VM closures) holds only a Weak to
    // the handle; `Loaded` keeps the strong guard. Dropping `Loaded`
    // therefore drops the last strong sender owned here and the owner
    // task can exit — no permanent self-cycle.
    let handle_guard = Arc::new(handle.clone());
    *shared.handle.lock().unwrap() = Some(Arc::downgrade(&handle_guard));
    maybe_spawn_drain(&shared);
    start_timers(&shared);

    Ok(Loaded {
        host: handle,
        diagnostics,
        contribution_owners,
        selected_roles,
        checks,
        contribution_exports,
        owners,
        tool_checks,
        tool_filters,
        reply_filters,
        tool_defs,
        shared,
        _handle_guard: handle_guard,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{Appender, DirectModel, HistoryView, Outcome, Pos, Status, Tools};
    use tokio::sync::{Barrier, oneshot};

    // ---- deterministic offline fakes (scripted services only) ----

    #[tokio::test]
    async fn lua_api_uses_canonical_locations_only() {
        let dir = tempfile::tempdir().unwrap();
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"
mote.register_export("api_probe", {
    check = function()
        local function has(value) return type(value) == "function" end
        assert(has(mote.on) and has(mote.emit))
        local removed_root = {
            "record_extension", "request_refresh", "array", "estimate", "estimate_message",
            "get", "exports", "owners", "use", "provide", "subscribe", "publish", "theme",
            "check", "completion_check", "check_tool", "tool_check", "tool_filter", "contribute",
            "register_prompt", "registerCommand", "register_composer_editor",
            "autocomplete_contributor", "contribute_autocomplete", "autocomplete_filter",
            "autocomplete_ranker", "set_autocomplete_ranker",
        }
        for _, name in ipairs(removed_root) do assert(mote[name] == nil, name) end
        local removed_ui = { "composer", "messages", "tools", "tool_detail", "tool_group", "startup", "status", "picker", "markdown" }
        for _, name in ipairs(removed_ui) do assert(mote.ui[name] == nil, "ui." .. name) end
        return has(mote.history.record_extension)
           and has(mote.ui.request_refresh) and has(mote.ui.set_theme) and has(mote.timers.after)
           and has(mote.errors.of) and has(mote.autocomplete.refresh)
           and has(mote.json.array)
           and has(mote.tokens.estimate) and has(mote.tokens.estimate_message)
           and mote.discovery.discover == nil and has(mote.discovery.project_dirs)
           and has(mote.discovery.list_skills)
           and has(mote.env.home) and has(mote.env.cwd) and has(mote.fs.read_text)
           and has(mote.fs.list)
           and has(mote.register_export)
           and has(mote.extensions.get) and has(mote.extensions.exports)
           and has(mote.extensions.providers)
           and has(mote.extensions.owners) and has(mote.extensions.use)
           and has(mote.register_ui_composer) and has(mote.register_ui_messages)
           and has(mote.register_ui_tools) and has(mote.register_ui_tool_detail)
           and has(mote.register_tool_detail)
           and has(mote.register_ui_tool_group) and has(mote.register_ui_startup)
           and has(mote.register_ui_status) and has(mote.register_ui_picker)
           and has(mote.register_ui_markdown) and has(mote.register_ui_transcript)
           and has(mote.register_check) and has(mote.register_tool_check)
           and has(mote.register_command) and has(mote.register_editor)
           and has(mote.register_autocomplete_contributor)
           and has(mote.register_autocomplete_filter)
           and has(mote.register_autocomplete_ranker)
           and has(mote.register_tool_filter) and has(mote.register_reply_filter)
           and has(mote.register_prompt_contributor)
           and has(mote.register_prompt_builder)
           and mote.record_extension == nil and mote.request_refresh == nil
           and mote.array == nil and mote.estimate == nil
           and mote.get == nil and mote.exports == nil and mote.owners == nil
           and mote.use == nil and mote.provide == nil and mote.subscribe == nil
           and mote.publish == nil and mote.ui.composer == nil
           and mote.ui.tool_detail == nil and mote.check == nil
           and mote.check_tool == nil and mote.tool_check == nil
           and mote.tool_filter == nil and mote.contribute == nil
           and mote.register_prompt == nil and mote.registerCommand == nil
           and mote.register_composer_editor == nil
           and mote.autocomplete_filter == nil and mote.autocomplete_ranker == nil
           and mote.set_autocomplete_ranker == nil and mote.context == nil
    end,
})
"#,
        );
        let loaded = load(Some(&init), Vec::new()).await.unwrap();
        let result = call_ok(
            &loaded,
            "init",
            "api_probe.check",
            CallbackKind::Export,
            Vec::new(),
        )
        .await;
        assert_eq!(result, json!(true));
    }

    struct FakeView {
        records: Vec<crate::contracts::Record>,
        barrier: Option<Arc<Barrier>>,
        entered: Option<Arc<Mutex<Option<oneshot::Sender<()>>>>>,
        release: Option<Arc<Mutex<Option<oneshot::Receiver<()>>>>>,
    }

    impl FakeView {
        fn new(records: Vec<crate::contracts::Record>) -> Arc<FakeView> {
            Arc::new(FakeView {
                records,
                barrier: None,
                entered: None,
                release: None,
            })
        }
        fn barrier_view(text: &str, barrier: Arc<Barrier>) -> Arc<FakeView> {
            Arc::new(FakeView {
                records: vec![user_record(1, text)],
                barrier: Some(barrier),
                entered: None,
                release: None,
            })
        }
        fn blocked_view(
            entered: Arc<Mutex<Option<oneshot::Sender<()>>>>,
            release: Arc<Mutex<Option<oneshot::Receiver<()>>>>,
        ) -> Arc<FakeView> {
            Arc::new(FakeView {
                records: vec![user_record(1, "late")],
                barrier: None,
                entered: Some(entered),
                release: Some(release),
            })
        }
    }

    fn user_record(pos: Pos, text: &str) -> crate::contracts::Record {
        crate::contracts::Record {
            pos,
            entry: Entry::User(text.to_string()),
        }
    }

    fn ext_record(
        pos: Pos,
        owner: &str,
        kind: &str,
        payload: JsonValue,
    ) -> crate::contracts::Record {
        crate::contracts::Record {
            pos,
            entry: Entry::Extension(ExtensionEntry {
                owner: owner.to_string(),
                kind: kind.to_string(),
                payload,
            }),
        }
    }

    impl HistoryView for FakeView {
        fn read(
            &self,
            first: Pos,
            last: Pos,
        ) -> Pending<'_, ResultOf<Vec<crate::contracts::Record>>> {
            let records = self
                .records
                .iter()
                .filter(|record| record.pos >= first && record.pos <= last)
                .cloned()
                .collect::<Vec<_>>();
            let barrier = self.barrier.clone();
            let entered = self.entered.clone();
            let release = self.release.clone();
            Box::pin(async move {
                if let Some(entered) = entered {
                    if let Some(sender) = entered.lock().unwrap().take() {
                        let _ = sender.send(());
                    }
                }
                if let Some(barrier) = barrier {
                    barrier.wait().await;
                }
                if let Some(release) = release {
                    let receiver = release.lock().unwrap().take();
                    if let Some(mut receiver) = receiver {
                        let _ = (&mut receiver).await;
                    }
                }
                Ok(records)
            })
        }
        fn bound(&self) -> Pos {
            self.records.last().map(|record| record.pos).unwrap_or(0)
        }
    }

    struct FakeAppender {
        entries: Arc<Mutex<Vec<Entry>>>,
        signal: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    }

    impl FakeAppender {
        fn new() -> (Arc<FakeAppender>, Arc<Mutex<Vec<Entry>>>) {
            let entries = Arc::new(Mutex::new(Vec::new()));
            (
                Arc::new(FakeAppender {
                    entries: entries.clone(),
                    signal: Arc::new(Mutex::new(None)),
                }),
                entries,
            )
        }
    }

    impl Appender for FakeAppender {
        fn append(&self, entry: Entry) -> Pending<'_, ResultOf<Pos>> {
            let mut entries = self.entries.lock().unwrap();
            entries.push(entry);
            let pos = entries.len() as u64;
            if let Some(sender) = self.signal.lock().unwrap().take() {
                let _ = sender.send(());
            }
            Box::pin(async move { Ok(pos) })
        }
    }

    struct FakeDirect {
        seen: Arc<Mutex<Vec<(Option<String>, usize)>>>,
    }

    impl DirectModel for FakeDirect {
        fn request(
            &self,
            req: DirectRequest,
            _cancel: CancelToken,
        ) -> Pending<'_, ResultOf<crate::contracts::Reply>> {
            self.seen
                .lock()
                .unwrap()
                .push((req.model.clone(), req.input.len()));
            let text = format!(
                "model:{}:{}",
                req.model.as_deref().unwrap_or("default"),
                req.input.len()
            );
            Box::pin(async move {
                Ok(crate::contracts::Reply {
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

    struct NestedTools {
        host: Arc<Mutex<Option<HostHandle>>>,
        seen: Arc<Mutex<Vec<(String, String, Option<String>, Generation)>>>,
    }

    impl Tools for NestedTools {
        fn definitions(&self) -> Vec<Definition> {
            vec![Definition {
                availability: crate::contracts::Availability::Everywhere,
                name: "read".to_string(),
                schema: "{}".to_string(),
            }]
        }
        fn run(&self, _call: Call) -> Pending<'_, Outcome> {
            Box::pin(async move {
                Outcome {
                    children: Vec::new(),
                    images: Vec::new(),
                    id: String::new(),
                    status: Status::Failed,
                    content: "direct run unsupported".to_string(),
                }
            })
        }
        fn run_ctx(&self, call: Call, ctx: ToolContext) -> Pending<'_, Outcome> {
            self.seen.lock().unwrap().push((
                call.id.clone(),
                call.name.clone(),
                ctx.parent.clone(),
                ctx.generation,
            ));
            let host = self.host.lock().unwrap().clone();
            Box::pin(async move {
                let Some(host) = host else {
                    return Outcome {
                        children: Vec::new(),
                        images: Vec::new(),
                        id: call.id.clone(),
                        status: Status::Failed,
                        content: "no host".to_string(),
                    };
                };
                let args: JsonValue = serde_json::from_str(&call.args).unwrap_or(JsonValue::Null);
                let req = InvokeRequest::new(
                    host.generation(),
                    host.cancel_token(),
                    "reader",
                    "tool.read",
                    CallbackKind::Tool,
                    vec![json!({"id": call.id, "name": call.name, "args": args})],
                );
                match host.invoke(req).await {
                    Ok(value) => Outcome {
                        children: Vec::new(),
                        images: Vec::new(),
                        id: call.id.clone(),
                        status: Status::Succeeded,
                        content: value
                            .as_str()
                            .map(|text| text.to_string())
                            .unwrap_or_default(),
                    },
                    Err(fault) => Outcome {
                        children: Vec::new(),
                        images: Vec::new(),
                        id: call.id.clone(),
                        status: Status::Failed,
                        content: format!("{fault:?}"),
                    },
                }
            })
        }
    }

    fn bundled(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(owner, source)| (owner.to_string(), source.to_string()))
            .collect()
    }

    fn req(
        loaded: &Loaded,
        owner: &str,
        export: &str,
        kind: CallbackKind,
        args: Vec<JsonValue>,
    ) -> InvokeRequest {
        InvokeRequest::new(
            loaded.host.generation(),
            loaded.host.cancel_token(),
            owner,
            export,
            kind,
            args,
        )
    }

    async fn call_ok(
        loaded: &Loaded,
        owner: &str,
        export: &str,
        kind: CallbackKind,
        args: Vec<JsonValue>,
    ) -> JsonValue {
        loaded
            .host
            .invoke(req(loaded, owner, export, kind, args))
            .await
            .unwrap_or_else(|err| panic!("invoke {owner}.{export} failed: {err:?}"))
    }

    fn write_file(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, text).unwrap();
        path
    }

    // ---- mote.ui.set_look and mote.settings ----

    /// Run one export of the `probe` owner and return its value.
    async fn probe(loaded: &Loaded, name: &str, args: Vec<JsonValue>) -> JsonValue {
        let export = format!("probe.{name}");
        call_ok(loaded, "probe", &export, CallbackKind::Export, args).await
    }

    #[tokio::test]
    async fn set_look_accepts_ui_registrations_only() {
        let loaded = load(
            None,
            bundled(&[(
                "probe",
                r#"
mote.register_export("probe", {
    check = function()
        local refused = { { mote, "on" }, { mote.ui, "set_theme" }, { mote.extensions, "use" } }
        -- Deny by default: a new register_* function has to be added to
        -- REGISTRATIONS or named here as presentation.
        local presentation = { register_view = true, register_hidden_view = true, register_tool_detail = true, register_tool_display = true }
        for name, value in pairs(mote) do
            if type(value) == "function" and name:match("^register_")
                and not name:match("^register_ui_") and not presentation[name] then
                refused[#refused + 1] = { mote, name }
            end
        end
        local failures = {}
        mote.ui.set_look(function()
            for _, entry in ipairs(refused) do
                local ok, err = pcall(entry[1][entry[2]])
                if ok or not tostring(err):find("not allowed inside mote.ui.set_look", 1, true) then
                    failures[#failures + 1] = entry[2] .. ": " .. tostring(err)
                end
            end
            local ok, err = pcall(mote.ui.set_look, nil)
            if ok or not tostring(err):find("cannot be nested", 1, true) then
                failures[#failures + 1] = "nesting: " .. tostring(err)
            end
        end)
        -- Awaiting is an error, and the next call still works.
        local awaited = pcall(mote.ui.set_look, function() mote.history.read(1, 1) end)
        if awaited then failures[#failures + 1] = "awaited" end
        mote.ui.set_look(nil)
        local wrong, message = pcall(mote.ui.set_look, "codex")
        if wrong or not tostring(message):find("function or nil", 1, true) then
            failures[#failures + 1] = "type: " .. tostring(message)
        end
        return table.concat(failures, "; ") .. " refused=" .. tostring(#refused)
    end,
})
"#,
            )]),
        )
        .await
        .unwrap();
        assert_eq!(
            probe(&loaded, "check", vec![]).await,
            json!(format!(" refused={}", REGISTRATIONS.len()))
        );
    }

    /// Selection and the lists the session copies are settled at load, so a
    /// later registration of one of them would do nothing.
    #[tokio::test]
    async fn registrations_that_come_too_late_are_refused_whole() {
        let loaded = load(
            None,
            bundled(&[(
                "probe",
                r#"
mote.register_export("probe", {
    check = function()
        local late = { { mote.ui, "set_theme" }, { mote.extensions, "use" } }
        -- Deny by default: a new register_* function has to be setup only or
        -- named here as one that works at any time.
        local live = {
            register_export = true, register_view = true, register_hidden_view = true, register_action = true,
            register_tool_detail = true, register_tool_display = true,
            register_autocomplete_contributor = true, register_autocomplete_filter = true,
        }
        for name, value in pairs(mote) do
            if type(value) == "function" and name:match("^register_")
                and not name:match("^register_ui_") and not live[name] then
                late[#late + 1] = { mote, name }
            end
        end
        local failures = {}
        for _, entry in ipairs(late) do
            local ok, err = pcall(entry[1][entry[2]], { name = "late", execute = function() end, display = { label = "Late" } })
            if ok or not tostring(err):find(entry[2] .. " only works during setup", 1, true) then
                failures[#failures + 1] = entry[2] .. ": " .. tostring(err)
            end
        end
        return failures[1] and table.concat(failures, "; ") or #late
    end,
})
"#,
            )]),
        )
        .await
        .unwrap();
        let before = loaded.callbacks_of("probe");
        let settled = REGISTRATIONS
            .iter()
            .filter(|(_, _, when)| *when == When::Setup);
        assert_eq!(
            probe(&loaded, "check", vec![]).await,
            json!(settled.count())
        );
        assert_eq!(loaded.callbacks_of("probe"), before);
        assert_eq!(loaded.tool_display("late"), None);
        assert!(loaded.command_registrations().is_empty());
    }

    #[tokio::test]
    async fn live_registrations_from_a_callback_take_effect() {
        let loaded = load(
            None,
            bundled(&[(
                "probe",
                r#"
local heard = 0
mote.register_export("probe", {
    add = function()
        mote.on("ping", function() heard = heard + 1 end)
        mote.register_view("late", function() return "view" end)
        mote.register_action("late", function() return "action" end)
        mote.register_autocomplete_contributor("late", function() return { "one" } end)
        mote.register_autocomplete_filter(function(items) return items end)
        mote.register_export("late", function() return "export" end)
        mote.register_tool_display("late", { label = "Late" })
        mote.register_ui_status(function() return { "status" } end)
    end,
    heard = function() return heard end,
})
"#,
            )]),
        )
        .await
        .unwrap();
        let revision = loaded.ui_revision();
        probe(&loaded, "add", vec![]).await;
        loaded.dispatch_event("ping", json!({}), None).await;
        assert_eq!(probe(&loaded, "heard", vec![]).await, json!(1));
        let view = loaded.refresh_view("probe", "late", vec![], None).await;
        assert_eq!(view.unwrap().tree, json!("view"));
        let action = loaded.invoke_action("probe", "late", vec![], None).await;
        assert_eq!(action.unwrap(), json!("action"));
        assert_eq!(loaded.autocomplete_contributors().len(), 1);
        assert_eq!(loaded.autocomplete_filters().len(), 1);
        let export = call_ok(&loaded, "probe", "late", CallbackKind::Export, vec![]).await;
        assert_eq!(export, json!("export"));
        assert!(loaded.tool_display("late").is_some());
        assert!(loaded.ui_component("status").is_some());
        // The terminal reads its hooks again when this changes.
        assert!(loaded.ui_revision() > revision);
    }

    async fn shown(loaded: &Loaded, surface: &str) -> String {
        let Some(component) = loaded.ui_component(surface) else {
            return String::new();
        };
        let value = loaded
            .invoke_ui_component(&component, vec![], None)
            .await
            .unwrap();
        value.as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn a_look_swaps_as_a_unit_and_keeps_its_place() {
        let dir = tempfile::tempdir().unwrap();
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"return { "first", "probe", "later" }"#,
        );
        let loaded = load(
            Some(&init),
            bundled(&[
                (
                    "first",
                    r#"mote.register_ui_status(function() return "first" end)"#,
                ),
                (
                    "probe",
                    r#"
local function look(name)
    return function()
        mote.register_ui_status(function() return name end)
        mote.register_ui_picker(function() return name end)
        mote.register_view({ id = name, area = "footer", render = function() return { lines = {} } end })
    end
end
mote.register_ui_composer(function() return "direct" end)
mote.register_ui_startup(function() return "direct" end)
mote.ui.set_look(look("one"))
mote.register_export("probe", {
    use = function(name)
        if name == "none" then
            mote.ui.set_look(nil)
        elseif name == "broken" then
            return (pcall(mote.ui.set_look, function()
                mote.register_ui_status(function() return "broken" end)
                error("no")
            end))
        elseif name == "composer" then
            mote.ui.set_look(function()
                mote.register_ui_composer(function() return "composer" end)
            end)
        else
            mote.ui.set_look(look(name))
        end
        return true
    end,
})
"#,
                ),
                (
                    "later",
                    r#"mote.register_ui_picker(function() return "later" end)"#,
                ),
            ]),
        )
        .await
        .unwrap();
        /// status, picker, composer, startup, view ids
        async fn state(loaded: &Loaded) -> [String; 5] {
            let views: Vec<String> = loaded
                .view_registrations()
                .iter()
                .map(|view| view.view_id.clone())
                .collect();
            [
                shown(loaded, "status").await,
                shown(loaded, "picker").await,
                shown(loaded, "composer").await,
                shown(loaded, "startup").await,
                views.join(","),
            ]
        }
        let one = ["one", "later", "direct", "direct", "one"];
        assert_eq!(state(&loaded).await, one);

        let revision = loaded.ui_revision();
        probe(&loaded, "use", vec![json!("two")]).await;
        assert!(loaded.ui_revision() > revision);
        assert_eq!(
            state(&loaded).await,
            ["two", "later", "direct", "direct", "two"]
        );

        // The look beats this owner's own setup registration while it lasts.
        probe(&loaded, "use", vec![json!("composer")]).await;
        assert_eq!(
            state(&loaded).await,
            ["first", "later", "composer", "direct", ""]
        );

        probe(&loaded, "use", vec![json!("one")]).await;
        assert_eq!(state(&loaded).await, one);
        assert_eq!(
            probe(&loaded, "use", vec![json!("broken")]).await,
            json!(false)
        );
        assert_eq!(state(&loaded).await, one);

        probe(&loaded, "use", vec![json!("none")]).await;
        assert_eq!(
            state(&loaded).await,
            ["first", "later", "direct", "direct", ""]
        );
    }

    #[tokio::test]
    async fn a_failed_setup_leaves_no_look_behind() {
        let loaded = load(
            None,
            bundled(&[(
                "probe",
                r#"
mote.ui.set_look(function() mote.register_ui_status(function() return "x" end) end)
error("setup fails")
"#,
            )]),
        )
        .await
        .unwrap();
        assert!(loaded.ui_component("status").is_none());
    }

    const SETTINGS_PROBE: &str = r#"
mote.register_export("probe", {
    get = function(key) return mote.settings.get(key, "default") end,
    delete = function(key) return (mote.settings.set(key, nil)) end,
    set = function(key, value)
        local ok, err = mote.settings.set(key, value)
        return { ok = ok or false, err = err or "" }
    end,
    bad = function()
        return {
            (pcall(mote.settings.get, "")),
            (pcall(mote.settings.set, string.rep("k", 257), 1)),
            (pcall(mote.settings.set, "f", function() end)),
        }
    end,
})
"#;

    async fn settings_host(owner: &str, root: Option<&Path>) -> Loaded {
        load_with_settings(
            None,
            bundled(&[(owner, SETTINGS_PROBE)]),
            None,
            root.map(Path::to_path_buf),
            None,
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn settings_are_kept_between_loads_and_apart_by_owner() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = settings_host("probe", Some(dir.path())).await;
        assert_eq!(
            probe(&loaded, "get", vec![json!("look")]).await,
            json!("default")
        );
        let value = json!({ "name": "codex", "n": 2, "list": [1, 2] });
        assert_eq!(
            probe(&loaded, "set", vec![json!("look"), value.clone()]).await,
            json!({ "ok": true, "err": "" })
        );
        assert_eq!(probe(&loaded, "get", vec![json!("look")]).await, value);
        assert_eq!(
            probe(&loaded, "bad", vec![]).await,
            json!([false, false, false])
        );

        let other = settings_host("other", Some(dir.path())).await;
        assert_eq!(
            call_ok(
                &other,
                "other",
                "probe.get",
                CallbackKind::Export,
                vec![json!("look")]
            )
            .await,
            json!("default")
        );

        let again = settings_host("probe", Some(dir.path())).await;
        assert_eq!(probe(&again, "get", vec![json!("look")]).await, value);
        probe(&again, "delete", vec![json!("look")]).await;
        assert_eq!(
            probe(&again, "get", vec![json!("look")]).await,
            json!("default")
        );
    }

    #[tokio::test]
    async fn settings_without_a_root_read_defaults_and_refuse_writes() {
        let loaded = settings_host("probe", None).await;
        assert_eq!(
            probe(&loaded, "get", vec![json!("look")]).await,
            json!("default")
        );
        let refused = probe(&loaded, "set", vec![json!("look"), json!("codex")]).await;
        assert_eq!(refused["ok"], json!(false));
        assert!(
            refused["err"]
                .as_str()
                .unwrap()
                .contains("no settings directory"),
            "{refused}"
        );
    }

    #[tokio::test]
    async fn a_malformed_settings_file_is_a_diagnostic_and_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = settings_host("probe", Some(dir.path())).await;
        probe(&loaded, "set", vec![json!("look"), json!("codex")]).await;
        let file = std::fs::read_dir(dir.path().join(settings::SETTINGS_DIR))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|ext| ext == "json"))
            .unwrap();
        std::fs::write(&file, "{ not json").unwrap();

        assert_eq!(
            probe(&loaded, "get", vec![json!("look")]).await,
            json!("default")
        );
        let refused = probe(&loaded, "set", vec![json!("look"), json!("quiet")]).await;
        assert_eq!(refused["ok"], json!(false));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ not json");
        let diagnostics: Vec<_> = loaded
            .live_diagnostics()
            .into_iter()
            .filter(|diagnostic| diagnostic.owner.as_deref() == Some("probe"))
            .collect();
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        let notices = loaded.take_notices();
        assert_eq!(notices.len(), 1);
        assert!(
            notices[0].text.starts_with("probe: "),
            "{}",
            notices[0].text
        );
    }

    #[tokio::test]
    async fn a_path_plugin_requires_its_own_folders_with_embedded_assets() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = dir.path().join("elsewhere/my-plugin");
        write_file(&plugin, "shared.lua", r#"return { name = "shared" }"#);
        for look in ["alpha", "beta"] {
            write_file(
                &plugin,
                &format!("{look}/init.lua"),
                r#"
local draw = require("./draw.lua")
assert(require("./draw.lua") == draw and package.loaded["./draw.lua"] == draw)
return { draw = draw, shared = require("../shared.lua") }
"#,
            );
            write_file(
                &plugin,
                &format!("{look}/draw.lua"),
                &format!(r#"return {{ name = "{look}" }}"#),
            );
        }
        write_file(
            &plugin,
            "broken/init.lua",
            r#"return require("./draw.lua")"#,
        );
        write_file(&plugin, "broken/draw.lua", r#"error({ code = 7 })"#);
        // As in standard Lua, a module gets its name and its file, so it can
        // find what lies next to it.
        write_file(
            &plugin,
            "data/init.lua",
            r#"
local name, file = ...
local entries = mote_fs.list(file:match("^(.*)/"))
return { name = name, entries = entries, none = mote_fs.list(file) == nil }
"#,
        );
        write_file(&plugin, "data/words/a.md", "");
        let entry = write_file(
            &plugin,
            "init.lua",
            r#"
local alpha, beta = require("./alpha/init.lua"), require("./beta/init.lua")
local ok, err = pcall(require, "./broken/init.lua")
getmetatable(_G).__index.mote_fs = mote.fs
local data = require("./data/init.lua")
mote.register_export("probe", {
    data = function() return data end,
    names = function()
        return { alpha.draw.name, beta.draw.name, alpha.shared == beta.shared, ok, err.code }
    end,
})
"#,
        );
        let owner = entry.display().to_string();
        let init = write_file(dir.path(), "init.lua", &format!("return {{ [[{owner}]] }}"));
        let embedded = assets::BundledSources::embedded_only().specs();
        let loaded = load(Some(&init), embedded).await.unwrap();
        let names = call_ok(&loaded, &owner, "probe.names", CallbackKind::Export, vec![]).await;
        assert_eq!(
            names,
            json!(["alpha", "beta", true, false, 7]),
            "{:?}",
            loaded.live_diagnostics()
        );
        let data = call_ok(&loaded, &owner, "probe.data", CallbackKind::Export, vec![]).await;
        let entry = |name: &str, folder: bool| json!({ "name": name, "folder": folder });
        assert_eq!(
            data,
            json!({
                "name": "./data/init.lua",
                "entries": [entry("init.lua", false), entry("words", true)],
                "none": true,
            })
        );
    }

    const COUNTER: &str = r#"
local count = 0
return {
    setup = function(opts)
        count = count + 1
        local current = opts.start or 0
        mote.register_export("counter", {
            setup_count = function() return count end,
            bump = function()
                current = current + 1
                return current
            end,
        })
    end,
}
"#;

    /// Load `init` against a local plugin repository. `manifest` lists the
    /// plugins; each file is `(path, source)`.
    async fn load_repo(manifest: &str, files: &[(&str, &str)], init: &str) -> Loaded {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        if !manifest.is_empty() {
            write_file(&repo, plugins::MANIFEST, manifest);
        }
        for (path, source) in files {
            let path = repo.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, source).unwrap();
        }
        let init = write_file(dir.path(), "init.lua", init);
        load(Some(&init), Vec::new()).await.unwrap()
    }

    fn messages(loaded: &Loaded) -> String {
        let lines: Vec<&str> = loaded
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.message.as_str())
            .collect();
        lines.join("\n")
    }

    const PAIR: &str = r#"{ "api": 1, "plugins": {
        "x.base": { "path": "base" },
        "x.top": { "path": "top", "needs": ["x.base"] }
    } }"#;
    const BASE: (&str, &str) = (
        "base/init.lua",
        r#"return { setup = function(opts)
            mote.register_export("name", { get = function() return opts.name or "base" end })
        end }"#,
    );
    const TOP: (&str, &str) = (
        "top/init.lua",
        r#"local own = require("./part.lua")
        return { setup = function()
            local base = mote.extensions.get("x.base", "name")
            local shared = require("x.base/shared.lua")
            mote.register_export("all", { get = function()
                return base.get() .. " " .. own .. " " .. shared
            end })
        end }"#,
    );

    #[tokio::test]
    async fn a_repository_sets_up_needed_plugins_first_and_shares_modules() {
        let loaded = load_repo(
            PAIR,
            &[
                BASE,
                TOP,
                ("top/part.lua", "return 'part'"),
                ("base/shared.lua", "return 'shared'"),
            ],
            r#"return { { dir = "repo", plugins = {
                "x.top", { "x.base", opts = { name = "renamed" } },
            } } }"#,
        )
        .await;
        assert_eq!(messages(&loaded), "");
        assert_eq!(
            call_ok(&loaded, "x.top", "all.get", CallbackKind::Export, vec![]).await,
            json!("renamed part shared")
        );
    }

    #[tokio::test]
    async fn unmet_needs_switch_a_plugin_off_and_name_the_cause() {
        let files = [BASE, TOP, ("top/part.lua", "return 1")];
        for (init, expected) in [
            (
                r#"return { { dir = "repo", plugins = { "x.top" } } }"#,
                "it needs 'x.base', which is not enabled in init.lua",
            ),
            (
                r#"return { { dir = "repo", plugins = {
                    { "x.base", enabled = false }, "x.top" } } }"#,
                "it needs 'x.base', which is off",
            ),
        ] {
            let loaded = load_repo(PAIR, &files, init).await;
            assert!(
                messages(&loaded).contains(expected),
                "{}",
                messages(&loaded)
            );
            assert!(!loaded.owners().contains(&"x.top".to_string()));
        }
        let failing = ("base/init.lua", "error('broken')");
        let all = r#"return { { dir = "repo", plugins = { "x.top", "x.base" } } }"#;
        let loaded = load_repo(PAIR, &[failing, TOP], all).await;
        assert!(messages(&loaded).contains("it needs 'x.base', which failed to load"));

        let cycle = r#"{ "api": 1, "plugins": {
            "x.base": { "path": "base", "needs": ["x.top"] },
            "x.top": { "path": "top", "needs": ["x.base"] } } }"#;
        let loaded = load_repo(cycle, &files, all).await;
        assert!(messages(&loaded).contains("which needs it in turn"));
        assert!(loaded.owners().iter().all(|owner| !owner.starts_with("x.")));
    }

    /// Files, folders and functions in `init.lua` need no manifest, no
    /// lockfile and no plugin manager.
    #[tokio::test]
    async fn local_plugins_work_without_the_plugin_manager() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("mine")).unwrap();
        let plugin = |name: &str| {
            format!(
                r#"return {{ setup = function(opts) mote.register_command("{name}", function() end) end }}"#
            )
        };
        write_file(dir.path(), "one.lua", &plugin("one"));
        write_file(&dir.path().join("mine"), "init.lua", &plugin("two"));
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"
mote.register_command("three", function() end)
return { "./one.lua", { "./mine", opts = {} },
    function() mote.register_command("four", function() end) end }"#,
        );
        let loaded = load(Some(&init), Vec::new()).await.unwrap();
        assert_eq!(messages(&loaded), "");
        let mut names: Vec<_> = loaded
            .command_registrations()
            .into_iter()
            .map(|c| c.name)
            .collect();
        names.sort();
        assert_eq!(names, ["four", "one", "three", "two"]);
    }

    #[tokio::test]
    async fn repository_mistakes_are_explained() {
        let one = &[BASE][..];
        let single = r#"{ "api": 1, "plugins": { "x.base": { "path": "base" } } }"#;
        for (manifest, init, expected) in [
            (
                PAIR,
                r#"return { { dir = "repo" } }"#,
                "list the ones you want",
            ),
            (
                PAIR,
                r#"return { { dir = "repo", plugins = { "x.typo" } } }"#,
                "has no plugin 'x.typo'; it has: x.base, x.top",
            ),
            (
                r#"{ "api": 999, "plugins": {} }"#,
                r#"return { { dir = "repo", plugins = {} } }"#,
                "update Mote",
            ),
            (
                r#"{ "api": 1, "plugins": { "bundled.store": { "path": "base" } } }"#,
                r#"return { { dir = "repo" } }"#,
                "reserved for Mote",
            ),
            (
                single,
                r#"return { { dir = "gone" } }"#,
                "there is no folder",
            ),
            (
                single,
                r#"return { "owner/repo" }"#,
                "cannot use git plugins",
            ),
            (single, r#"return { { dir = "repo" } }"#, ""),
        ] {
            let loaded = load_repo(manifest, one, init).await;
            let found = messages(&loaded);
            assert!(found.contains(expected), "{init}: {found}");
            assert_eq!(expected.is_empty(), found.is_empty(), "{init}: {found}");
        }
    }

    #[tokio::test]
    async fn a_missing_git_plugin_never_blocks_loading() {
        let dir = tempfile::tempdir().unwrap();
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"return { "owner/repo", { "owner/pinned", tag = "v1", commit = "abcdef0" } }"#,
        );
        let paths = PluginPaths {
            checkouts: dir.path().join("plugins"),
            lockfile: dir.path().join(plugins::LOCKFILE),
        };
        let loaded = load_with_settings(Some(&init), Vec::new(), None, None, Some(paths.clone()))
            .await
            .unwrap();
        assert!(messages(&loaded).contains("github.com/owner/repo is not installed"));
        assert!(messages(&loaded).contains("use only one of branch, tag and commit"));
        let (repos, _) = plugin_repos(&init, Vec::new(), paths).await.unwrap();
        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0].name, "github.com/owner/repo");
    }

    /// A preset is a file of entries whose options may replace how a plugin
    /// draws, so functions must survive, also through an import.
    #[tokio::test]
    async fn options_keep_functions_and_imported_entries() {
        let plugin = r#"return { setup = function(opts)
            mote.register_export("row", { draw = function(n) return opts.render(n) .. opts.icon end })
        end }"#;
        let dir = tempfile::tempdir().unwrap();
        write_file(
            dir.path(),
            "look.lua",
            r#"return { { "imported", opts = {
                icon = "!", render = function(n) return "look " .. n end,
            } } }"#,
        );
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"local prefix = "init "
            return {
                { "direct", opts = { icon = "?", render = function(n) return prefix .. n end } },
                { import = "look.lua" },
            }"#,
        );
        let loaded = load(
            Some(&init),
            bundled(&[("direct", plugin), ("imported", plugin)]),
        )
        .await
        .unwrap();
        assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
        for (owner, expected) in [("direct", "init 7?"), ("imported", "look 7!")] {
            assert_eq!(
                call_ok(
                    &loaded,
                    owner,
                    "row.draw",
                    CallbackKind::Export,
                    vec![json!(7)]
                )
                .await,
                json!(expected)
            );
        }
    }

    #[tokio::test]
    async fn repeated_entries_merge_their_options() {
        let plugin = r#"return { setup = function(opts)
            mote.register_export("opts", { read = function() return opts end })
        end }"#;
        let dir = tempfile::tempdir().unwrap();
        write_file(dir.path(), "plugin.lua", plugin);
        write_file(
            dir.path(),
            "look.lua",
            r#"return { { "./plugin.lua", opts = { rows = 4, icons = { ok = "a", bad = "b" }, frames = { 1, 2, 3 } } } }"#,
        );
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"return {
                { import = "look.lua" },
                { "./plugin.lua", opts = { icons = { ok = "c" }, frames = { 9 } } },
                { "./plugin.lua", opts = function(opts) opts.rows = opts.rows + 1 end },
                { "./plugin.lua", opts = function() error("broken") end },
            }"#,
        );
        let loaded = load(Some(&init), Vec::new()).await.unwrap();
        assert!(messages(&loaded).contains("broken"));
        assert_eq!(loaded.diagnostics.len(), 1);
        let opts = call_ok(
            &loaded,
            "./plugin.lua",
            "opts.read",
            CallbackKind::Export,
            vec![],
        )
        .await;
        assert_eq!(
            opts,
            json!({ "rows": 5, "icons": { "ok": "c", "bad": "b" }, "frames": [9] })
        );
    }

    #[tokio::test]
    async fn options_disabled_and_unlisted_files() {
        let dir = tempfile::tempdir().unwrap();
        // An unlisted file sitting next to init must never load.
        write_file(
            dir.path(),
            "unlisted.lua",
            r#"return { setup = function() mote.register_export("x", { v = function() return 1 end }) end }"#,
        );
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"return {
                { "counter", opts = { start = 40 } },
                { "off-plugin", enabled = false },
            }"#,
        );
        let loaded = load(
            Some(&init),
            bundled(&[
                ("counter", COUNTER),
                (
                    "off-plugin",
                    r#"return { setup = function() mote.register_export("x", { v = function() return 2 end }) end }"#,
                ),
            ]),
        )
        .await
        .unwrap();
        // Options reach setup; bump works from the supplied start.
        assert_eq!(
            call_ok(
                &loaded,
                "counter",
                "counter.bump",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!(41)
        );
        // setup ran exactly once for this load.
        assert_eq!(
            call_ok(
                &loaded,
                "counter",
                "counter.setup_count",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!(1)
        );
        // Disabled owner never ran.
        assert!(
            loaded
                .host
                .invoke(req(
                    &loaded,
                    "off-plugin",
                    "x.v",
                    CallbackKind::Export,
                    vec![]
                ))
                .await
                .is_err()
        );
        // Unlisted file never loaded.
        assert!(
            loaded
                .host
                .invoke(req(
                    &loaded,
                    "unlisted.lua",
                    "x.v",
                    CallbackKind::Export,
                    vec![]
                ))
                .await
                .is_err()
        );
        assert!(!loaded.owners().contains(&"off-plugin".to_string()));
    }

    #[tokio::test]
    async fn inline_import_and_ordinary_require() {
        let dir = tempfile::tempdir().unwrap();
        write_file(
            dir.path(),
            "fmt.lua",
            r#"return { shout = function(s) return s .. "!" end }"#,
        );
        write_file(
            dir.path(),
            "helper.lua",
            r#"
local fmt = require("./fmt.lua")
return {
    setup = function(opts)
        mote.register_export("helper", {
            get = function() return fmt.shout(opts.msg) end,
        })
    end,
}
"#,
        );
        write_file(
            dir.path(),
            "specs.lua",
            r#"return { { "./helper.lua", opts = { msg = "hi" } } }"#,
        );
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"
mote.register_export("inline-top", { v = function() return "top" end })
return {
    { import = "specs.lua" },
    {
        name = "inline-entry-owner",
        setup = function(_opts)
            mote.register_export("inline-entry", { v = function() return "entry" end })
        end,
    },
}
"#,
        );
        let loaded = load(Some(&init), bundled(&[])).await.unwrap();
        assert_eq!(
            call_ok(
                &loaded,
                INIT_OWNER,
                "inline-top.v",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!("top")
        );
        assert_eq!(
            call_ok(
                &loaded,
                "inline-entry-owner",
                "inline-entry.v",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!("entry")
        );
        // Explicit import + ordinary require of a plain module works, and
        // the required module did not become a plugin itself.
        assert_eq!(
            call_ok(
                &loaded,
                "./helper.lua",
                "helper.get",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!("hi!")
        );
        assert!(
            loaded
                .host
                .invoke(req(
                    &loaded,
                    "./fmt.lua",
                    "shout",
                    CallbackKind::Export,
                    vec![json!("x")]
                ))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn standard_loader_honors_package_path_and_reports_missing_modules() {
        let dir = tempfile::tempdir().unwrap();
        write_file(
            dir.path(),
            "plainmod.lua",
            r#"return { value = "from-package-path" }"#,
        );
        let legacy_ext = ["l", "u", "a", "u"].concat();
        write_file(
            dir.path(),
            &format!("legacy.{legacy_ext}"),
            r#"return { value = "legacy-must-not-load" }"#,
        );
        let init_text = format!(
            r#"
package.path = "{}/?.lua"
package.cpath = ""
local plain = require("plainmod")
return {{
    {{ name = "loader-probe", setup = function()
        local _, missing_native = pcall(require, "mote_missing_native_module")
        local _, missing_path = pcall(require, "./missing.lua")
        local _, missing_source = pcall(require, "./legacy.lua")
        mote.register_export("probe", {{
            check = function()
                return {{
                    plain = plain.value,
                    missing_native = tostring(missing_native),
                    missing_path = tostring(missing_path),
                    missing_source = tostring(missing_source),
                    loadlib = type(package.loadlib),
                    searchers = #package.searchers,
                    debug_type = type(debug),
                }}
            end,
        }})
    end }},
}}
"#,
            dir.path().display()
        );
        let init = write_file(dir.path(), "init.lua", &init_text);
        let loaded = load(Some(&init), bundled(&[])).await.unwrap();
        let probe = call_ok(
            &loaded,
            "loader-probe",
            "probe.check",
            CallbackKind::Export,
            vec![],
        )
        .await;
        assert_eq!(probe["plain"], json!("from-package-path"));
        let missing_native = probe["missing_native"].as_str().unwrap();
        assert!(
            missing_native.contains("module 'mote_missing_native_module' not found"),
            "{missing_native}"
        );
        let missing_path = probe["missing_path"].as_str().unwrap();
        assert!(
            missing_path.contains("cannot require './missing.lua'"),
            "{missing_path}"
        );
        let missing_source = probe["missing_source"].as_str().unwrap();
        assert!(
            missing_source.contains("cannot require './legacy.lua'"),
            "{missing_source}"
        );
        assert!(
            !missing_source.contains("legacy-must-not-load"),
            "{missing_source}"
        );
        assert_eq!(probe["loadlib"], json!("function"));
        assert!(probe["searchers"].as_u64().unwrap() >= 5);
        assert_eq!(probe["debug_type"], json!("nil"));
    }

    #[tokio::test]
    async fn bundled_preset_modules_are_requireable_without_becoming_specs() {
        let mut sources = bundled(&[(
            "mote.test.look",
            r#"return { setup = function()
                local tools = require("mote.test.look/tools")
                mote.register_export("preset-module-probe", {
                    read = function() return tools.value end,
                })
            end }"#,
        )]);
        sources.extend([
            (
                "mote.test.look/tools".into(),
                r#"return { value = "tools" }"#.into(),
            ),
            ("mote.test.look/summaries".into(), r#"return {}"#.into()),
            ("mote.test.look/previews".into(), r#"return {}"#.into()),
            ("mote.test.look/startup".into(), r#"return {}"#.into()),
        ]);
        let loaded = load(None, sources).await.unwrap();
        let probe = call_ok(
            &loaded,
            "mote.test.look",
            "preset-module-probe.read",
            CallbackKind::Export,
            vec![],
        )
        .await;
        assert_eq!(probe, json!("tools"));
    }

    #[tokio::test]
    async fn embedded_relative_requires_normalize_nested_paths() {
        let loaded = load(
            None,
            bundled(&[
                (
                    "bundle/main.lua",
                    r#"
local fmt = require("./fmt.lua")
local nested = require("./nested/helper.lua")
local shared = require("../shared.lua")
return {
    setup = function()
        local escaped_ok, escaped_err = pcall(require, "../../escape.lua")
        mote.register_export("bundle", {
            read = function()
                return {
                    fmt = fmt.value,
                    nested = nested.value,
                    shared = shared.value,
                    escaped = escaped_ok,
                    escape_error = tostring(escaped_err),
                }
            end,
        })
    end,
}
"#,
                ),
                ("bundle/fmt.lua", r#"return { value = "fmt" }"#),
                (
                    "bundle/nested/local.lua",
                    r#"return { value = "nested-fmt" }"#,
                ),
                (
                    "bundle/nested/helper.lua",
                    r#"
local nested_fmt = require("./local.lua")
local root_fmt = require("../fmt.lua")
return { value = nested_fmt.value .. ":" .. root_fmt.value }
"#,
                ),
                ("shared.lua", r#"return { value = "shared" }"#),
            ]),
        )
        .await
        .unwrap();
        let probe = call_ok(
            &loaded,
            "bundle/main.lua",
            "bundle.read",
            CallbackKind::Export,
            vec![],
        )
        .await;
        assert_eq!(probe["fmt"], json!("fmt"));
        assert_eq!(probe["nested"], json!("nested-fmt:fmt"));
        assert_eq!(probe["shared"], json!("shared"));
        assert_eq!(probe["escaped"], json!(false));
        let escape_error = probe["escape_error"].as_str().unwrap();
        assert!(
            escape_error.contains("cannot require '../../escape.lua'"),
            "{escape_error}"
        );
    }

    #[tokio::test]
    async fn require_uses_standard_package_loaded_cache() {
        let dir = tempfile::tempdir().unwrap();
        write_file(dir.path(), "cached.lua", r#"return {}"#);
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"
package.path = ""
package.cpath = ""
package.loaded["preset/loaded.lua"] = { value = "preset" }
local first = require("./cached.lua")
local second = require("./cached.lua")
local exact_first = require("cached/exact.lua")
local exact_second = require("cached/exact.lua")
local preset = require("preset/loaded.lua")
return {
    {
        name = "cache-probe",
        setup = function()
            mote.register_export("cache", {
                check = function()
                    return {
                        same = first == second,
                        relative_loaded = package.loaded["./cached.lua"] == first,
                        exact_same = exact_first == exact_second,
                        exact_loaded = package.loaded["cached/exact.lua"] == exact_first,
                        preset = preset.value,
                        preset_loaded = package.loaded["preset/loaded.lua"] == preset,
                    }
                end,
            })
        end,
    },
}
"#,
        );
        let loaded = load(
            Some(&init),
            bundled(&[
                ("cached/exact.lua", r#"return {}"#),
                ("preset/loaded.lua", r#"return { value = "embedded" }"#),
            ]),
        )
        .await
        .unwrap();
        let probe = call_ok(
            &loaded,
            "cache-probe",
            "cache.check",
            CallbackKind::Export,
            vec![],
        )
        .await;
        assert_eq!(probe["same"], json!(true));
        assert_eq!(probe["relative_loaded"], json!(true));
        assert_eq!(probe["exact_same"], json!(true));
        assert_eq!(probe["exact_loaded"], json!(true));
        assert_eq!(probe["preset"], json!("preset"));
        assert_eq!(probe["preset_loaded"], json!(true));
    }

    #[tokio::test]
    async fn preload_takes_priority_over_mote_searcher() {
        let dir = tempfile::tempdir().unwrap();
        write_file(dir.path(), "preload.lua", r#"return { value = "file" }"#);
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"
package.path = ""
package.cpath = ""
package.preload["pkg/preload.lua"] = function()
    return { value = "preload-exact" }
end
package.preload["./preload.lua"] = function()
    return { value = "preload-relative" }
end
local exact = require("pkg/preload.lua")
local relative = require("./preload.lua")
return {
    {
        name = "preload-probe",
        setup = function()
            mote.register_export("preload", {
                check = function()
                    return {
                        exact = exact.value,
                        relative = relative.value,
                    }
                end,
            })
        end,
    },
}
"#,
        );
        let loaded = load(
            Some(&init),
            bundled(&[("pkg/preload.lua", r#"return { value = "embedded" }"#)]),
        )
        .await
        .unwrap();
        let probe = call_ok(
            &loaded,
            "preload-probe",
            "preload.check",
            CallbackKind::Export,
            vec![],
        )
        .await;
        assert_eq!(probe["exact"], json!("preload-exact"));
        assert_eq!(probe["relative"], json!("preload-relative"));
    }

    #[tokio::test]
    async fn relative_source_wins_over_package_path_candidate() {
        let dir = tempfile::tempdir().unwrap();
        write_file(
            dir.path(),
            "shadow.lua",
            r#"return { value = "relative-source" }"#,
        );
        write_file(
            dir.path(),
            "shadow.lua.lua",
            r#"return { value = "package-path" }"#,
        );
        let init_text = format!(
            r#"
package.path = "{}/?.lua"
package.cpath = ""
local shadow = require("./shadow.lua")
return {{
    {{
        name = "shadow-probe",
        setup = function()
            mote.register_export("shadow", {{
                check = function() return shadow.value end,
            }})
        end,
    }},
}}
"#,
            dir.path().display()
        );
        let init = write_file(dir.path(), "init.lua", &init_text);
        let loaded = load(Some(&init), bundled(&[])).await.unwrap();
        let probe = call_ok(
            &loaded,
            "shadow-probe",
            "shadow.check",
            CallbackKind::Export,
            vec![],
        )
        .await;
        assert_eq!(probe, json!("relative-source"));
    }

    #[tokio::test]
    async fn malformed_modules_report_errors_without_fallback() {
        let dir = tempfile::tempdir().unwrap();
        write_file(dir.path(), "broken.lua", "return {");
        write_file(
            dir.path(),
            "broken.lua.lua",
            r#"return { value = "package-path" }"#,
        );
        let init_text = format!(
            r#"
package.path = "{}/?.lua"
package.cpath = ""
local embedded_ok, embedded_err = pcall(require, "broken/embedded.lua")
local relative_ok, relative_err = pcall(require, "./broken.lua")
return {{
    {{
        name = "malformed-probe",
        setup = function()
            mote.register_export("malformed", {{
                check = function()
                    return {{
                        embedded_ok = embedded_ok,
                        embedded_error = tostring(embedded_err),
                        embedded_loaded = package.loaded["broken/embedded.lua"] ~= nil,
                        relative_ok = relative_ok,
                        relative_error = tostring(relative_err),
                        relative_loaded = package.loaded["./broken.lua"] ~= nil,
                    }}
                end,
            }})
        end,
    }},
}}
"#,
            dir.path().display()
        );
        let init = write_file(dir.path(), "init.lua", &init_text);
        let loaded = load(Some(&init), bundled(&[("broken/embedded.lua", "return {")]))
            .await
            .unwrap();
        let probe = call_ok(
            &loaded,
            "malformed-probe",
            "malformed.check",
            CallbackKind::Export,
            vec![],
        )
        .await;
        assert_eq!(probe["embedded_ok"], json!(false));
        let embedded_error = probe["embedded_error"].as_str().unwrap();
        assert!(
            embedded_error.contains("require 'broken/embedded.lua' failed"),
            "{embedded_error}"
        );
        assert!(!embedded_error.contains("package-path"), "{embedded_error}");
        assert_eq!(probe["embedded_loaded"], json!(false));
        assert_eq!(probe["relative_ok"], json!(false));
        let relative_error = probe["relative_error"].as_str().unwrap();
        assert!(
            relative_error.contains("require './broken.lua' failed"),
            "{relative_error}"
        );
        assert!(!relative_error.contains("package-path"), "{relative_error}");
        assert_eq!(probe["relative_loaded"], json!(false));
    }

    const CONTEXT_PLUGIN: &str = r#"
return {
    setup = function()
        mote.register_context({
            select = function()
                return { { kind = "new", message = { kind = "instruction", text = "SELTAG" } } }
            end,
            compact = function() return nil end,
        })
    end,
}
"#;

    #[tokio::test]
    async fn explicit_selection_wins_in_both_orders() {
        let dir = tempfile::tempdir().unwrap();
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"
mote.extensions.use("context.manager", "b-plugin")
return {}
"#,
        );
        let a = CONTEXT_PLUGIN.replace("SELTAG", "from-a");
        let b = CONTEXT_PLUGIN.replace("SELTAG", "from-b");
        for order in [
            vec![("a-plugin", a.as_str()), ("b-plugin", b.as_str())],
            vec![("b-plugin", b.as_str()), ("a-plugin", a.as_str())],
        ] {
            let loaded = load(Some(&init), bundled(&order)).await.unwrap();
            assert_eq!(loaded.selected("context.manager"), Some("b-plugin"));
            let picked = loaded.selected("context.manager").unwrap().to_string();
            let value = call_ok(
                &loaded,
                &picked,
                "context.select",
                CallbackKind::ContextSelect,
                vec![json!({})],
            )
            .await;
            assert_eq!(value[0]["message"]["text"], json!("from-b"));
        }
    }

    #[tokio::test]
    async fn ambiguous_missing_and_sole_roles() {
        // Bundled defaults are the baseline, not competitors: a sole
        // user candidate wins over the bundled default automatically,
        // in either declaration order.
        let bundled_ctx = CONTEXT_PLUGIN.replace("SELTAG", "from-bundled");
        let dir = tempfile::tempdir().unwrap();
        write_file(
            dir.path(),
            "userctx.lua",
            &CONTEXT_PLUGIN.replace("SELTAG", "from-user"),
        );
        let init = write_file(dir.path(), "init.lua", r#"return { { "./userctx.lua" } }"#);
        for bundled_first in [true, false] {
            let pair: Vec<(String, String)> = if bundled_first {
                vec![
                    ("bundled.ctx".to_string(), bundled_ctx.clone()),
                    ("extra-tool".to_string(), COUNTER.to_string()),
                ]
            } else {
                vec![
                    ("extra-tool".to_string(), COUNTER.to_string()),
                    ("bundled.ctx".to_string(), bundled_ctx.clone()),
                ]
            };
            let loaded = load(Some(&init), pair).await.unwrap();
            assert_eq!(
                loaded.selected("context.manager"),
                Some("./userctx.lua"),
                "sole user candidate must win over bundled default"
            );
        }
        // Bundled default alone is selected.
        let loaded = load(None, bundled(&[("bundled.ctx", &bundled_ctx)]))
            .await
            .unwrap();
        assert_eq!(loaded.selected("context.manager"), Some("bundled.ctx"));
        // Sole user candidate with no bundled default is automatic too.
        let loaded = load(Some(&init), bundled(&[])).await.unwrap();
        assert_eq!(loaded.selected("context.manager"), Some("./userctx.lua"));
        // Two unselected user candidates: warn and retain the bundled
        // default (order-independent).
        write_file(
            dir.path(),
            "userctx2.lua",
            &CONTEXT_PLUGIN.replace("SELTAG", "from-user-2"),
        );
        let init_two = write_file(
            dir.path(),
            "init-two.lua",
            r#"return { { "./userctx.lua" }, { "./userctx2.lua" } }"#,
        );
        let loaded = load(Some(&init_two), bundled(&[("bundled.ctx", &bundled_ctx)]))
            .await
            .unwrap();
        assert_eq!(loaded.selected("context.manager"), Some("bundled.ctx"));
        assert!(loaded.diagnostics.iter().any(|d| {
            d.message.contains("context.manager")
                && d.message.contains("./userctx.lua")
                && d.message.contains("./userctx2.lua")
        }));
        // Missing explicit selection is reported even when nothing at
        // all registered for the role.
        let init_ghost = write_file(
            dir.path(),
            "init-ghost.lua",
            r#"mote.extensions.use("context.manager", "ghost") return {}"#,
        );
        let loaded = load(Some(&init_ghost), bundled(&[])).await.unwrap();
        assert_eq!(loaded.selected("context.manager"), None);
        assert!(
            loaded
                .diagnostics
                .iter()
                .any(|d| { d.message.contains("ghost") && d.message.contains("context.manager") })
        );
        // Missing explicit with a bundled default: reported, built-in
        // retained (never a quietly substituted competitor).
        let loaded = load(Some(&init_ghost), bundled(&[("bundled.ctx", &bundled_ctx)]))
            .await
            .unwrap();
        assert_eq!(loaded.selected("context.manager"), Some("bundled.ctx"));
        // Missing explicit for a tool role with no candidate is also
        // reported (explicit names join the resolved role set).
        let init_ghost_tool = write_file(
            dir.path(),
            "init-ghost-tool.lua",
            r#"mote.extensions.use("tool.read", "ghost-tool") return {}"#,
        );
        let loaded = load(Some(&init_ghost_tool), bundled(&[])).await.unwrap();
        assert!(
            loaded
                .diagnostics
                .iter()
                .any(|d| d.message.contains("ghost-tool") && d.message.contains("tool.read"))
        );
    }

    #[tokio::test]
    async fn tool_filters_are_independent_owned_callbacks() {
        let loaded = load(
            None,
            bundled(&[
                (
                    "filter-a",
                    r#"return { setup = function()
                        mote.register_tool_filter(function(info) return info.name ~= "read" end)
                        mote.register_tool_filter(function(info)
                            return info.server == "github" and info.original_name == "edit"
                        end)
                    end }"#,
                ),
                (
                    "filter-b",
                    r#"return { setup = function()
                        mote.register_tool_filter(function(info)
                            return info.source == "mcp" and info.scope == "outside_code_mode"
                        end)
                    end }"#,
                ),
            ]),
        )
        .await
        .unwrap();
        let filters = loaded.tool_filters();
        assert_eq!(filters.len(), 3);
        assert_eq!(filters[0].owner, "filter-a");
        assert_eq!(filters[1].owner, "filter-a");
        assert_eq!(filters[2].owner, "filter-b");
        assert_ne!(filters[0].export, filters[1].export);
        assert!(loaded.callbacks_of("filter-a").contains(&filters[0].export));
        let read = call_ok(
            &loaded,
            &filters[0].owner,
            &filters[0].export,
            CallbackKind::Tool,
            vec![json!({
                "name": "read", "source": "native", "scope": "outside_code_mode",
                "server": null, "original_name": "read"
            })],
        )
        .await;
        assert_eq!(read, json!(false));
        let mcp_edit = json!({
            "name": "github__edit", "source": "mcp", "scope": "outside_code_mode",
            "server": "github", "original_name": "edit"
        });
        assert_eq!(
            call_ok(
                &loaded,
                &filters[1].owner,
                &filters[1].export,
                CallbackKind::Tool,
                vec![mcp_edit.clone()],
            )
            .await,
            json!(true)
        );
        assert_eq!(
            call_ok(
                &loaded,
                &filters[2].owner,
                &filters[2].export,
                CallbackKind::Tool,
                vec![mcp_edit],
            )
            .await,
            json!(true)
        );
    }

    #[tokio::test]
    async fn register_tool_table_availability_parsed_and_defaulted() {
        use crate::contracts::Availability;
        let loaded = load(
            None,
            bundled(&[(
                "avail",
                r#"return { setup = function()
                    mote.register_tool("plain-positional", function() return "x" end)
                    mote.register_tool({ name = "helper", availability = "code_mode_only", execute = function() return "x" end })
                    mote.register_tool({ name = "direct", availability = "outside_code_mode_only", execute = function() return "x" end })
                    mote.register_tool({ name = "plain", availability = "everywhere", execute = function() return "x" end })
                    mote.register_tool({ name = "defaulted", execute = function() return "x" end })
                end }"#,
            )]),
        )
        .await
        .unwrap();
        let availability_of = |name: &str| {
            loaded
                .tool_definitions()
                .iter()
                .find(|def| def.name == name)
                .map(|def| def.availability)
        };
        assert_eq!(
            availability_of("plain-positional"),
            Some(Availability::Everywhere)
        );
        assert_eq!(availability_of("helper"), Some(Availability::CodeModeOnly));
        assert_eq!(
            availability_of("direct"),
            Some(Availability::OutsideCodeModeOnly)
        );
        assert_eq!(availability_of("plain"), Some(Availability::Everywhere));
        assert_eq!(availability_of("defaulted"), Some(Availability::Everywhere));
    }

    #[tokio::test]
    async fn tool_detail_components_apply_ui_and_tool_owner_precedence() {
        let bundled_default = r#"return { setup = function()
            mote.register_tool("read", function() return "native" end)
            mote.register_tool_detail("read", function() return "native detail" end)
        end }"#;
        let no_override = load(None, bundled(&[("bundled.native", bundled_default)]))
            .await
            .unwrap();
        let components = no_override.tool_detail_components("read");
        assert_eq!(components.len(), 1);
        assert_eq!(components[0].owner(), Some("bundled.native"));

        let dir = tempfile::tempdir().unwrap();
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"mote.register_ui_tool_detail("read", function() return "explicit" end)"#,
        );
        let with_override = load(Some(&init), bundled(&[("bundled.native", bundled_default)]))
            .await
            .unwrap();
        let components = with_override.tool_detail_components("read");
        assert_eq!(components.len(), 2);
        assert_eq!(components[0].owner(), Some("init"));
        assert_eq!(components[1].owner(), Some("bundled.native"));
    }

    #[tokio::test]
    async fn tool_detail_defaults_are_transactional_and_ranked_without_tool_owner() {
        let loaded = load(
            None,
            bundled(&[
                (
                    "bad-detail",
                    r#"return { setup = function()
                        mote.register_tool_detail("mcp__failed_setup", function() return "leak" end)
                        mote.register_ui_tool_detail("ui_failed_setup", function() return "leak" end)
                        error("setup failed")
                    end }"#,
                ),
                (
                    "bundled.first",
                    r#"return { setup = function()
                        mote.register_tool_detail("mcp__inspect", function() return "first" end)
                    end }"#,
                ),
                (
                    "bundled.last",
                    r#"return { setup = function()
                        mote.register_tool_detail("mcp__inspect", function() return "last" end)
                    end }"#,
                ),
            ]),
        )
        .await
        .unwrap();
        assert!(
            loaded
                .tool_detail_components("mcp__failed_setup")
                .is_empty()
        );
        assert!(loaded.tool_detail_components("ui_failed_setup").is_empty());
        assert!(loaded.exports_of("bad-detail").is_empty());
        assert!(loaded.callbacks_of("bad-detail").is_empty());
        assert_eq!(
            loaded
                .tool_detail_components("mcp__inspect")
                .iter()
                .map(UiComponent::owner)
                .collect::<Vec<_>>(),
            vec![Some("bundled.last")]
        );
        assert!(
            loaded
                .live_diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.owner.as_deref() == Some("bad-detail"))
        );
    }

    #[tokio::test]
    async fn tool_detail_ui_rank_is_bundled_then_plugin_then_inline() {
        let dir = tempfile::tempdir().unwrap();
        write_file(
            dir.path(),
            "plugin.lua",
            r#"return { setup = function()
                mote.register_ui_tool_detail("mcp__rank", function() return "plugin" end)
            end }"#,
        );
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"
                mote.register_ui_tool_detail("mcp__rank", function() return "inline" end)
                return { { "./plugin.lua" } }
            "#,
        );
        let loaded = load(
            Some(&init),
            bundled(&[(
                "bundled.rank",
                r#"return { setup = function()
                    mote.register_ui_tool_detail("mcp__rank", function() return "bundled" end)
                end }"#,
            )]),
        )
        .await
        .unwrap();
        let components = loaded.tool_detail_components("mcp__rank");
        assert_eq!(components.len(), 1);
        assert_eq!(components[0].owner(), Some("init"));
    }

    #[tokio::test]
    async fn runtime_tool_detail_registration_bumps_ui_revision() {
        let loaded = load(
            None,
            bundled(&[(
                "runtime-detail",
                r#"return { setup = function()
                    mote.register_export("detail_probe", {
                        register = function()
                            mote.register_tool_detail("mcp__runtime", function() return "runtime" end)
                        end,
                    })
                end }"#,
            )]),
        )
        .await
        .unwrap();
        let revision = loaded.ui_revision();
        call_ok(
            &loaded,
            "runtime-detail",
            "detail_probe.register",
            CallbackKind::Export,
            vec![],
        )
        .await;
        assert!(loaded.ui_revision() > revision);
        assert_eq!(
            loaded.tool_detail_components("mcp__runtime")[0].owner(),
            Some("runtime-detail")
        );
    }

    #[tokio::test]
    async fn tool_detail_registration_rejects_blank_names_and_non_functions() {
        let loaded = load(
            None,
            bundled(&[(
                "invalid-detail",
                r#"return { setup = function()
                    pcall(mote.register_tool_detail, " ", function() end)
                    pcall(mote.register_tool_detail, "mcp__bad", "not a function")
                    pcall(mote.register_ui_tool_detail, "", function() end)
                    pcall(mote.register_ui_tool_detail, "mcp__bad", false)
                end }"#,
            )]),
        )
        .await
        .unwrap();
        assert!(loaded.tool_detail_components("mcp__bad").is_empty());
        assert!(loaded.exports_of("invalid-detail").is_empty());
        assert!(loaded.callbacks_of("invalid-detail").is_empty());
    }

    #[tokio::test]
    async fn selected_tool_owner_without_detail_renderer_hides_other_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"mote.register_tool("read", function() return "replacement" end)"#,
        );
        let loaded = load(
            Some(&init),
            bundled(&[(
                "bundled.native",
                r#"return { setup = function()
                    mote.register_tool("read", function() return "native" end)
                    mote.register_tool_detail("read", function() return "native detail" end)
                end }"#,
            )]),
        )
        .await
        .unwrap();
        assert_eq!(loaded.selected("tool.read"), Some("init"));
        assert!(loaded.tool_detail_components("read").is_empty());
    }

    #[tokio::test]
    async fn invalid_availability_fails_setup_and_leaks_nothing() {
        let loaded = load(
            None,
            bundled(&[(
                "bad-avail",
                r#"return { setup = function()
                    mote.register_tool_filter(function(info) return true end)
                    mote.register_tool({ name = "helper", execute = function() return "x" end })
                    mote.register_tool({ name = "broken", availability = "sideways", execute = function() return "x" end })
                end }"#,
            )]),
        )
        .await
        .unwrap();
        assert!(loaded.diagnostics.iter().any(|diagnostic| {
            diagnostic.owner.as_deref() == Some("bad-avail")
                && diagnostic.message.contains("availability")
        }));
        assert!(loaded.tool_filters().is_empty());
        assert!(loaded.tool_definitions().is_empty());
        assert!(loaded.exports_of("bad-avail").is_empty());
        assert!(loaded.callbacks_of("bad-avail").is_empty());
        assert!(!loaded.owners().iter().any(|owner| owner == "bad-avail"));
    }

    #[tokio::test]
    async fn table_tool_schema_serialization_is_recursively_sorted() {
        let loaded = load(
            None,
            bundled(&[(
                "schema-sort-guard",
                r#"
return {
    setup = function()
        mote.register_tool({
            name = "nested-schema",
            schema = {
                type = "object",
                title = "Nested",
                required = { "zed" },
                properties = {
                    zed = { type = "string", description = "z" },
                    alpha = { description = "a", type = "number" },
                },
            },
            execute = function(_call) return "ok" end,
        })
    end,
}
"#,
            )]),
        )
        .await
        .unwrap();
        let defs = loaded.tool_definitions();
        let schema = &defs
            .iter()
            .find(|def| def.name == "nested-schema")
            .unwrap()
            .schema;
        assert_eq!(
            schema,
            "{\"properties\":{\"alpha\":{\"description\":\"a\",\"type\":\"number\"},\"zed\":{\"description\":\"z\",\"type\":\"string\"}},\"required\":[\"zed\"],\"title\":\"Nested\",\"type\":\"object\"}"
        );
    }

    #[tokio::test]
    async fn tool_checks_and_definitions_accessible() {
        let loaded = load(
            None,
            bundled(&[(
                "guard",
                r#"
return {
    setup = function()
        mote.register_tool("read", function(_call) return "bytes" end, { type = "object" })
        mote.register_tool({ name = "edit", schema = "{\"type\":\"object\"}", execute = function(_call) return "edited" end })
        mote.register_tool_check("read", function(call)
            if call.args.path == "secret.txt" then
                return "blocked: secret.txt"
            end
            return nil
        end)
    end,
}
"#,
            )]),
        )
        .await
        .unwrap();
        // Definitions recorded for the session/tool system.
        let defs = loaded.tool_definitions();
        assert_eq!(defs.len(), 2);
        let read_def = defs.iter().find(|def| def.name == "read").unwrap();
        assert_eq!(read_def.owner, "guard");
        assert!(read_def.schema.contains("\"type\":\"object\""));
        let edit_def = defs.iter().find(|def| def.name == "edit").unwrap();
        assert_eq!(edit_def.schema, "{\"type\":\"object\"}");
        // Pre-dispatch checks are independently invocable by 2E.
        let checks = loaded.tool_checks_for("read");
        assert_eq!(checks.len(), 1);
        let check = &checks[0];
        assert_eq!(check.owner, "guard");
        let denied = call_ok(
            &loaded,
            &check.owner,
            &check.export,
            CallbackKind::Tool,
            vec![json!({"id": "c1", "name": "read", "args": {"path": "secret.txt"}})],
        )
        .await;
        assert_eq!(denied, json!("blocked: secret.txt"));
        let allowed = call_ok(
            &loaded,
            &check.owner,
            &check.export,
            CallbackKind::Tool,
            vec![json!({"id": "c2", "name": "read", "args": {"path": "README.md"}})],
        )
        .await;
        assert_eq!(allowed, JsonValue::Null);
    }

    #[tokio::test]
    async fn lifecycle_event_dispatch_for_session() {
        let loaded = load(
            None,
            bundled(&[(
                "counter",
                r#"
local accepted = 0
return {
    setup = function()
        mote.on("tool_result_accepted", function(result)
            if result.status == "succeeded" then
                accepted = accepted + 1
            end
            return result.name
        end)
        mote.register_export("state", { accepted = function() return accepted end })
    end,
}
"#,
            )]),
        )
        .await
        .unwrap();
        assert_eq!(loaded.listeners().len(), 1);
        assert_eq!(loaded.listeners()[0].event, "tool_result_accepted");
        // Awaited dispatch (the session's accepted-result lifecycle).
        let results = loaded
            .dispatch_event(
                "tool_result_accepted",
                json!({"name": "read", "status": "succeeded"}),
                None,
            )
            .await;
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].as_ref().unwrap(), &json!("read"));
        assert_eq!(
            call_ok(
                &loaded,
                "counter",
                "state.accepted",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!(1)
        );
        // Queued publish also reaches the same listener.
        loaded.publish(
            "tool_result_accepted",
            json!({"name": "edit", "status": "succeeded"}),
        );
        for _ in 0..100 {
            let seen = call_ok(
                &loaded,
                "counter",
                "state.accepted",
                CallbackKind::Export,
                vec![],
            )
            .await;
            if seen == json!(2) {
                break;
            }
        }
        assert_eq!(
            call_ok(
                &loaded,
                "counter",
                "state.accepted",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!(2)
        );
    }

    #[tokio::test]
    async fn native_tools_survive_competing_plugins_and_yield_to_a_sole_one() {
        // Spelled out: looping over the constant would not notice a lost name.
        let native = ["read", "edit", "write", "shell", "codemode"];
        for name in native {
            let dir = tempfile::tempdir().unwrap();
            let role = format!("tool.{name}");
            let source = format!(
                r#"return {{ setup = function() mote.register_tool("{name}", function() return "x" end) end }}"#
            );
            write_file(dir.path(), "a.lua", &source);
            write_file(dir.path(), "b.lua", &source);
            let both = write_file(
                dir.path(),
                "both.lua",
                r#"return { { "./a.lua" }, { "./b.lua" } }"#,
            );
            let loaded = load(Some(&both), bundled(&[])).await.unwrap();
            assert_eq!(loaded.selected(&role), None, "{role}");
            assert!(
                loaded.diagnostics.iter().any(|d| {
                    [
                        role.as_str(),
                        "./a.lua",
                        "./b.lua",
                        "keeping the native built-in tool",
                    ]
                    .iter()
                    .all(|part| d.message.contains(part))
                }),
                "{role}: {:?}",
                loaded.diagnostics
            );
            // A sole candidate replaces its own tool and no other.
            let one = write_file(dir.path(), "one.lua", r#"return { { "./a.lua" } }"#);
            let loaded = load(Some(&one), bundled(&[])).await.unwrap();
            for other in native {
                assert_eq!(
                    loaded.selected(&format!("tool.{other}")),
                    (other == name).then_some("./a.lua"),
                    "{name} plugin, {other} role"
                );
            }
        }
    }

    #[tokio::test]
    async fn no_event_delivery_before_yield() {
        let (appender, entries) = FakeAppender::new();
        let (signal_tx, signal_rx) = oneshot::channel();
        *appender.signal.lock().unwrap() = Some(signal_tx);
        let loaded = load(
            None,
            bundled(&[
                (
                    "listener",
                    r#"
local seen = 0
return {
    setup = function()
        mote.on("ping", function(payload)
            seen = seen + 1
            mote.history.record_extension("pinged", payload)
        end)
        mote.register_export("state", { seen = function() return seen end })
    end,
}
"#,
                ),
                (
                    "publisher",
                    r#"
return {
    setup = function()
        mote.register_export("pub", {
            fire_and_peek = function()
                mote.emit("ping", { n = 5 })
                local state = mote.extensions.get("listener", "state.seen")
                return state()
            end,
        })
    end,
}
"#,
                ),
            ]),
        )
        .await
        .unwrap();
        let mut services = HostServices::new(
            loaded.host.generation(),
            loaded.host.cancel_token(),
            Arc::new(CharEstimator),
        );
        services.appender = Some(appender.clone());
        let invoke = InvokeRequest::new(
            loaded.host.generation(),
            loaded.host.cancel_token(),
            "publisher",
            "pub.fire_and_peek",
            CallbackKind::Export,
            vec![],
        )
        .with_services(services);
        // No yield between emit and peek: the listener has not run yet.
        assert_eq!(loaded.host.invoke(invoke).await.unwrap(), json!(0));
        tokio::time::timeout(std::time::Duration::from_secs(10), signal_rx)
            .await
            .expect("listener should run after publisher returns")
            .unwrap();
        assert_eq!(
            *entries.lock().unwrap(),
            [Entry::Extension(ExtensionEntry {
                owner: "listener".into(),
                kind: "pinged".into(),
                payload: json!({"n": 5}),
            })]
        );
        assert_eq!(
            call_ok(
                &loaded,
                "listener",
                "state.seen",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!(1)
        );
    }

    #[tokio::test]
    async fn queued_events_keep_emitted_generation() {
        let loaded = load(
            None,
            bundled(&[(
                "listener",
                r#"
local seen = 0
return {
    setup = function()
        mote.on("evt", function(_payload)
            seen = seen + 1
        end)
        mote.register_export("state", { seen = function() return seen end })
    end,
}
"#,
            )]),
        )
        .await
        .unwrap();
        // Queue an event and retire its generation before the drainer
        // can run (same-task publish+bump, no await in between). The
        // stale event must be discarded, not re-stamped into gen 2.
        loaded.publish("evt", json!({}));
        loaded.host.bump_generation();
        assert_eq!(
            call_ok(
                &loaded,
                "listener",
                "state.seen",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!(0)
        );
        assert_eq!(
            call_ok(
                &loaded,
                "listener",
                "state.seen",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!(0)
        );
        // A fresh publish in the current generation delivers normally.
        loaded.publish("evt", json!({}));
        for _ in 0..100 {
            let seen = call_ok(
                &loaded,
                "listener",
                "state.seen",
                CallbackKind::Export,
                vec![],
            )
            .await;
            if seen == json!(1) {
                break;
            }
        }
        assert_eq!(
            call_ok(
                &loaded,
                "listener",
                "state.seen",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!(1)
        );
    }

    #[tokio::test]
    async fn private_globals_and_fresh_vm_per_load() {
        let source = r#"
return {
    setup = function()
        mote.register_export("state", {
            bump = function()
                globals_counter = (globals_counter or 0) + 1
                return globals_counter
            end,
            peek = function() return globals_counter end,
        })
    end,
}
"#;
        let other = r#"
return {
    setup = function()
        mote.register_export("state", {
            peek = function() return globals_counter end,
        })
    end,
}
"#;
        let loaded = load(None, bundled(&[("one", source), ("two", other)]))
            .await
            .unwrap();
        assert_eq!(
            call_ok(&loaded, "one", "state.bump", CallbackKind::Export, vec![]).await,
            json!(1)
        );
        assert_eq!(
            call_ok(&loaded, "one", "state.bump", CallbackKind::Export, vec![]).await,
            json!(2)
        );
        // The other plugin's private globals never saw the counter.
        assert_eq!(
            call_ok(&loaded, "two", "state.peek", CallbackKind::Export, vec![]).await,
            JsonValue::Null
        );
        drop(loaded);
        // A fresh load is a fresh VM: the counter resets.
        let loaded = load(None, bundled(&[("one", source)])).await.unwrap();
        assert_eq!(
            call_ok(&loaded, "one", "state.bump", CallbackKind::Export, vec![]).await,
            json!(1)
        );
    }

    /// A public export may share the name of any callback key the host uses.
    #[tokio::test]
    async fn an_export_never_shadows_or_reveals_a_host_callback() {
        for export_first in [true, false] {
            let export = r#"mote.register_export("tool.foo", function() return "export" end)"#;
            let tool = r#"mote.register_tool("foo", function() return "tool" end)"#;
            let (first, second) = if export_first {
                (export, tool)
            } else {
                (tool, export)
            };
            let source = format!("return {{ setup = function() {first} {second} end }}");
            let loaded = load(None, bundled(&[("both", &source)])).await.unwrap();
            let call = |kind| call_ok(&loaded, "both", "tool.foo", kind, vec![]);
            assert_eq!(call(CallbackKind::Export).await, json!("export"));
            assert_eq!(call(CallbackKind::Tool).await, json!("tool"));
        }
    }

    #[tokio::test]
    async fn extensions_exports_lists_public_values_only() {
        let loaded = load(
            None,
            bundled(&[
                (
                    "busy",
                    r#"return { setup = function()
                        mote.on("ping", function() end)
                        mote.register_tool("foo", function() end)
                        mote.register_command("foo", function() end)
                        mote.register_check("foo", function() end)
                        mote.register_tool_check("*", function() end)
                        mote.register_tool_filter(function() return true end)
                        mote.register_context({ select = function() end, compact = function() end })
                        mote.register_store({ list = function() end, latest = function() end })
                        mote.register_prompt_builder(function() end)
                        mote.register_prompt_contributor(function() end)
                        mote.register_view("panel", function() end)
                        mote.register_action("act", function() end)
                        mote.register_editor(function() end)
                        mote.register_ui_status(function() end)
                        mote.register_export("api", { get = function() return 1 end, limit = 3 })
                    end }"#,
                ),
                (
                    "reader",
                    r#"return { setup = function()
                        mote.register_export("names", function()
                            local names = mote.json.array()
                            for owner, exports in pairs(mote.extensions.exports()) do
                                for name in pairs(exports) do names[#names + 1] = owner .. ":" .. name end
                            end
                            table.sort(names)
                            return names
                        end)
                        mote.register_export("hidden", function()
                            for _, name in ipairs({ "tool.foo", "store.list", "prompt.build", "view.panel.render", "editor.input" }) do
                                if mote.extensions.get("busy", name) ~= nil then return name end
                            end
                            return mote.extensions.get("busy", "api.limit")
                        end)
                    end }"#,
                ),
            ]),
        )
        .await
        .unwrap();
        assert_eq!(
            call_ok(&loaded, "reader", "names", CallbackKind::Export, vec![]).await,
            json!([
                "busy:api",
                "busy:api.get",
                "busy:api.limit",
                "reader:hidden",
                "reader:names"
            ])
        );
        assert_eq!(
            call_ok(&loaded, "reader", "hidden", CallbackKind::Export, vec![]).await,
            json!(3)
        );
        assert_eq!(loaded.exports_of("busy"), ["api", "api.get", "api.limit"]);
        assert!(loaded.store_implements("busy", "latest"));
        assert!(!loaded.store_implements("busy", "append"));
        assert!(!loaded.store_implements("reader", "latest"));
    }

    #[tokio::test]
    async fn exports_discovery_and_cross_plugin_call() {
        let loaded = load(
            None,
            bundled(&[
                (
                    "stats",
                    r#"return { setup = function() mote.register_export("stats", { current = function() return 7 end }) end }"#,
                ),
                (
                    "consumer",
                    r#"
return {
    setup = function()
        mote.register_export("consumer", {
            read = function()
                local stats = mote.extensions.get("stats", "stats.current")
                return stats()
            end,
        })
    end,
}
"#,
                ),
            ]),
        )
        .await
        .unwrap();
        assert_eq!(
            loaded.exports_of("stats"),
            vec!["stats".to_string(), "stats.current".to_string()]
        );
        assert_eq!(
            call_ok(
                &loaded,
                "consumer",
                "consumer.read",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!(7)
        );
    }

    #[tokio::test]
    async fn events_delivered_after_yield() {
        let (appender, entries) = FakeAppender::new();
        let (signal_tx, signal_rx) = oneshot::channel();
        *appender.signal.lock().unwrap() = Some(signal_tx);
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let release = Arc::new(Mutex::new(Some(release_rx)));
        let view: Arc<dyn HistoryView> =
            FakeView::blocked_view(Arc::new(Mutex::new(None)), release.clone());
        let loaded = load(
            None,
            bundled(&[
                (
                    "listener",
                    r#"
return {
    setup = function()
        mote.on("ping", function(payload)
            mote.history.record_extension("pinged", payload)
        end)
    end,
}
"#,
                ),
                (
                    "publisher",
                    r#"
return {
    setup = function()
        mote.register_export("pub", {
            fire_then_wait = function()
                mote.emit("ping", { n = 9 })
                local records = mote.history.read(1, 1)
                return records[1].entry.text
            end,
        })
    end,
}
"#,
                ),
            ]),
        )
        .await
        .unwrap();
        let mut services = HostServices::new(
            loaded.host.generation(),
            loaded.host.cancel_token(),
            Arc::new(CharEstimator),
        );
        services.appender = Some(appender.clone());
        services.history = Some(view.clone());
        let invoke = InvokeRequest::new(
            loaded.host.generation(),
            loaded.host.cancel_token(),
            "publisher",
            "pub.fire_then_wait",
            CallbackKind::Export,
            vec![],
        )
        .with_services(services);
        let host = loaded.host.clone();
        let publisher = tokio::spawn(async move { host.invoke(invoke).await });
        // The listener runs while the publisher is still suspended in
        // its history read — delivery happens after the yield, not only
        // after the return.
        tokio::time::timeout(std::time::Duration::from_secs(10), signal_rx)
            .await
            .expect("listener should run while publisher is suspended")
            .unwrap();
        assert!(!publisher.is_finished());
        let _ = release_tx.send(());
        let result = publisher.await.unwrap().unwrap();
        assert_eq!(result, json!("late"));
        assert_eq!(entries.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn per_coroutine_services_survive_yields() {
        let barrier = Arc::new(Barrier::new(2));
        let view_a: Arc<dyn HistoryView> = FakeView::barrier_view("view-a", barrier.clone());
        let view_b: Arc<dyn HistoryView> = FakeView::barrier_view("view-b", barrier.clone());
        let loaded = load(
            None,
            bundled(&[(
                "probe",
                r#"
return {
    setup = function()
        mote.register_export("probe", {
            read = function()
                local records = mote.history.read(1, 1)
                return records[1].entry.text
            end,
        })
    end,
}
"#,
            )]),
        )
        .await
        .unwrap();
        let make_req = |view: Arc<dyn HistoryView>| {
            let mut services = HostServices::new(
                loaded.host.generation(),
                loaded.host.cancel_token(),
                Arc::new(CharEstimator),
            );
            services.history = Some(view);
            InvokeRequest::new(
                loaded.host.generation(),
                loaded.host.cancel_token(),
                "probe",
                "probe.read",
                CallbackKind::Export,
                vec![],
            )
            .with_services(services)
        };
        let host = loaded.host.clone();
        let req_a = make_req(view_a);
        let req_b = make_req(view_b);
        let (result_a, result_b) = tokio::join!(host.invoke(req_a), host.invoke(req_b));
        let mut texts = vec![
            result_a.unwrap().as_str().unwrap().to_string(),
            result_b.unwrap().as_str().unwrap().to_string(),
        ];
        texts.sort();
        // Each coroutine kept its own view across the barrier yield.
        assert_eq!(texts, vec!["view-a".to_string(), "view-b".to_string()]);
    }

    #[tokio::test]
    async fn nested_reviewer_reader_via_tools() {
        let tools = Arc::new(NestedTools {
            host: Arc::new(Mutex::new(None)),
            seen: Arc::new(Mutex::new(Vec::new())),
        });
        let loaded = load(
            None,
            bundled(&[
                (
                    "reader",
                    r#"
return {
    setup = function()
        mote.register_tool("read", function(call)
            return "reader-bytes:" .. (call.args.path or "?")
        end)
    end,
}
"#,
                ),
                (
                    "reviewer",
                    r#"
return {
    setup = function()
        mote.register_check("cite", function(_proposal)
            local out = mote.tools.call("read", { path = "README.md" })
            return out.content
        end)
    end,
}
"#,
                ),
            ]),
        )
        .await
        .unwrap();
        *tools.host.lock().unwrap() = Some(loaded.host.clone());
        let check = loaded
            .checks()
            .iter()
            .find(|check| check.owner == "reviewer")
            .expect("reviewer check registered")
            .clone();
        let mut services = HostServices::new(
            loaded.host.generation(),
            loaded.host.cancel_token(),
            Arc::new(CharEstimator),
        );
        services.tools = Some(tools.clone());
        services.tool_context = Some(ToolContext {
            scope: crate::contracts::ToolScope::OutsideCodeMode,
            call_id: "outer-1".to_string(),
            generation: loaded.host.generation(),
            cancel: loaded.host.cancel_token(),
            parent: Some("turn-1".to_string()),
        });
        let invoke = InvokeRequest::new(
            loaded.host.generation(),
            loaded.host.cancel_token(),
            &check.owner,
            &check.export,
            CallbackKind::CompletionCheck,
            vec![json!({"text": "done"})],
        )
        .with_services(services);
        let result = loaded.host.invoke(invoke).await.unwrap();
        assert_eq!(result, json!("reader-bytes:README.md"));
        let seen = tools.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].1, "read");
        assert_eq!(seen[0].2.as_deref(), Some("outer-1"));
        assert_eq!(seen[0].3, loaded.host.generation());
    }

    #[tokio::test]
    async fn cancellation_discards_stale_callbacks() {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let view: Arc<dyn HistoryView> = FakeView::blocked_view(
            Arc::new(Mutex::new(Some(entered_tx))),
            Arc::new(Mutex::new(Some(release_rx))),
        );
        let (appender, entries) = FakeAppender::new();
        let loaded = load(
            None,
            bundled(&[(
                "worker",
                r#"
local counter = 0
return {
    setup = function()
        mote.register_export("worker", {
            bump = function()
                counter = counter + 1
                return counter
            end,
            block = function()
                local _records = mote.history.read(1, 1)
                mote.history.record_extension("after", {})
                return "done"
            end,
        })
    end,
}
"#,
            )]),
        )
        .await
        .unwrap();
        assert_eq!(
            call_ok(
                &loaded,
                "worker",
                "worker.bump",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!(1)
        );
        let generation_1 = loaded.host.generation();
        let mut services = HostServices::new(
            generation_1,
            loaded.host.cancel_token(),
            Arc::new(CharEstimator),
        );
        services.history = Some(view);
        services.appender = Some(appender.clone());
        let blocked_req = InvokeRequest::new(
            generation_1,
            loaded.host.cancel_token(),
            "worker",
            "worker.block",
            CallbackKind::Export,
            vec![],
        )
        .with_services(services);
        let host = loaded.host.clone();
        let blocked = tokio::spawn(async move { host.invoke(blocked_req).await });
        tokio::time::timeout(std::time::Duration::from_secs(10), entered_rx)
            .await
            .expect("blocked callback should reach its history read")
            .unwrap();
        // Retire the generation while the callback is suspended.
        let generation_2 = loaded.host.bump_generation();
        assert_eq!(generation_2, generation_1 + 1);
        let _ = release_tx.send(());
        let stale_result = blocked.await.unwrap();
        assert!(
            matches!(stale_result, Err(Fault::Cancelled)),
            "stale invoke should be cancelled, got {stale_result:?}"
        );
        // The stale callback never recorded, and a fresh-generation
        // invoke on the same VM still works with its counter intact.
        assert_eq!(
            call_ok(
                &loaded,
                "worker",
                "worker.bump",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!(2)
        );
        assert!(entries.lock().unwrap().is_empty());
        // Stale-generation requests are rejected before reaching the VM.
        let stale_req = InvokeRequest::new(
            generation_1,
            CancelToken::new(),
            "worker",
            "worker.bump",
            CallbackKind::Export,
            vec![],
        );
        assert!(matches!(
            loaded.host.invoke(stale_req).await,
            Err(Fault::Cancelled)
        ));
        assert_eq!(
            call_ok(
                &loaded,
                "worker",
                "worker.bump",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!(3)
        );
    }

    #[tokio::test]
    async fn history_record_model_and_json_services() {
        let view: Arc<dyn HistoryView> = FakeView::new(vec![
            ext_record(1, "x", "note", json!({"covered_through": 3, "v": 1})),
            user_record(2, "hello"),
        ]);
        let (appender, entries) = FakeAppender::new();
        let direct_seen = Arc::new(Mutex::new(Vec::new()));
        let direct: Arc<dyn DirectModel> = Arc::new(FakeDirect {
            seen: direct_seen.clone(),
        });
        let loaded = load(
            None,
            bundled(&[(
                "probe",
                r#"
return {
    setup = function()
        mote.register_export("probe", {
            run = function()
                local latest = mote.history.latest("x", "covered_through")
                local records = mote.history.read(1, 2)
                local bounds = mote.history.boundaries(records)
                local pos = mote.history.record_extension("note", { covered_through = 2 })
                local est = mote.tokens.estimate("abcd")
                local est_message = mote.tokens.estimate_message({ kind = "conversation", entry = records[2].entry })
                local rep = mote.model.request({ input = { { kind = "instruction", text = "hi" } } })
                local dec = mote.json.decode('{\"c\":[]}');
                return {
                    latest_pos = latest.pos,
                    latest_v = latest.entry.payload.v,
                    count = #records,
                    first = { records[1].entry.kind, records[1].entry.owner, records[1].entry.entry_kind },
                    second = records[2].entry.text,
                    bounds_count = #bounds,
                    bounds_first = bounds[1],
                    bounds_second = bounds[2],
                    pos = pos,
                    est = est,
                    est_message = est_message,
                    model = rep.text,
                    enc_empty_list = mote.json.encode({ a = mote.json.array() }),
                    enc_decoded = mote.json.encode(dec.c),
                    enc_object = mote.json.encode({}),
                }
            end,
        })
    end,
}
"#,
            )]),
        )
        .await
        .unwrap();
        let mut services = HostServices::new(
            loaded.host.generation(),
            loaded.host.cancel_token(),
            Arc::new(CharEstimator),
        );
        services.history = Some(view);
        services.appender = Some(appender.clone());
        services.direct_model = Some(direct);
        let invoke = InvokeRequest::new(
            loaded.host.generation(),
            loaded.host.cancel_token(),
            "probe",
            "probe.run",
            CallbackKind::Export,
            vec![],
        )
        .with_services(services);
        let result = loaded.host.invoke(invoke).await.unwrap();
        assert_eq!(result["latest_pos"], json!(1));
        assert_eq!(result["latest_v"], json!(1));
        assert_eq!(result["count"], json!(2));
        assert_eq!(result["first"], json!(["extension", "x", "note"]));
        assert_eq!(result["second"], json!("hello"));
        assert_eq!(result["bounds_count"], json!(2));
        assert_eq!(result["bounds_first"], json!(true));
        assert_eq!(result["bounds_second"], json!(true));
        assert_eq!(result["pos"], json!(1));
        assert_eq!(result["est"], json!(1));
        assert_eq!(result["est_message"], json!(2));
        assert_eq!(result["model"], json!("model:default:1"));
        assert_eq!(result["enc_empty_list"], json!("{\"a\":[]}"));
        assert_eq!(result["enc_decoded"], json!("[]"));
        assert_eq!(result["enc_object"], json!("{}"));
        assert_eq!(direct_seen.lock().unwrap().clone(), vec![(None, 1)]);
        let recorded = entries.lock().unwrap().clone();
        assert_eq!(recorded.len(), 1);
        match &recorded[0] {
            Entry::Extension(ext) => {
                assert_eq!(ext.owner, "probe");
                assert_eq!(ext.kind, "note");
                assert_eq!(ext.payload, json!({"covered_through": 2}));
            }
            other => panic!("unexpected entry {other:?}"),
        }
    }

    #[tokio::test]
    async fn store_io_round_trips_raw_bytes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let store: Arc<dyn ByteStore> =
            Arc::new(crate::store::FileByteStore::new(dir.path()).unwrap());
        let loaded = load(
            None,
            bundled(&[(
                "store-probe",
                r#"
return {
    setup = function()
        mote.register_export("probe", {
            run = function(dir)
                local handle = mote.store.io.create_exclusive(dir .. "/sub/data.bin")
                local confirmed = mote.store.io.append(handle, 0, "a\0b\n")
                local stale = mote.store.io.append(handle, 0, "x")
                local bytes = mote.store.io.read_at(handle, 0, 4)
                local listed = mote.store.io.list(dir .. "/sub")
                return {
                    confirmed = confirmed,
                    stale_is_nil = stale == nil,
                    len = #bytes,
                    second_byte = string.byte(bytes, 2),
                    listed_name = listed[1].name,
                    listed_len = listed[1].len,
                }
            end,
        })
    end,
}
"#,
            )]),
        )
        .await
        .unwrap();
        let mut services = HostServices::new(
            loaded.host.generation(),
            loaded.host.cancel_token(),
            Arc::new(CharEstimator),
        );
        services.store_io = Some(store);
        let invoke = InvokeRequest::new(
            loaded.host.generation(),
            loaded.host.cancel_token(),
            "store-probe",
            "probe.run",
            CallbackKind::Export,
            vec![json!(
                std::fs::canonicalize(dir.path()).unwrap().to_str().unwrap()
            )],
        )
        .with_services(services);
        let result = loaded.host.invoke(invoke).await.unwrap();
        assert_eq!(result["confirmed"], json!(4));
        assert_eq!(result["stale_is_nil"], json!(true));
        assert_eq!(result["len"], json!(4));
        assert_eq!(result["second_byte"], json!(0));
        assert_eq!(result["listed_name"], json!("data.bin"));
        assert_eq!(result["listed_len"], json!(4));
        assert_eq!(
            std::fs::read(dir.path().join("sub/data.bin")).unwrap(),
            b"a\0b\n"
        );
    }

    #[tokio::test]
    async fn role_registrations_invoke_through_callbacks() {
        let loaded = load(
            None,
            bundled(&[(
                "everything",
                r#"
return {
    setup = function()
        mote.register_context({
            select = function() return mote.json.array() end,
            compact = function() return nil end,
        })
        mote.register_store({
            list = function() return mote.json.array() end,
            create = function() return nil end,
            open = function() return nil end,
            read = function() return nil end,
            fork = function() return nil end,
            append = function() return nil end,
        })
        mote.register_prompt_builder(function(_ctx) return "built" end)
        mote.register_prompt_contributor(function(_ctx) return "extra guidance" end)
    end,
}
"#,
            )]),
        )
        .await
        .unwrap();
        assert_eq!(loaded.selected("context.manager"), Some("everything"));
        assert_eq!(loaded.selected("session.store"), Some("everything"));
        assert_eq!(loaded.selected("prompt.builder"), Some("everything"));
        assert_eq!(loaded.contribution_owners, vec!["everything".to_string()]);
        assert_eq!(
            loaded.contribution_exports(),
            &[("everything".to_string(), "prompt.contribute".to_string())]
        );
        // Empty Lua arrays read back as JSON arrays through the host.
        assert_eq!(
            call_ok(
                &loaded,
                "everything",
                "context.select",
                CallbackKind::ContextSelect,
                vec![json!({})]
            )
            .await,
            JsonValue::Array(vec![])
        );
        assert_eq!(
            call_ok(
                &loaded,
                "everything",
                "store.list",
                CallbackKind::StoreList,
                vec![]
            )
            .await,
            JsonValue::Array(vec![])
        );
        assert_eq!(
            call_ok(
                &loaded,
                "everything",
                "prompt.build",
                CallbackKind::PromptBuild,
                vec![json!({})]
            )
            .await,
            json!("built")
        );
        assert_eq!(
            call_ok(
                &loaded,
                "everything",
                "prompt.contribute",
                CallbackKind::PromptContribution,
                vec![json!({})]
            )
            .await,
            json!("extra guidance")
        );
        assert!(
            loaded
                .callbacks_of("everything")
                .contains(&"store.append".to_string())
        );
    }

    #[tokio::test]
    async fn use_is_configuration_only_and_transactional() {
        let bundled_ctx = CONTEXT_PLUGIN.replace("SELTAG", "from-bundled");
        // A plugin setup calling mote.use fails (configuration-only)
        // and leaks no explicit selection.
        let loaded = load(
            None,
            bundled(&[
                ("bundled.ctx", &bundled_ctx),
                (
                    "bad-use",
                    r#"
return {
    setup = function()
        mote.extensions.use("context.manager", "bad-use")
        mote.register_export("x", { v = function() return 1 end })
    end,
}
"#,
                ),
            ]),
        )
        .await
        .unwrap();
        assert_eq!(loaded.selected("context.manager"), Some("bundled.ctx"));
        assert!(
            loaded.diagnostics.iter().any(|d| {
                d.owner.as_deref() == Some("bad-use") && d.message.contains("mote.use")
            })
        );
        assert!(
            !loaded
                .diagnostics
                .iter()
                .any(|d| d.message.contains("explicitly selected 'bad-use'"))
        );
        assert!(loaded.exports_of("bad-use").is_empty());
        assert!(loaded.callbacks_of("bad-use").is_empty());
        // A successful init evaluation commits its selections; a failed
        // init evaluation discards them (no missing-explicit ghost).
        let dir = tempfile::tempdir().unwrap();
        let init_bad = write_file(
            dir.path(),
            "init-bad.lua",
            r#"mote.extensions.use("context.manager", "ghost") error("init boom")"#,
        );
        let loaded = load(Some(&init_bad), bundled(&[("bundled.ctx", &bundled_ctx)]))
            .await
            .unwrap();
        assert_eq!(loaded.selected("context.manager"), Some("bundled.ctx"));
        assert!(
            loaded
                .diagnostics
                .iter()
                .any(|d| d.owner.as_deref() == Some(INIT_OWNER) && d.message.contains("init boom"))
        );
        assert!(
            !loaded
                .diagnostics
                .iter()
                .any(|d| d.message.contains("explicitly selected 'ghost'"))
        );
        // Inline setup calling mote.use inside a failing setup also
        // discards only its own pending selection.
        let init_inline = write_file(
            dir.path(),
            "init-inline.lua",
            r#"
return {
    {
        name = "inline-bad",
        setup = function()
            mote.extensions.use("context.manager", "inline-bad")
            error("inline boom")
        end,
    },
}
"#,
        );
        let loaded = load(
            Some(&init_inline),
            bundled(&[("bundled.ctx", &bundled_ctx)]),
        )
        .await
        .unwrap();
        assert_eq!(loaded.selected("context.manager"), Some("bundled.ctx"));
        assert!(
            !loaded
                .diagnostics
                .iter()
                .any(|d| d.message.contains("explicitly selected 'inline-bad'"))
        );
    }

    #[tokio::test]
    async fn failed_setup_leaks_no_events() {
        let listener = r#"
local seen = 0
return {
    setup = function()
        mote.on("evt", function(_payload)
            seen = seen + 1
        end)
        mote.register_export("state", { seen = function() return seen end })
    end,
}
"#;
        // Emitter registers its own listener, emits, then fails setup:
        // neither its registrations nor the queued event may leak —
        // not even to the already-committed listener plugin.
        let bad_emitter = r#"
return {
    setup = function()
        mote.on("evt", function(_payload) end)
        mote.register_export("pub", { fire = function() return "x" end })
        mote.emit("evt", {})
        error("emitter boom")
    end,
}
"#;
        let loaded = load(
            None,
            bundled(&[("listener", listener), ("bad-emitter", bad_emitter)]),
        )
        .await
        .unwrap();
        assert!(
            loaded.diagnostics.iter().any(|d| {
                d.owner.as_deref() == Some("bad-emitter") && d.message.contains("emitter boom")
            }),
            "{:?}",
            loaded.diagnostics
        );
        assert!(loaded.exports_of("bad-emitter").is_empty());
        assert!(loaded.callbacks_of("bad-emitter").is_empty());
        assert!(
            loaded
                .host
                .invoke(req(
                    &loaded,
                    "bad-emitter",
                    "pub.fire",
                    CallbackKind::Export,
                    vec![]
                ))
                .await
                .is_err()
        );
        assert_eq!(
            call_ok(
                &loaded,
                "listener",
                "state.seen",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!(0)
        );
        for _ in 0..20 {
            let seen = call_ok(
                &loaded,
                "listener",
                "state.seen",
                CallbackKind::Export,
                vec![],
            )
            .await;
            assert_eq!(seen, json!(0));
        }
        // Positive control: a successful setup's emit is delivered.
        let good_emitter = r#"
return {
    setup = function()
        mote.emit("evt", {})
    end,
}
"#;
        let loaded = load(
            None,
            bundled(&[("listener", listener), ("good-emitter", good_emitter)]),
        )
        .await
        .unwrap();
        for _ in 0..100 {
            let seen = call_ok(
                &loaded,
                "listener",
                "state.seen",
                CallbackKind::Export,
                vec![],
            )
            .await;
            if seen == json!(1) {
                break;
            }
        }
        assert_eq!(
            call_ok(
                &loaded,
                "listener",
                "state.seen",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!(1)
        );
    }

    #[tokio::test]
    async fn json_null_sentinel_roundtrips() {
        let (appender, entries) = FakeAppender::new();
        let loaded = load(
            None,
            bundled(&[(
                "probe",
                r#"
return {
    setup = function()
        mote.register_export("probe", {
            run = function()
                local dec = mote.json.decode('{"a":null,"arr":[1,null,3],"o":{"b":null}}')
                mote.history.record_extension("maybe", dec)
                mote.history.record_extension("nothing", mote.null)
                mote.history.record_extension("nothing2", lua.null)
                mote.history.record_extension("nothing3", lua.null())
                return {
                    a_is_null = dec.a == mote.null,
                    arr_is_null = dec.arr[2] == lua.null,
                    arr_len = #dec.arr,
                    o_is_null = dec.o.b == mote.null,
                    enc = mote.json.encode(dec),
                }
            end,
            is_null = function(v) return v == mote.null end,
        })
    end,
}
"#,
            )]),
        )
        .await
        .unwrap();
        let mut services = HostServices::new(
            loaded.host.generation(),
            loaded.host.cancel_token(),
            Arc::new(CharEstimator),
        );
        services.appender = Some(appender.clone());
        let invoke = InvokeRequest::new(
            loaded.host.generation(),
            loaded.host.cancel_token(),
            "probe",
            "probe.run",
            CallbackKind::Export,
            vec![],
        )
        .with_services(services);
        let result = loaded.host.invoke(invoke).await.unwrap();
        assert_eq!(result["a_is_null"], json!(true));
        assert_eq!(result["arr_is_null"], json!(true));
        assert_eq!(result["arr_len"], json!(3));
        assert_eq!(result["o_is_null"], json!(true));
        let encoded: JsonValue = serde_json::from_str(result["enc"].as_str().unwrap()).unwrap();
        assert_eq!(
            encoded,
            json!({"a": null, "arr": [1, null, 3], "o": {"b": null}})
        );
        let recorded = entries.lock().unwrap().clone();
        assert_eq!(recorded.len(), 4);
        match &recorded[0] {
            Entry::Extension(ext) => {
                assert_eq!(ext.kind, "maybe");
                assert_eq!(
                    ext.payload,
                    json!({"a": null, "arr": [1, null, 3], "o": {"b": null}})
                );
            }
            other => panic!("unexpected entry {other:?}"),
        }
        for entry in &recorded[1..] {
            match entry {
                Entry::Extension(ext) => assert_eq!(ext.payload, JsonValue::Null),
                other => panic!("unexpected entry {other:?}"),
            }
        }
        // Top-level JSON null arguments also arrive as the sentinel.
        assert_eq!(
            call_ok(
                &loaded,
                "probe",
                "probe.is_null",
                CallbackKind::Export,
                vec![JsonValue::Null],
            )
            .await,
            json!(true)
        );
        assert_eq!(
            call_ok(
                &loaded,
                "probe",
                "probe.is_null",
                CallbackKind::Export,
                vec![json!("x")],
            )
            .await,
            json!(false)
        );
    }

    #[tokio::test]
    async fn non_native_tool_conflict_activates_none() {
        let dir = tempfile::tempdir().unwrap();
        let tool_plugin = |tag: &str| {
            format!(
                r#"return {{ setup = function() mote.register_tool("fetch", function() return "{tag}" end) end }}"#
            )
        };
        write_file(dir.path(), "fetcher-a.lua", &tool_plugin("a"));
        write_file(dir.path(), "fetcher-b.lua", &tool_plugin("b"));
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"return { { "./fetcher-a.lua" }, { "./fetcher-b.lua" } }"#,
        );
        let loaded = load(Some(&init), bundled(&[])).await.unwrap();
        assert_eq!(loaded.selected("tool.fetch"), None);
        let diagnostic = loaded
            .diagnostics
            .iter()
            .find(|d| d.message.contains("tool.fetch"))
            .expect("conflict diagnostic");
        assert!(diagnostic.message.contains("activating none of them"));
        assert!(!diagnostic.message.contains("native"));
    }

    #[tokio::test]
    async fn load_with_home_uses_fixture_home() {
        let home = tempfile::tempdir().unwrap();
        write_file(home.path(), "AGENTS.md", "fixture-home-guidance\n");
        let source = r#"
return {
    setup = function()
        mote.register_export("probe", {
            instructions = function()
                local home = mote.env.home()
                return home and mote.fs.read_text(home .. "/AGENTS.md") or "none"
            end,
        })
    end,
}
"#;
        let loaded = load_with_home(
            None,
            bundled(&[("probe", source)]),
            Some(home.path().to_path_buf()),
        )
        .await
        .unwrap();
        let text = call_ok(
            &loaded,
            "probe",
            "probe.instructions",
            CallbackKind::Export,
            vec![],
        )
        .await;
        assert!(text.as_str().unwrap().contains("fixture-home-guidance"));
        // Explicit no-home load must not see the fixture home.
        let loaded = load_with_home(None, bundled(&[("probe", source)]), None)
            .await
            .unwrap();
        let text = call_ok(
            &loaded,
            "probe",
            "probe.instructions",
            CallbackKind::Export,
            vec![],
        )
        .await;
        assert!(!text.as_str().unwrap().contains("fixture-home-guidance"));
    }

    #[tokio::test]
    async fn empty_missing_and_side_effect_only_init_are_quiet() {
        let dir = tempfile::tempdir().unwrap();
        // Nonexistent init path: quiet bundled defaults.
        let loaded = load(
            Some(&dir.path().join("does-not-exist.lua")),
            bundled(&[("counter", COUNTER)]),
        )
        .await
        .unwrap();
        assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
        assert_eq!(
            call_ok(
                &loaded,
                "counter",
                "counter.bump",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!(1)
        );
        drop(loaded);
        // Empty init file: quiet.
        let empty = write_file(dir.path(), "init.lua", "");
        let loaded = load(Some(&empty), bundled(&[("counter", COUNTER)]))
            .await
            .unwrap();
        assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
        drop(loaded);
        // Side-effect-only init (registers directly, returns nil): quiet,
        // and its inline registrations are live.
        let side_effect = write_file(
            dir.path(),
            "init-side.lua",
            r#"mote.register_export("top", { v = function() return "top" end })"#,
        );
        let loaded = load(Some(&side_effect), bundled(&[("counter", COUNTER)]))
            .await
            .unwrap();
        assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
        assert_eq!(
            call_ok(&loaded, INIT_OWNER, "top.v", CallbackKind::Export, vec![]).await,
            json!("top")
        );
    }

    #[tokio::test]
    async fn import_bare_name_falls_back_to_lua_extension() {
        let dir = tempfile::tempdir().unwrap();
        write_file(
            dir.path(),
            "plugins.lua",
            r#"return { { "counter", opts = { start = 41 } } }"#,
        );
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"return { { import = "plugins" } }"#,
        );
        let loaded = load(Some(&init), bundled(&[("counter", COUNTER)]))
            .await
            .unwrap();
        assert!(
            !loaded
                .diagnostics
                .iter()
                .any(|d| d.message.contains("import"))
        );
        assert_eq!(
            call_ok(
                &loaded,
                "counter",
                "counter.bump",
                CallbackKind::Export,
                vec![]
            )
            .await,
            json!(42)
        );
    }

    #[tokio::test]
    async fn inline_owners_have_private_envs_and_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"
mote.register_export("top", {
    go = function() return mote.history.record_extension("top-kind", {}) end,
})
return {
    {
        name = "inline-one",
        setup = function()
            mote.register_export("rec", {
                go = function() return mote.history.record_extension("one-kind", {}) end,
            })
        end,
    },
    {
        setup = function()
            mote.register_export("rec", {
                go = function() return mote.history.record_extension("two-kind", {}) end,
            })
        end,
    },
    {
        setup = function()
            mote.register_export("rec", {
                go = function() return mote.history.record_extension("three-kind", {}) end,
            })
        end,
    },
    {
        name = "inline-bad",
        setup = function()
            mote.register_export("rec", {
                go = function() return mote.history.record_extension("bad-kind", {}) end,
            })
            error("inline bad boom")
        end,
    },
}
"#,
        );
        let (appender, entries) = FakeAppender::new();
        let loaded = load(Some(&init), bundled(&[])).await.unwrap();
        // Both unnamed inline owners survive (no replacement), and the
        // failing inline owner rolled back completely.
        let unnamed: Vec<String> = loaded
            .owners()
            .iter()
            .filter(|owner| owner.starts_with("init:inline:"))
            .cloned()
            .collect();
        assert_eq!(unnamed.len(), 2, "owners: {:?}", loaded.owners());
        assert_eq!(loaded.exports_of("inline-bad"), Vec::<String>::new());
        assert!(loaded.diagnostics.iter().any(|d| {
            d.owner.as_deref() == Some("inline-bad") && d.message.contains("inline bad boom")
        }));
        assert!(
            loaded
                .host
                .invoke(req(
                    &loaded,
                    "inline-bad",
                    "rec.go",
                    CallbackKind::Export,
                    vec![],
                ))
                .await
                .is_err()
        );
        async fn record_as(
            loaded: &Loaded,
            appender: Arc<FakeAppender>,
            owner: &str,
            export: &str,
        ) {
            let mut services = HostServices::new(
                loaded.host.generation(),
                loaded.host.cancel_token(),
                Arc::new(CharEstimator),
            );
            services.appender = Some(appender);
            let invoke = InvokeRequest::new(
                loaded.host.generation(),
                loaded.host.cancel_token(),
                owner,
                export,
                CallbackKind::Export,
                vec![],
            )
            .with_services(services);
            loaded.host.invoke(invoke).await.unwrap();
        }
        let last_ext = |entries: &[Entry]| -> (String, String) {
            match entries.last() {
                Some(Entry::Extension(ext)) => (ext.owner.clone(), ext.kind.clone()),
                other => panic!("unexpected last entry {other:?}"),
            }
        };
        // Init's own callback still records as `init`, not as the last
        // inline setup that ran against the shared init env.
        record_as(&loaded, appender.clone(), INIT_OWNER, "top.go").await;
        assert_eq!(
            last_ext(&entries.lock().unwrap()),
            ("init".to_string(), "top-kind".to_string())
        );
        record_as(&loaded, appender.clone(), "inline-one", "rec.go").await;
        assert_eq!(
            last_ext(&entries.lock().unwrap()),
            ("inline-one".to_string(), "one-kind".to_string())
        );
        // Each unnamed inline callback records under its own owner.
        let mut kinds = Vec::new();
        for owner in &unnamed {
            record_as(&loaded, appender.clone(), owner, "rec.go").await;
            let (recorded_owner, kind) = last_ext(&entries.lock().unwrap());
            assert_eq!(&recorded_owner, owner);
            kinds.push(kind);
        }
        kinds.sort();
        assert_eq!(
            kinds,
            vec!["three-kind".to_string(), "two-kind".to_string()]
        );
    }

    // ---- command registry / dispatch (Phase 3B) ----

    fn command_services(
        loaded: &Loaded,
        view: Option<Arc<FakeView>>,
        appender: Option<Arc<FakeAppender>>,
    ) -> Arc<dyn Fn() -> HostServices + Send + Sync> {
        let host = loaded.host.clone();
        Arc::new(move || {
            let mut services = HostServices::new(
                host.generation(),
                host.cancel_token(),
                Arc::new(CharEstimator),
            );
            services.history = view.clone().map(|view| view as Arc<dyn HistoryView>);
            services.appender = appender
                .clone()
                .map(|appender| appender as Arc<dyn Appender>);
            services
        })
    }

    #[tokio::test]
    async fn ui_tool_group_precedence_prefers_custom_registrations() {
        let dir = tempfile::tempdir().unwrap();
        let bundled_group = r#"return { setup = function()
            mote.register_ui_tool_group(function(_ctx) return "bundled group" end)
        end }"#;
        let custom_tools = r#"return { setup = function()
            mote.register_ui_tools(function(_ctx) return "custom tools" end)
        end }"#;
        let custom_group = r#"return { setup = function()
            mote.register_ui_tool_group(function(_ctx) return "custom group" end)
        end }"#;
        write_file(dir.path(), "custom-tools.lua", custom_tools);
        write_file(dir.path(), "custom-group.lua", custom_group);

        let init_tools = write_file(
            dir.path(),
            "init-tools.lua",
            r#"return { { "./custom-tools.lua" } }"#,
        );
        let loaded = load(
            Some(&init_tools),
            bundled(&[("mote.test.look", bundled_group)]),
        )
        .await
        .unwrap();
        let selected = loaded.ui_component("tool_group");
        assert!(
            selected.is_none(),
            "bundled group must yield to custom tools: {selected:?}"
        );

        let init_group = write_file(
            dir.path(),
            "init-group.lua",
            r#"return { { "./custom-tools.lua" }, { "./custom-group.lua" } }"#,
        );
        let loaded = load(
            Some(&init_group),
            bundled(&[("mote.test.look", bundled_group)]),
        )
        .await
        .unwrap();
        let selected = loaded
            .ui_component("tool_group")
            .expect("tool group selected");
        assert_eq!(selected.owner(), Some("./custom-group.lua"));
        assert_eq!(
            loaded
                .invoke_ui_component(&selected, vec![json!({})], None)
                .await
                .unwrap(),
            json!("custom group")
        );
    }

    #[tokio::test]
    async fn ui_tool_group_respects_registration_order_and_owner() {
        let dir = tempfile::tempdir().unwrap();
        let group = r#"return { setup = function()
            mote.register_ui_tool_group(function(_ctx) return "group" end)
        end }"#;
        let tools = r#"return { setup = function()
            mote.register_ui_tools(function(_ctx) return "tools" end)
        end }"#;

        let loaded = load(
            None,
            bundled(&[("mote.test.look", group), ("bundled.tools", tools)]),
        )
        .await
        .unwrap();
        assert!(
            loaded.ui_component("tool_group").is_none(),
            "same-tier tools registered after the group suppress it"
        );

        let loaded = load(
            None,
            bundled(&[("bundled.tools", tools), ("mote.test.look", group)]),
        )
        .await
        .unwrap();
        assert_eq!(
            loaded
                .ui_component("tool_group")
                .and_then(|component| component.owner().map(str::to_string)),
            Some("mote.test.look".to_string()),
            "same-tier group registered after tools remains selected"
        );

        write_file(
            dir.path(),
            "own.lua",
            r#"return { setup = function()
                mote.register_ui_tool_group(function(_ctx) return "own group" end)
                mote.register_ui_tools(function(_ctx) return "own tools" end)
            end }"#,
        );
        let init = write_file(dir.path(), "own-init.lua", r#"return { { "./own.lua" } }"#);
        let loaded = load(Some(&init), bundled(&[])).await.unwrap();
        assert_eq!(
            loaded
                .ui_component("tool_group")
                .and_then(|component| component.owner().map(str::to_string)),
            Some("./own.lua".to_string()),
            "the same owner registering tools and a group keeps the group"
        );

        write_file(dir.path(), "custom-group.lua", group);
        write_file(dir.path(), "custom-tools.lua", tools);
        let init = write_file(
            dir.path(),
            "order-init.lua",
            r#"return { { "./custom-group.lua" }, { "./custom-tools.lua" } }"#,
        );
        let loaded = load(Some(&init), bundled(&[])).await.unwrap();
        assert!(
            loaded.ui_component("tool_group").is_none(),
            "plugin tools registered after a plugin group suppress it"
        );
    }

    #[tokio::test]
    async fn ui_tool_group_inline_tools_outrank_plugin_group() {
        let dir = tempfile::tempdir().unwrap();
        write_file(
            dir.path(),
            "plugin-group.lua",
            r#"return { setup = function()
                mote.register_ui_tool_group(function(_ctx) return "plugin group" end)
            end }"#,
        );
        write_file(
            dir.path(),
            "plugin-tools.lua",
            r#"return { setup = function()
                mote.register_ui_tools(function(_ctx) return "plugin tools" end)
            end }"#,
        );

        let init = write_file(
            dir.path(),
            "inline-tools.lua",
            r#"
            mote.register_ui_tools(function(_ctx) return "inline tools" end)
            return { { "./plugin-group.lua" } }
            "#,
        );
        let loaded = load(Some(&init), bundled(&[])).await.unwrap();
        assert!(
            loaded.ui_component("tool_group").is_none(),
            "inline tools outrank and suppress a plugin group"
        );

        let init = write_file(
            dir.path(),
            "inline-group.lua",
            r#"
            mote.register_ui_tool_group(function(_ctx) return "inline group" end)
            return { { "./plugin-tools.lua" } }
            "#,
        );
        let loaded = load(Some(&init), bundled(&[])).await.unwrap();
        assert_eq!(
            loaded
                .ui_component("tool_group")
                .and_then(|component| component.owner().map(str::to_string)),
            Some("init".to_string()),
            "plugin tools do not suppress an inline group"
        );
    }

    #[tokio::test]
    async fn ui_tool_group_selection_resets_on_reload() {
        let dir = tempfile::tempdir().unwrap();
        let bundled_group = r#"return { setup = function()
            mote.register_ui_tool_group(function(_ctx) return "bundled group" end)
        end }"#;
        let custom_tools = r#"return { setup = function()
            mote.register_ui_tools({ title = "custom tools" })
        end }"#;
        write_file(dir.path(), "custom-tools.lua", custom_tools);
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"return { { "./custom-tools.lua" } }"#,
        );

        let first = load(Some(&init), bundled(&[("mote.test.look", bundled_group)]))
            .await
            .unwrap();
        let selected = first.ui_component("tool_group");
        assert!(
            selected.is_none(),
            "bundled group must yield to custom tools: {selected:?}"
        );
        drop(first);

        write_file(dir.path(), "init.lua", "return {}");
        let reloaded = load(Some(&init), bundled(&[("mote.test.look", bundled_group)]))
            .await
            .unwrap();
        let selected = reloaded
            .ui_component("tool_group")
            .expect("bundled group selected");
        assert_eq!(selected.owner(), Some("mote.test.look"));
        assert_eq!(
            reloaded
                .invoke_ui_component(&selected, vec![json!({})], None)
                .await
                .unwrap(),
            json!("bundled group")
        );
    }

    #[tokio::test]
    async fn ui_layout_helpers_clip_and_align_styled_spans() {
        let _loaded = load(
            None,
            bundled(&[(
                "ui.helpers",
                r#"return { setup = function()
                    local clipped = mote.ui.truncate_spans({
                        { text = "e", token = "accent" },
                        { text = "́界x", token = "error" },
                    }, 2, false)
                    local aligned = mote.ui.fit_spans_right("left", "R", 10, { min_left = 4, gap = 2 })
                    local empty = mote.ui.format_diff_rows({}, 10)
                    assert(#clip == 1 and clip[1].text == "é")
                    assert(aligned[1].text == "left     R")
                    assert(#empty == 0)
                end }"#,
            )]),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn ui_detail_diff_rows_preserve_wrapped_content_within_width() {
        let loaded = load(
            None,
            bundled(&[(
                "ui.detail-diff",
                r#"return { setup = function()
                    mote.register_export("detail_diff", { probe = function()
                        local rows = {
                            { number = 1, sign = "+", text = "abcdefghijk" },
                            { number = 2, sign = "-", text = "lmnopqrst" },
                        }
                        local lines = mote.ui.detail_diff_rows(rows, 8)
                        assert(#lines > #rows)
                        local content = ""
                        for _, line in ipairs(lines) do
                            assert(line.spans ~= nil)
                            assert(mote.ui.spans_width(line.spans) <= 8)
                            for _, span in ipairs(line.spans) do
                                content = content .. span.text
                            end
                        end
                        for _, char in ipairs({"a", "k", "l", "t"}) do
                            assert(content:find(char, 1, true) ~= nil)
                        end
                        for _, width in ipairs({1, 2}) do
                            local narrow = mote.ui.detail_diff_rows({
                                { number = 1234, sign = "+", text = "abcdefgh" },
                            }, width)
                            for _, line in ipairs(narrow) do
                                local line_text = ""
                                for _, span in ipairs(line.spans) do line_text = line_text .. span.text end
                                assert(mote.ui.spans_width(line.spans) <= width,
                                    tostring(width) .. ":" .. line_text)
                            end
                        end
                        local unicode = mote.ui.detail_diff_rows({
                            { number = 1234, sign = "-", text = "界éabcdef" },
                        }, 2)
                        local unicode_content = ""
                        for _, line in ipairs(unicode) do
                            assert(mote.ui.spans_width(line.spans) <= 2)
                            for _, span in ipairs(line.spans) do
                                unicode_content = unicode_content .. span.text
                            end
                        end
                        assert(unicode_content:find("界", 1, true) ~= nil)
                        assert(unicode_content:find("é", 1, true) ~= nil)
                        assert(#mote.ui.detail_diff_rows(rows, 0) == 0)
                        return "ok"
                    end })
                end }"#,
            )]),
        )
        .await
        .unwrap();
        assert_eq!(
            call_ok(
                &loaded,
                "ui.detail-diff",
                "detail_diff.probe",
                CallbackKind::Export,
                vec![],
            )
            .await,
            json!("ok")
        );
    }

    #[tokio::test]
    async fn ui_display_width_uses_styled_width() {
        let loaded = load(
            None,
            bundled(&[(
                "width.plugin",
                r#"return { setup = function()
                    assert(mote.ui.display_width("") == 0)
                    assert(mote.ui.display_width("asdf") == 4)
                    assert(mote.ui.display_width("界") == 2)
                    mote.register_export("width", { probe = function()
                        return mote.ui.display_width("ab界")
                    end })
                end }"#,
            )]),
        )
        .await
        .unwrap();
        assert_eq!(
            call_ok(
                &loaded,
                "width.plugin",
                "width.probe",
                CallbackKind::Export,
                vec![],
            )
            .await,
            json!(4)
        );
    }

    #[tokio::test]
    async fn plugin_command_runs_lua_with_services_and_no_automatic_history() {
        let (appender, entries) = FakeAppender::new();
        let loaded = load(
            None,
            bundled(&[(
                "goaler",
                r#"return { setup = function()
                    mote.register_command("goal", function(call)
                        assert(call.name == "goal")
                        assert(call.arguments[1] == "fix")
                        local back = mote.history.record_extension("goal-started", { args = call.arguments })
                        return back
                    end, { description = "Set a goal", required_args = 1, completions = { "fix", "test" } })
                end }"#,
            )]),
        )
        .await
        .unwrap();
        let registry = loaded.command_registry(
            BuiltinHandlers::default(),
            command_services(&loaded, None, Some(appender)),
        );
        let definition = registry.definition("goal").expect("goal selected");
        assert_eq!(definition.owner, "goaler");
        assert_eq!(definition.description, "Set a goal");
        assert_eq!(definition.target, CommandTarget::Session);
        assert_eq!(definition.required_args, 1);
        assert_eq!(definition.completions, ["fix", "test"]);
        // Missing args never reach Lua, and nothing is recorded.
        assert_eq!(
            registry.invoke("goal", &[]).await.unwrap(),
            crate::contracts::InvokeOutcome::MissingArgs
        );
        assert!(entries.lock().unwrap().is_empty());
        // Actual async Lua execution with services: exactly the one
        // entry the handler itself recorded (invocation adds none).
        assert_eq!(
            registry
                .invoke("goal", &["fix".to_string(), "tests".to_string()])
                .await
                .unwrap(),
            crate::contracts::InvokeOutcome::Handled
        );
        let recorded = entries.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        match &recorded[0] {
            Entry::Extension(entry) => {
                assert_eq!(entry.owner, "goaler");
                assert_eq!(entry.kind, "goal-started");
                assert_eq!(entry.payload["args"], json!(["fix", "tests"]));
            }
            other => panic!("expected extension entry, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn sole_plugin_replaces_fork_and_dynamic_completions_run() {
        let (appender, entries) = FakeAppender::new();
        let loaded = load(
            None,
            bundled(&[(
                "forker",
                r#"return { setup = function()
                    mote.register_command({ name = "fork", handler = function(call)
                        mote.history.record_extension("forked", { at = call.arguments[1] })
                    end })
                    mote.register_command({ name = "stash", target = "frontend",
                        handler = function(_call) end,
                        complete = function(request)
                            assert(request.prefix == "po")
                            return { "pop", "push", "other" }
                        end })
                end }"#,
            )]),
        )
        .await
        .unwrap();
        let registry = loaded.command_registry(
            BuiltinHandlers::default(),
            command_services(&loaded, None, Some(appender)),
        );
        let fork = registry.definition("/fork").expect("fork still defined");
        assert_eq!(fork.owner, "forker");
        assert!(!fork.builtin);
        assert_eq!(
            registry.invoke("fork", &["2".to_string()]).await.unwrap(),
            crate::contracts::InvokeOutcome::Handled
        );
        assert_eq!(entries.lock().unwrap().len(), 1);
        // Dynamic completer runs in Lua; results are prefix-filtered.
        let factory = command_services(&loaded, None, None);
        assert_eq!(
            registry
                .complete_argument("stash", "po", &[], factory())
                .await
                .unwrap(),
            ["pop"]
        );
        // Frontend-target commands are not session-invokable.
        assert_eq!(
            registry
                .invoke("stash", &["pop".to_string()])
                .await
                .unwrap(),
            crate::contracts::InvokeOutcome::Unavailable
        );
        assert_eq!(entries.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn conflicting_fork_registrations_retain_the_builtin() {
        let (appender, entries) = FakeAppender::new();
        let fork_source = |tag: &str| {
            format!(
                r#"return {{ setup = function()
                    mote.register_command("fork", function(_call)
                        mote.history.record_extension("{tag}", {{}})
                    end)
                end }}"#
            )
        };
        let loaded = load(
            None,
            bundled(&[
                ("zeta", &fork_source("zeta-fork")),
                ("alpha", &fork_source("alpha-fork")),
            ]),
        )
        .await
        .unwrap();
        let builtin_seen = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
        let seen = builtin_seen.clone();
        let builtins =
            BuiltinHandlers {
                fork:
                    Some(
                        Arc::new(
                            move |args: Vec<String>| -> Pending<
                                'static,
                                ResultOf<crate::contracts::InvokeOutcome>,
                            > {
                                seen.lock().unwrap().push(args);
                                Box::pin(
                                    async move { Ok(crate::contracts::InvokeOutcome::Handled) },
                                )
                            },
                        ),
                    ),
                ..Default::default()
            };
        let registry =
            loaded.command_registry(builtins, command_services(&loaded, None, Some(appender)));
        let fork = registry.definition("fork").expect("builtin retained");
        assert!(fork.builtin);
        assert_eq!(fork.owner, crate::commands::BUILTIN_OWNER);
        assert_eq!(registry.conflicts().len(), 1);
        assert_eq!(registry.conflicts()[0].owners, ["alpha", "zeta"]);
        assert!(registry.conflicts()[0].retained_builtin);
        assert!(registry.diagnostics()[0].contains("/fork"));
        assert_eq!(
            registry.invoke("fork", &["1".to_string()]).await.unwrap(),
            crate::contracts::InvokeOutcome::Handled
        );
        assert_eq!(
            builtin_seen.lock().unwrap().as_slice(),
            [vec!["1".to_string()]]
        );
        // Neither competing Lua handler ran.
        assert!(entries.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn explicit_command_choice_selects_its_owner() {
        let dir = tempfile::tempdir().unwrap();
        let init = write_file(
            dir.path(),
            "init.lua",
            r#"mote.extensions.use("command.fork", "zeta") return {}"#,
        );
        let (appender, entries) = FakeAppender::new();
        let fork_source = |tag: &str| {
            format!(
                r#"return {{ setup = function()
                    mote.register_command("fork", function(_call)
                        mote.history.record_extension("{tag}", {{}})
                    end)
                end }}"#
            )
        };
        let loaded = load(
            Some(&init),
            bundled(&[
                ("alpha", &fork_source("alpha-fork")),
                ("zeta", &fork_source("zeta-fork")),
            ]),
        )
        .await
        .unwrap();
        assert_eq!(
            loaded
                .command_explicit_choices()
                .get("fork")
                .map(String::as_str),
            Some("zeta")
        );
        let registry = loaded.command_registry(
            BuiltinHandlers::default(),
            command_services(&loaded, None, Some(appender)),
        );
        assert_eq!(registry.definition("fork").unwrap().owner, "zeta");
        assert!(registry.conflicts().is_empty());
        registry.invoke("fork", &["0".to_string()]).await.unwrap();
        let recorded = entries.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        match &recorded[0] {
            Entry::Extension(entry) => assert_eq!(entry.kind, "zeta-fork"),
            other => panic!("expected extension entry, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn invalid_command_name_fails_setup_transactionally() {
        let loaded = load(
            None,
            bundled(&[(
                "bad-cmd",
                r#"return { setup = function()
                    mote.register_command("goal", function(_call) end)
                    mote.register_command("bad name", function(_call) end)
                end }"#,
            )]),
        )
        .await
        .unwrap();
        assert!(loaded.command_registrations().is_empty());
        assert!(loaded.diagnostics.iter().any(|diagnostic| {
            diagnostic.owner.as_deref() == Some("bad-cmd")
                && diagnostic.message.contains("invalid command name")
        }));
    }

    #[tokio::test]
    async fn frontend_command_dispatch_and_dot_complete_name_do_not_collide() {
        let (appender, entries) = FakeAppender::new();
        let loaded = load(
            None,
            bundled(&[(
                "stasher",
                r#"return { setup = function()
                    mote.register_command({ name = "stash", target = "frontend",
                        handler = function(call)
                            mote.history.record_extension("stash-ran", { draft = call.draft })
                            return call.draft .. " + popped"
                        end,
                        complete = function(_request) return { "pop", "push" } end })
                    mote.register_command({ name = "stash.complete", target = "frontend",
                        handler = function(_call)
                            mote.history.record_extension("stash-complete-ran", {})
                            return "replacement"
                        end })
                    mote.register_export("command.stash", {
                        complete = function(_request) return { "explicit" } end })
                end }"#,
            )]),
        )
        .await
        .unwrap();
        let registry = loaded.command_registry(
            BuiltinHandlers::default(),
            command_services(&loaded, None, Some(appender)),
        );
        assert!(registry.definition("stash").is_some());
        assert!(registry.definition("stash.complete").is_some());
        // `stash.complete` (a command) and the explicit
        // `command.stash.complete` export must not overwrite the
        // completer registered for `stash`.
        let factory = command_services(&loaded, None, None);
        assert_eq!(
            registry
                .complete_argument("stash", "", &[], factory())
                .await
                .unwrap(),
            ["pop", "push"]
        );
        // Frontend dispatch runs the handler with the draft and returns
        // its replacement draft.
        assert_eq!(
            registry
                .invoke_frontend("stash.complete", &[], Some("draft"))
                .await
                .unwrap(),
            crate::commands::FrontendInvokeOutcome::Handled {
                replacement_draft: Some("replacement".to_string()),
            }
        );
        assert_eq!(
            registry
                .invoke_frontend("stash", &[], Some("hello"))
                .await
                .unwrap(),
            crate::commands::FrontendInvokeOutcome::Handled {
                replacement_draft: Some("hello + popped".to_string()),
            }
        );
        // Session invocation of frontend commands stays unavailable and
        // records nothing further.
        assert_eq!(
            registry.invoke("stash", &[]).await.unwrap(),
            crate::contracts::InvokeOutcome::Unavailable
        );
        let recorded = entries.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        match (&recorded[0], &recorded[1]) {
            (Entry::Extension(first), Entry::Extension(second)) => {
                assert_eq!(first.kind, "stash-complete-ran");
                assert_eq!(second.kind, "stash-ran");
                assert_eq!(second.payload["draft"], json!("hello"));
            }
            other => panic!("expected extension entries, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn notify_validates_and_rate_limits_per_owner() {
        let loaded = load(
            None,
            bundled(&[(
                "chatty",
                r#"return { setup = function()
                    local bad_level = pcall(mote.ui.notify, "dropped", { level = "loud" })
                    local bad_text = pcall(mote.ui.notify, "")
                    mote.ui.notify("kept", { level = "warning" })
                    for i = 1, 10 do mote.ui.notify("n" .. i) end
                    assert(not bad_level and not bad_text)
                end }"#,
            )]),
        )
        .await
        .unwrap();
        let notices = loaded.take_notices();
        let texts: Vec<&str> = notices.iter().map(|n| n.text.as_str()).collect();
        assert!(!texts.contains(&"dropped"), "{texts:?}");
        let kept = notices.iter().find(|n| n.text == "kept").unwrap();
        assert_eq!(kept.level, "warning");
        assert_eq!(kept.owner.as_deref(), Some("chatty"));
        assert!(!kept.persist);
        // The window keeps 8 notices per owner (kept plus n1..n7). The rest
        // are dropped, and Mote posts one warning for the owner.
        let owned: Vec<&str> = notices
            .iter()
            .filter(|n| n.owner.as_deref() == Some("chatty"))
            .map(|n| n.text.as_str())
            .collect();
        assert_eq!(owned.len(), 8, "{owned:?}");
        assert!(!owned.contains(&"n10"));
        let warning = notices
            .iter()
            .find(|n| n.owner.is_none())
            .expect("one Mote warning for the dropped notices");
        assert_eq!(warning.level, "warning");
        assert!(warning.text.contains("chatty"), "{}", warning.text);
        assert_eq!(
            notices.iter().filter(|n| n.owner.is_none()).count(),
            1,
            "one warning per window"
        );
    }

    #[tokio::test]
    async fn request_refresh_delay_is_validated_and_queued_as_a_timer() {
        let loaded = load(
            None,
            bundled(&[(
                "timer",
                r#"return { setup = function()
                    mote.ui.request_refresh("<status>", 250)
                    assert(not pcall(mote.ui.request_refresh, "<status>", -1))
                end }"#,
            )]),
        )
        .await
        .unwrap();
        let timers = loaded.take_refresh_timers();
        assert_eq!(timers.len(), 1, "{timers:?}");
        assert_eq!(timers[0].owner, "timer");
        assert_eq!(timers[0].view_id, "<status>");
        assert_eq!(timers[0].delay_ms, 250);
    }

    /// `mote.ui.after` callbacks belong to their owner: the same key
    /// replaces, each owner is limited, nothing shows up as an action or an
    /// export, and a retired generation never runs.
    #[tokio::test]
    async fn after_callbacks_replace_by_key_are_limited_and_stay_private() {
        let source = r#"return { setup = function()
            mote.ui.after("same", 10, function() mote.ui.notify("old") end)
            mote.ui.after("same", 20, function() mote.ui.notify("new") end)
            mote.ui.after("broken", 0, function() error("boom") end)
            for i = 1, 30 do mote.ui.after("k" .. i, 1, function() end) end
            local over = pcall(mote.ui.after, "one too many", 1, function() end)
            local replaced = pcall(mote.ui.after, "k1", 1, function() end)
            assert(not over and replaced, "the limit counts keys")
            assert(not pcall(mote.ui.after, "far", 1e30, function() end))
            assert(not pcall(mote.ui.request_refresh, "<status>", 1e30))
        end }"#;
        let other = r#"return { setup = function()
            mote.ui.after("same", 1, function() mote.ui.notify("other owner") end)
        end }"#;
        let loaded = load(None, bundled(&[("timed", source), ("other", other)]))
            .await
            .unwrap();
        assert!(loaded.action_registrations().is_empty());
        let requests = loaded.take_after_requests();
        let mine: Vec<&AfterRequest> = requests.iter().filter(|r| r.owner == "timed").collect();
        assert_eq!(mine.len(), AFTER_LIMIT, "{mine:?}");
        let same: Vec<&&AfterRequest> = mine.iter().filter(|r| r.key == "same").collect();
        assert_eq!(same.len(), 1, "one pending per key");
        assert_eq!(same[0].delay_ms, 20, "the later time");

        // A request for the replaced registration does nothing.
        let stale = AfterRequest {
            id: same[0].id - 1,
            ..(*same[0]).clone()
        };
        loaded.run_after(&stale).await.unwrap();
        assert!(loaded.take_notices().is_empty());
        for request in requests.iter().filter(|r| r.key == "same") {
            loaded.run_after(request).await.unwrap();
        }
        let texts: Vec<String> = loaded.take_notices().into_iter().map(|n| n.text).collect();
        assert_eq!(texts.len(), 2, "{texts:?}");
        assert!(texts.contains(&"new".to_string()), "{texts:?}");
        assert!(texts.contains(&"other owner".to_string()), "{texts:?}");
        // It ran once; running it again does nothing.
        loaded.run_after(same[0]).await.unwrap();
        assert!(loaded.take_notices().is_empty());

        let broken = mine.iter().find(|r| r.key == "broken").unwrap();
        let fault = loaded.run_after(broken).await.unwrap_err();
        assert!(format!("{fault:?}").contains("boom"), "{fault:?}");

        // A reload or shutdown retires the generation.
        let pending = mine.iter().find(|r| r.key == "k2").unwrap();
        loaded.host.bump_generation();
        assert_eq!(loaded.run_after(pending).await, Err(Fault::Cancelled));
    }

    /// Providers are found whenever they are asked for, in one order, and only
    /// what plugins have published counts.
    #[tokio::test]
    async fn providers_are_the_published_functions_of_a_name_by_owner() {
        let provider = |body: &str| format!("return {{ setup = function() {body} end }}");
        let offer = |name: &str| {
            provider(&format!(
                "mote.register_export('rows', function(arg) return '{name} ' .. arg end)"
            ))
        };
        let reader = r#"
mote.register_export("probe", { read = function()
    local out = {}
    for _, provider in ipairs(mote.extensions.providers("rows")) do
        out[#out + 1] = provider.owner .. "=" .. provider.call("x")
    end
    return out
end })
"#;
        let table = provider("mote.register_export('deep', { rows = function() return 'no' end })");
        let value = provider("mote.register_export('rows', { 1 })");
        let command = provider("mote.register_command('rows', function() return 'no' end)");
        let failing = provider("mote.register_export('rows', function() end) error('no')");
        let late = provider(
            "mote.register_export('add', function() mote.register_export('rows', function(arg) return 'late ' .. arg end) end)",
        );
        let (z, a) = (offer("z"), offer("a"));
        let loaded = load(
            None,
            bundled(&[
                ("probe", reader),
                ("z", &z),
                ("a", &a),
                ("table", &table),
                ("value", &value),
                ("command", &command),
                ("failing", &failing),
                ("late", &late),
            ]),
        )
        .await
        .unwrap();
        assert_eq!(
            probe(&loaded, "read", vec![]).await,
            json!(["a=a x", "z=z x"])
        );
        call_ok(&loaded, "late", "add", CallbackKind::Export, vec![]).await;
        assert_eq!(
            probe(&loaded, "read", vec![]).await,
            json!(["a=a x", "late=late x", "z=z x"])
        );
    }

    fn notice_texts(loaded: &Loaded) -> Vec<String> {
        let notices = loaded.take_notices().into_iter();
        notices.map(|notice| notice.text).collect()
    }

    /// `mote.timers.after` runs without a frontend. The clock is virtual:
    /// waiting moves it.
    #[tokio::test(start_paused = true)]
    async fn runtime_timers_fire_by_owner_and_key_without_a_frontend() {
        let source = r#"return { setup = function()
            mote.timers.after("same", 10, function() mote.ui.notify("old") end)
            mote.timers.after("same", 20, function() mote.ui.notify("new") end)
            mote.ui.after("same", 5, function() mote.ui.notify("other clock") end)
            mote.timers.after("broken", 0, function() error("boom") end)
            local count = 0
            local function again()
                count = count + 1
                mote.json.array()
                mote.ui.notify("again " .. count)
                if count < 3 then mote.timers.after("again", 100, again) end
                mote.promise():wait(1)
                mote.ui.notify("rest " .. count)
            end
            mote.timers.after("again", 100, again)
            for i = 1, 29 do mote.timers.after("k" .. i, 5000, function() end) end
            local over = pcall(mote.timers.after, "one too many", 1, function() end)
            assert(not over and pcall(mote.timers.after, "k1", 5000, function() end), "the limit counts keys")
            for _, wrong in ipairs({ { "", 1 }, { "x", -1 }, { "x", 1e30 }, { 7, 1 } }) do
                assert(not pcall(mote.timers.after, wrong[1], wrong[2], function() end))
            end
            assert(not pcall(mote.timers.after, "x", 1, "no function"))
        end }"#;
        let other = r#"return { setup = function()
            mote.timers.after("same", 15, function() mote.ui.notify("other owner") end)
        end }"#;
        let failing = r#"return { setup = function()
            mote.timers.after("never", 1, function() mote.ui.notify("leaked") end)
            mote.ui.after("never", 1, function() mote.ui.notify("leaked") end)
            error("no")
        end }"#;
        let plugins = [("timed", source), ("other", other), ("failing", failing)];
        let loaded = load(None, bundled(&plugins)).await.unwrap();
        let frontend = loaded.take_after_requests();
        assert_eq!(
            frontend.len(),
            1,
            "a failed setup leaves none: {frontend:?}"
        );

        tokio::time::sleep(Duration::from_millis(12)).await;
        assert!(notice_texts(&loaded).is_empty());
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert_eq!(notice_texts(&loaded), ["other owner"]);
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert_eq!(notice_texts(&loaded), ["new"]);
        loaded.run_after(&frontend[0]).await.unwrap();
        assert_eq!(notice_texts(&loaded), ["other clock"]);

        // A callback may use its own key again, and still finish.
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(
            notice_texts(&loaded),
            [
                "again 1", "rest 1", "again 2", "rest 2", "again 3", "rest 3"
            ]
        );
        let failures = loaded.live_diagnostics();
        assert!(
            failures.iter().any(|problem| {
                problem.owner.as_deref() == Some("timed")
                    && problem.message.contains("callback for 'broken' failed")
            }),
            "{failures:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn runtime_timers_end_with_their_generation() {
        let source = r#"
mote.register_export("probe", {
    arm = function() mote.timers.after("late", 50, function() mote.ui.notify("late") end) end,
})
"#;
        let loaded = load(None, bundled(&[("probe", source)])).await.unwrap();
        probe(&loaded, "arm", vec![]).await;
        assert_eq!(loaded.shared.timers.lock().unwrap().waiting.len(), 1);
        loaded.host.bump_generation();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(notice_texts(&loaded).is_empty());

        // Nothing a timer holds keeps closed plugins loaded.
        let loaded = load(None, bundled(&[("probe", source)])).await.unwrap();
        probe(&loaded, "arm", vec![]).await;
        let shared = Arc::downgrade(&loaded.shared);
        drop(loaded);
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert!(shared.upgrade().is_none());
    }

    #[tokio::test]
    async fn a_caught_failure_keeps_its_category_and_code() {
        let source = r#"
local function caught(...)
    local ok, err = pcall(...)
    assert(not ok)
    local failure = mote.errors.of(err)
    return failure and { failure.category, failure.code or "none", failure.message, tostring(err) } or "none"
end
mote.register_export("probe", {
    record = function() return caught(mote.history.record_extension, "k", {}) end,
    again = function()
        return caught(function()
            local ok, err = pcall(mote.history.record_extension, "k", {})
            error(err, 0)
        end)
    end,
    own = function() return caught(error, "record_extension failed: busy") end,
    wrong = function() return { mote.errors.of(nil) == nil, mote.errors.of({}) == nil } end,
    uncaught = function() mote.history.record_extension("k", {}) end,
})
"#;
        let loaded = load(None, bundled(&[("probe", source)])).await.unwrap();
        let ask = async |name: &str, fault: Fault| {
            let mut services = HostServices::new(
                loaded.host.generation(),
                loaded.host.cancel_token(),
                Arc::new(CharEstimator),
            );
            services.appender = Some(crate::context::fn_appender(move |_| {
                let fault = fault.clone();
                Box::pin(async move { Err(fault) })
            }));
            let request = InvokeRequest::new(
                loaded.host.generation(),
                loaded.host.cancel_token(),
                "probe",
                format!("probe.{name}"),
                CallbackKind::Export,
                vec![],
            );
            loaded.host.invoke(request.with_services(services)).await
        };
        use crate::contracts::{ModelError, Stop};
        let refused = ModelError::with_code(Stop::Failed, "some_code", "the reason");
        for (fault, category, code, text) in [
            (Fault::Busy, "busy", "none", "a turn is running"),
            (Fault::StaleTurn, "stale_turn", "none", "the turn has ended"),
            (Fault::Cancelled, "cancelled", "none", "cancelled"),
            (
                Fault::Save("full".into()),
                "save",
                "none",
                "save failed: full",
            ),
            (
                Fault::Model(refused),
                "model",
                "some_code",
                "model: failed (some_code): the reason",
            ),
        ] {
            for name in ["record", "again"] {
                let found = ask(name, fault.clone()).await.unwrap();
                let message = format!("record_extension failed: {text}");
                assert_eq!(found[0], category, "{name}");
                assert_eq!(found[1], code, "{name}");
                assert_eq!(found[2], message.as_str(), "{name}");
                assert!(found[3].as_str().unwrap().contains(&message), "{found}");
            }
        }
        assert_eq!(ask("own", Fault::Busy).await.unwrap(), "none");
        assert_eq!(
            ask("wrong", Fault::Busy).await.unwrap(),
            json!([true, true])
        );
        let Err(Fault::Extension { message, .. }) = ask("uncaught", Fault::Busy).await else {
            panic!("it is raised");
        };
        assert!(message.contains("a turn is running"), "{message}");
    }

    // ---- Phase 6A: views, actions, editor, autocomplete ----

    #[tokio::test]
    async fn views_and_actions_register_refresh_and_rollback() {
        let loaded = load(
            None,
            bundled(&[
                (
                    "good",
                    r#"return { setup = function()
                        mote.register_view({ id = "status", area = "sidebar", focusable = true,
                            render = function(who) return { lines = { "hi " .. (who or "?") } } end })
                        mote.register_action("refresh-now", function() return "refreshed" end,
                            { view = "status", scope = "global", shortcut = "ctrl-r", priority = 3 })
                        mote.ui.request_refresh("status")
                        mote.ui.request_refresh("status")
                    end }"#,
                ),
                (
                    "bad",
                    r#"return { setup = function()
                        mote.register_view("doomed", function() return {} end)
                        error("boom")
                    end }"#,
                ),
            ]),
        )
        .await
        .unwrap();
        // Failed setup rolled back its view; the good owner committed.
        let views = loaded.view_registrations();
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].owner, "good");
        assert_eq!(views[0].view_id, "status");
        assert_eq!(views[0].area, "sidebar");
        assert!(views[0].focusable);
        assert_eq!(views[0].export, "view.status.render");
        assert!(
            loaded
                .live_diagnostics()
                .iter()
                .any(|d| d.owner.as_deref() == Some("bad"))
        );
        let actions = loaded.action_registrations();
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].scope, ActionScope::Global);
        assert_eq!(actions[0].shortcut.as_deref(), Some("ctrl-r"));
        assert_eq!(actions[0].priority, 3);
        // Two setup-time refresh requests coalesced into one.
        let drained = loaded.drain_refresh_requests();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].view_id, "status");
        // Render + action invoke through the host with revisions.
        let snap = loaded
            .refresh_view("good", "status", vec![json!("x")], None)
            .await
            .unwrap();
        assert_eq!(snap.tree, json!({"lines": ["hi x"]}));
        assert_eq!(snap.revision, 1);
        let snap2 = loaded
            .refresh_view("good", "status", vec![json!("y")], None)
            .await
            .unwrap();
        assert_eq!(snap2.revision, 2);
        assert_eq!(
            loaded
                .invoke_action("good", "refresh-now", vec![], None)
                .await
                .unwrap(),
            json!("refreshed")
        );
        // Unregistered targets never reach Lua.
        assert!(matches!(
            loaded.refresh_view("bad", "doomed", vec![], None).await,
            Err(Fault::Invalid(_))
        ));
        assert!(matches!(
            loaded.invoke_action("good", "nope", vec![], None).await,
            Err(Fault::Invalid(_))
        ));
    }

    #[tokio::test]
    async fn editor_and_autocomplete_selection_conflicts_and_invokes() {
        let loaded = load(
            None,
            bundled(&[(
                "solo",
                r#"return { setup = function()
                    mote.register_editor(function(key) return { handled = true, key = key } end)
                    mote.register_autocomplete_contributor("words", function() return { "alpha" } end)
                    mote.register_autocomplete_filter(function(items) return items end)
                    mote.register_autocomplete_ranker(function(items) return items end)
                end }"#,
            )]),
        )
        .await
        .unwrap();
        assert_eq!(
            loaded.selected_editor().map(|e| e.owner),
            Some("solo".to_string())
        );
        assert_eq!(
            loaded.selected_ranker().map(|r| r.owner),
            Some("solo".to_string())
        );
        assert_eq!(loaded.autocomplete_contributors().len(), 1);
        assert_eq!(loaded.autocomplete_filters().len(), 1);
        let handled = loaded
            .handle_editor_input(vec![json!("tab")], None)
            .await
            .unwrap();
        assert_eq!(handled, Some(json!({"handled": true, "key": "tab"})));
        let contributor = loaded.autocomplete_contributors()[0].clone();
        assert_eq!(
            loaded
                .invoke_autocomplete_contributor(&contributor, vec![], None)
                .await
                .unwrap(),
            json!(["alpha"])
        );
        let filter = loaded.autocomplete_filters()[0].clone();
        assert_eq!(
            loaded
                .invoke_autocomplete_filter(&filter, vec![json!(["a"])], None)
                .await
                .unwrap(),
            json!(["a"])
        );
        assert_eq!(
            loaded
                .invoke_autocomplete_ranker(vec![json!(["a", "b"])], None)
                .await
                .unwrap(),
            Some(json!(["a", "b"]))
        );

        // Ambiguous exclusive roles: no selection, diagnostic, never
        // a load-order tiebreak.
        let conflicted = load(
            None,
            bundled(&[
                ("ed-a", r#"return { setup = function() mote.register_editor(function() return "a" end) end }"#),
                ("ed-b", r#"return { setup = function() mote.register_editor(function() return "b" end) end }"#),
                ("rk-a", r#"return { setup = function() mote.register_autocomplete_ranker(function(x) return x end) end }"#),
                ("rk-b", r#"return { setup = function() mote.register_autocomplete_ranker(function(x) return x end) end }"#),
            ]),
        )
        .await
        .unwrap();
        assert!(conflicted.selected_editor().is_none());
        assert!(conflicted.selected_ranker().is_none());
        assert!(
            conflicted
                .handle_editor_input(vec![], None)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            conflicted
                .invoke_autocomplete_ranker(vec![], None)
                .await
                .unwrap()
                .is_none()
        );
        let messages: Vec<String> = conflicted
            .live_diagnostics()
            .iter()
            .map(|d| d.message.clone())
            .collect();
        assert!(
            messages.iter().any(|m| m.contains("composer.editor")),
            "{messages:?}"
        );
        assert!(
            messages.iter().any(|m| m.contains("autocomplete.ranker")),
            "{messages:?}"
        );
    }

    #[tokio::test]
    async fn pending_render_and_refresh_are_generation_isolated() {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let view: Arc<dyn HistoryView> = FakeView::blocked_view(
            Arc::new(Mutex::new(Some(entered_tx))),
            Arc::new(Mutex::new(Some(release_rx))),
        );
        let loaded = Arc::new(
            load(
                None,
                bundled(&[(
                    "panel",
                    r#"return { setup = function()
                        mote.register_view("status", function()
                            local records = mote.history.read(1, 1)
                            return { lines = { records[1].entry } }
                        end)
                        mote.register_export("panel", {
                            kick = function() mote.ui.request_refresh("status"); return "kicked" end,
                        })
                    end }"#,
                )]),
            )
            .await
            .unwrap(),
        );
        // A refresh queued in the current generation drains...
        assert_eq!(
            call_ok(&loaded, "panel", "panel.kick", CallbackKind::Export, vec![]).await,
            json!("kicked")
        );
        assert_eq!(loaded.drain_refresh_requests().len(), 1);
        // ...but one queued before a bump is discarded after it.
        assert_eq!(
            call_ok(&loaded, "panel", "panel.kick", CallbackKind::Export, vec![]).await,
            json!("kicked")
        );
        let spawner = loaded.clone();
        let generation_1 = loaded.host.generation();
        let mut services = HostServices::new(
            generation_1,
            loaded.host.cancel_token(),
            Arc::new(CharEstimator),
        );
        services.history = Some(view);
        let pending = tokio::spawn(async move {
            spawner
                .refresh_view("panel", "status", vec![], Some(services))
                .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(10), entered_rx)
            .await
            .expect("render should reach its history read")
            .unwrap();
        loaded.host.bump_generation();
        let _ = release_tx.send(());
        let stale = pending.await.unwrap();
        assert!(
            matches!(stale, Err(Fault::Cancelled)),
            "pending render across bump: {stale:?}"
        );
        assert!(loaded.drain_refresh_requests().is_empty());
    }

    #[tokio::test]
    async fn a_promise_gives_one_callback_what_another_has() {
        let source = r#"return { setup = function()
            local promise = mote.promise()
            assert(not pcall(function() promise:wait() end))
            mote.register_export("p", {
                wait = function() return promise:wait() end,
                short = function() return { promise:wait(1) == nil, promise:value() == nil } end,
                resolve = function() return { promise:resolve({ n = 7 }), promise:resolve("late") } end,
                value = function() return promise:value() end,
                bare = function() local p = mote.promise() p:resolve() return p:wait() end,
            })
        end }"#;
        let loaded = load(None, bundled(&[("user", source)])).await.unwrap();
        let call = |name: &str| {
            let (loaded, export) = (&loaded, format!("p.{name}"));
            async move { call_ok(loaded, "user", &export, CallbackKind::Export, vec![]).await }
        };
        assert_eq!(call("short").await, json!([true, true]));
        let both = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            call("resolve").await
        };
        let (first, second, given) = tokio::join!(call("wait"), call("wait"), both);
        assert_eq!(given, json!([true, false]));
        assert_eq!((first, second), (json!({"n": 7}), json!({"n": 7})));
        assert_eq!(call("value").await, json!({"n": 7}));
        assert_eq!(call("bare").await, json!(true));
    }

    /// A call that nobody waits for any more gives back its turn at the
    /// database. Without that, the next save of a session could wait forever.
    #[tokio::test]
    async fn a_dropped_call_ends_at_once() {
        let folder = tempfile::tempdir().unwrap();
        let source = r#"return { setup = function()
            local db
            local started, closed = 0, 0
            mote.register_export("db", {
                open = function() db = mote.sqlite.open("PATH") end,
                query = function()
                    started = started + 1
                    local mark <close> = setmetatable({}, { __close = function() closed = closed + 1 end })
                    return db:query_one("SELECT 1 AS one").one
                end,
                started = function() return started end,
                closed = function() return closed end,
            })
        end }"#
            .replace("PATH", folder.path().join("x.sqlite3").to_str().unwrap());
        let loaded = load(None, bundled(&[("user", &source)])).await.unwrap();
        let call = |name: &'static str| {
            let export = format!("db.{name}");
            let loaded = &loaded;
            Box::pin(
                async move { call_ok(loaded, "user", &export, CallbackKind::Export, vec![]).await },
            )
        };
        call("open").await;
        for dropped in 1..=20 {
            // One has the database, the other waits for it.
            let (mut first, mut second) = (call("query"), call("query"));
            assert!(futures_util::poll!(&mut first).is_pending());
            assert!(futures_util::poll!(&mut second).is_pending());
            assert_eq!(call("started").await, json!(3 * dropped - 1));
            drop((first, second));
            let next = tokio::time::timeout(Duration::from_secs(5), call("query")).await;
            assert_eq!(next.expect("the database is free"), json!(1));
            assert_eq!(call("closed").await, json!(3 * dropped));
        }
    }

    #[tokio::test]
    async fn wait_for_refresh_wakes_without_missed_wake() {
        use std::task::Poll;
        let loaded = Arc::new(
            load(
                None,
                bundled(&[
                    (
                        "panel",
                        r#"return { setup = function()
                            mote.register_view("status", function() return { lines = {} } end)
                            mote.register_export("panel", {
                                kick = function() mote.ui.request_refresh("status"); return "kicked" end,
                            })
                        end }"#,
                    ),
                    (
                        "doomed",
                        r#"return { setup = function()
                            mote.ui.request_refresh("status")
                            error("boom")
                        end }"#,
                    ),
                ]),
            )
            .await
            .unwrap(),
        );
        // Rolled-back setup never queued: a single poll stays pending
        // (deterministic, no wall-clock negative waits).
        let mut wait = Box::pin(loaded.wait_for_refresh());
        assert!(
            matches!(futures_util::poll!(&mut wait), Poll::Pending),
            "rolled-back refresh must not wake"
        );
        assert!(loaded.drain_refresh_requests().is_empty());
        // Producer first: two kicks coalesce; the waiter returns true
        // without draining — the requests stay for the drainer.
        for _ in 0..2 {
            assert_eq!(
                call_ok(&loaded, "panel", "panel.kick", CallbackKind::Export, vec![]).await,
                json!("kicked")
            );
        }
        assert!(
            matches!(futures_util::poll!(&mut wait), Poll::Ready(true)),
            "queued refresh should complete the waiter immediately"
        );
        let drained = loaded.drain_refresh_requests();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].generation, loaded.host.generation());
        // Parked waiter, then a kick completes it with true.
        let mut wait = Box::pin(loaded.wait_for_refresh());
        assert!(matches!(futures_util::poll!(&mut wait), Poll::Pending));
        assert_eq!(
            call_ok(&loaded, "panel", "panel.kick", CallbackKind::Export, vec![]).await,
            json!("kicked")
        );
        assert!(matches!(futures_util::poll!(&mut wait), Poll::Ready(true)));
        assert_eq!(loaded.drain_refresh_requests().len(), 1);
        // Retirement wakes a parked waiter with false, even though
        // no refresh notification ever fires for it.
        let mut wait = Box::pin(loaded.wait_for_refresh());
        assert!(matches!(futures_util::poll!(&mut wait), Poll::Pending));
        loaded.host.bump_generation();
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(10), &mut wait).await,
            Ok(false),
            "retired generation must resolve the waiter false"
        );
        // Generation isolation: a pre-bump request is not delivered
        // to a post-bump waiter; a fresh kick wakes it, and the
        // drain contains only the current-generation request.
        assert_eq!(
            call_ok(&loaded, "panel", "panel.kick", CallbackKind::Export, vec![]).await,
            json!("kicked")
        );
        loaded.host.bump_generation();
        let mut wait = Box::pin(loaded.wait_for_refresh());
        assert!(
            matches!(futures_util::poll!(&mut wait), Poll::Pending),
            "stale-generation request must not complete the waiter"
        );
        assert_eq!(
            call_ok(&loaded, "panel", "panel.kick", CallbackKind::Export, vec![]).await,
            json!("kicked")
        );
        assert!(matches!(futures_util::poll!(&mut wait), Poll::Ready(true)));
        let drained = loaded.drain_refresh_requests();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].generation, loaded.host.generation());
    }
}

#[cfg(test)]
mod effort_api_tests {
    use super::*;
    use crate::contracts::EFFORT_OWNER;
    use crate::contracts::{
        EffortChange, EffortControl, EffortState, EffortStatus, Pending, ResultOf,
    };
    use crate::effort::{EffortChoice, EffortLevel, EffortSupport, NativeEffort, ResolvedEffort};

    struct Recorder {
        sets: std::sync::Mutex<Vec<EffortChoice>>,
    }

    impl EffortControl for Recorder {
        fn status(&self) -> Pending<'_, ResultOf<EffortStatus>> {
            Box::pin(async move {
                Ok(EffortStatus {
                    state: EffortState {
                        selected: EffortChoice::Level(EffortLevel::Low),
                        pending: None,
                        active: None,
                    },
                    support: EffortSupport::validated(vec![EffortLevel::Low, EffortLevel::High])
                        .unwrap(),
                    next: ResolvedEffort {
                        requested: EffortChoice::Level(EffortLevel::Low),
                        effective: Some(EffortLevel::Low),
                        native: NativeEffort::Level(EffortLevel::Low),
                        output_reserve: 0,
                        adjustment: None,
                    },
                })
            })
        }
        fn set(&self, choice: EffortChoice) -> Pending<'_, ResultOf<EffortChange>> {
            Box::pin(async move {
                self.sets.lock().unwrap().push(choice);
                Ok(EffortChange::Recorded(7))
            })
        }
        fn cycle(&self) -> Pending<'_, ResultOf<EffortChange>> {
            Box::pin(async move { Ok(EffortChange::Unchanged) })
        }
    }

    const EFFORT_PLUGIN: &str = r#"return { setup = function()
        mote.register_action("probe", function(_ctx)
            local status = mote.effort.get()
            return status.support .. " " .. status.requested .. " " .. status.report
        end, { scope = "global", shortcut = "f7" })
        mote.register_action("strict", function(_ctx)
            return mote.effort.set("turbo")
        end, { scope = "global", shortcut = "f8" })
        mote.register_action("select", function(_ctx)
            return mote.effort.set("high")
        end, { scope = "global", shortcut = "f9" })
    end }"#;

    #[tokio::test]
    async fn lua_effort_api_reads_status_and_sets_through_the_session_control() {
        let loaded = load(None, vec![("test.effort".into(), EFFORT_PLUGIN.into())])
            .await
            .unwrap();
        let recorder = Arc::new(Recorder {
            sets: std::sync::Mutex::new(Vec::new()),
        });
        let factory_control = recorder.clone();
        loaded.set_action_services(Arc::new(move || {
            let mut services = HostServices::new(1, CancelToken::new(), Arc::new(CharEstimator));
            services.effort = Some(factory_control.clone());
            services
        }));

        let probe = loaded
            .invoke_action("test.effort", "probe", vec![json!({})], None)
            .await
            .unwrap();
        let text = probe.as_str().unwrap();
        assert!(text.starts_with("levels low "), "{text}");
        assert!(text.contains("effort: requested low"), "{text}");

        // A refusal raises a Lua error carrying the Rust message.
        let strict = loaded
            .invoke_action("test.effort", "strict", vec![json!({})], None)
            .await;
        assert!(strict.is_err(), "unknown effort must fail");
        assert!(
            format!("{strict:?}").contains("unknown effort"),
            "{strict:?}"
        );

        let selected = loaded
            .invoke_action("test.effort", "select", vec![json!({})], None)
            .await
            .unwrap();
        assert_eq!(selected, json!(true));
        assert_eq!(
            recorder.sets.lock().unwrap().as_slice(),
            &[EffortChoice::Level(EffortLevel::High)]
        );
    }

    #[tokio::test]
    async fn plugins_cannot_claim_the_reserved_effort_owner() {
        let loaded = load(None, vec![(EFFORT_OWNER.into(), EFFORT_PLUGIN.into())])
            .await
            .unwrap();
        assert!(
            loaded
                .action_registrations()
                .iter()
                .all(|action| action.owner != EFFORT_OWNER),
            "the reserved owner registers nothing"
        );
        assert!(
            loaded
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains("reserved effort namespace")),
            "{:?}",
            loaded.diagnostics
        );
    }
}
