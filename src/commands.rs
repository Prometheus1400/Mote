//! Shared command registry: one definition set drives discovery,
//! argument completion and invocation for every client (terminal,
//! headless, frontend). Phase 3B; the invocation contract lives in
//! [`crate::contracts`] ([`CommandHandler`],
//! [`InvokeOutcome`]) and the attach
//! point is `Session::set_command_handler` in `crate::session`.
//!
//! Resolution follows decisions 0068/0069/0042 via the shared pure
//! helper in `crate::extensions`: every command name is an exclusive
//! role (`command.<name>`). An explicit `mote.extensions.use("command.<name>", owner)`
//! choice wins; a sole plugin registration replaces even a built-in
//! automatically; several competing registrations keep the built-in when
//! one exists and otherwise activate none — both cases are reported as a
//! [`CommandConflict`] plus a diagnostic naming the command and owners.
//! Load/registration order never decides.
//!
//! Invocation creates no chat entry and starts no turn by itself: a
//! handler runs (a bound life-cycle closure for built-ins, the plugin's
//! Lua callback with `HostServices` for plugin commands) and any state
//! saving or work-starting is that handler's explicit business. Commands
//! whose [`CommandTarget`] is `Frontend` are dispatchable only by a
//! frontend that owns the UI surface, through
//! [`CommandRegistry::invoke_frontend`]; through a session handler they
//! keep reporting [`InvokeOutcome::Unavailable`] (a headless session has
//! no composer to restore a draft into, for example).
//!
//! Cycles: the registry installed on a session must not strongly capture
//! that same session (through the services factory or a life-cycle
//! closure) — capture a `Weak<Session>` or an out-of-session cell holding
//! the current session instead, upgrading per call.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::contracts::{CommandHandler, Fault, InvokeOutcome, JsonValue, Pending, ResultOf};
use crate::extensions::resolve_role;
use crate::extensions::runtime::{CallbackKind, HostHandle, HostServices, InvokeRequest};
use crate::providers::effort::{EffortChoice, EffortLevel};
use crate::tools::mcp::hub::Action;

/// Parse an effort choice as written on the command line or in `/effort`:
/// `default` (provider default) or one of the level names. Trimmed and
/// case-insensitive; anything else is an error naming the valid values.
pub fn parse_effort_choice(text: &str) -> anyhow::Result<EffortChoice> {
    let value = text.trim().to_ascii_lowercase();
    let level = match value.as_str() {
        "default" => return Ok(EffortChoice::ProviderDefault),
        "off" => EffortLevel::Off,
        "minimal" => EffortLevel::Minimal,
        "low" => EffortLevel::Low,
        "medium" => EffortLevel::Medium,
        "high" => EffortLevel::High,
        "xhigh" => EffortLevel::XHigh,
        "max" => EffortLevel::Max,
        "" => {
            anyhow::bail!(
                "effort needs a level: default, off, minimal, low, medium, high, xhigh or max"
            );
        }
        other => {
            anyhow::bail!(
                "unknown effort `{other}`: use default, off, minimal, low, medium, high, xhigh or max"
            );
        }
    };
    Ok(EffortChoice::Level(level))
}

/// One parsed `/effort` invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffortCommand {
    /// `/effort`: show requested, effective and available levels.
    Show,
    /// `/effort LEVEL|default`: session-only selection.
    Set(EffortChoice),
    /// `/effort save LEVEL|default`: global saved default.
    SaveDefault(EffortChoice),
    /// `/effort save-model LEVEL|default`: default for the active model.
    SaveModel(EffortChoice),
}

pub const EFFORT_USAGE: &str =
    "usage: /effort [LEVEL|default | save LEVEL|default | save-model LEVEL|default]";

/// Parse the arguments after `/effort`. Errors are status text; the
/// caller never writes them into the draft.
pub fn parse_effort_command(arguments: &[String]) -> anyhow::Result<EffortCommand> {
    match arguments {
        [] => Ok(EffortCommand::Show),
        [word] if word.eq_ignore_ascii_case("save") || word.eq_ignore_ascii_case("save-model") => {
            Err(anyhow::anyhow!(
                "/effort {word} needs a level; {EFFORT_USAGE}"
            ))
        }
        [word, value] if word.eq_ignore_ascii_case("save") => {
            Ok(EffortCommand::SaveDefault(parse_effort_choice(value)?))
        }
        [word, value] if word.eq_ignore_ascii_case("save-model") => {
            Ok(EffortCommand::SaveModel(parse_effort_choice(value)?))
        }
        [value] => Ok(EffortCommand::Set(parse_effort_choice(value)?)),
        _ => Err(anyhow::anyhow!(EFFORT_USAGE)),
    }
}

/// Short label for a choice: `default` or the level name.
pub fn effort_choice_label(choice: EffortChoice) -> String {
    choice.to_string()
}

/// Label for a resolved effort: the effective level, or the requested
/// choice when the provider default applies.
fn resolved_label(resolved: &crate::providers::effort::ResolvedEffort) -> String {
    match resolved.effective {
        Some(level) => effort_choice_label(EffortChoice::Level(level)),
        None => effort_choice_label(resolved.requested),
    }
}

/// The compact effort badge shown beside the model in live status, or
/// `None` when there is nothing to show. Text only; border colour is
/// never the sole signal. Forms: `medium`, `medium · next high`,
/// `high (using medium)`, `high (fixed)`, and explanations for routes
/// without effort support.
pub fn effort_badge(
    state: &crate::contracts::EffortState,
    support: &crate::providers::effort::EffortSupport,
    next: &crate::providers::effort::ResolvedEffort,
) -> Option<String> {
    use crate::providers::effort::EffortSupport;
    match support {
        EffortSupport::Unknown => return Some("effort unknown on this route".to_string()),
        EffortSupport::Unsupported => return Some("effort unsupported".to_string()),
        EffortSupport::Levels(levels) if levels.levels().len() == 1 => {
            let only = levels.levels()[0];
            return Some(format!(
                "{} (fixed)",
                effort_choice_label(EffortChoice::Level(only))
            ));
        }
        EffortSupport::Levels(_) => {}
    }
    let shown = state.active.clone().unwrap_or_else(|| next.clone());
    let mut text = if shown.adjustment.is_some() && shown.effective.is_some() {
        format!(
            "{} (using {})",
            effort_choice_label(shown.requested),
            resolved_label(&shown)
        )
    } else {
        resolved_label(&shown)
    };
    if let Some(pending) = state.pending {
        text = format!("{text} · next {}", effort_choice_label(pending));
    } else if let Some(active) = &state.active
        && active.effective != next.effective
    {
        text = format!("{text} · next {}", resolved_label(next));
    }
    Some(text)
}

/// Report for `/effort`: requested, effective, any save in flight, the
/// fallback note, and the levels available on this route.
pub fn effort_status_report(status: &crate::contracts::EffortStatus) -> String {
    use crate::providers::effort::EffortSupport;
    let requested = effort_choice_label(status.state.selected);
    let effective = resolved_label(&status.next);
    let available = match &status.support {
        EffortSupport::Unknown => "unknown on this route".to_string(),
        EffortSupport::Unsupported => "not supported on this route".to_string(),
        EffortSupport::Levels(levels) => levels
            .levels()
            .iter()
            .map(|level| effort_choice_label(EffortChoice::Level(*level)))
            .collect::<Vec<_>>()
            .join(", "),
    };
    let mut text = format!("effort: requested {requested} · effective {effective}");
    if let Some(pending) = status.state.pending {
        text.push_str(&format!(" · saving {}", effort_choice_label(pending)));
    }
    if let Some(note) = &status.next.adjustment {
        text.push_str(&format!(" · {note}"));
    }
    text.push_str(&format!(" · available: {available}"));
    text
}

/// Owner attributed to the built-in registrations.
pub const BUILTIN_OWNER: &str = "builtin";

/// Built-in command names (without the leading `/`).
pub const COMMAND_FORK: &str = "fork";
pub const COMMAND_COMPACT: &str = "compact";
pub const COMMAND_RELOAD: &str = "reload";
pub const COMMAND_MODELS: &str = "models";
pub const COMMAND_MODEL: &str = "model";
pub const COMMAND_LOGIN: &str = "login";
pub const COMMAND_LOGOUT: &str = "logout";
pub const COMMAND_THEME: &str = "theme";
pub const COMMAND_HELP: &str = "help";
pub const COMMAND_EFFORT: &str = "effort";
pub const COMMAND_HISTORY: &str = "history";
pub const COMMAND_PLUGINS: &str = "plugins";
pub const COMMAND_PROMPT: &str = "prompt";
pub const COMMAND_RESUME: &str = "resume";
pub const COMMAND_REWIND: &str = "rewind";
pub const COMMAND_NEW: &str = "new";
pub const COMMAND_NAME: &str = "name";
pub const COMMAND_SESSION: &str = "session";
pub const COMMAND_QUIT: &str = "quit";
pub const COMMAND_EXIT: &str = "exit";
pub const COMMAND_RETRY: &str = "retry";
pub const COMMAND_MCP: &str = "mcp";

/// A built-in command handled by the terminal's provider controls.
///
/// Keep provider command recognition here so dispatch and restrictions use
/// the same closed set as the command registry's built-in names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderCommand {
    Models,
    Model,
    Login,
    Logout,
    Effort,
}

impl ProviderCommand {
    /// Classify a command name without its leading slash.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            COMMAND_MODELS => Some(Self::Models),
            COMMAND_MODEL => Some(Self::Model),
            COMMAND_LOGIN => Some(Self::Login),
            COMMAND_LOGOUT => Some(Self::Logout),
            COMMAND_EFFORT => Some(Self::Effort),
            _ => None,
        }
    }
}

/// Why a command that would drop the messages in the queue does not run, or
/// `None` when nothing is queued.
pub fn queued_would_be_lost(queued: usize) -> Option<String> {
    let messages = if queued == 1 { "message" } else { "messages" };
    (queued > 0).then(|| {
        format!(
            "{queued} queued {messages} would be lost · /resume-followups runs, \
             /remove-followup drops"
        )
    })
}

/// Exclusive-role name for one command, e.g. `command.fork`. Explicit
/// choices are configured with `mote.extensions.use("command.fork", "<owner>")`.
pub fn command_role(name: &str) -> String {
    format!("command.{}", normalize_command_name(name))
}

/// The host's key for a command handler. Handler and completer keys live in
/// separate NUL-tagged namespaces, so a command literally named
/// `foo.complete` cannot overwrite `foo`'s completer. Command names cannot contain NUL (a control character), so
/// the tags are unambiguous.
pub fn command_handler_export(name: &str) -> String {
    format!("command\u{0}handler\u{0}{}", normalize_command_name(name))
}

/// The host's key for a command's dynamic completer; see
/// [`command_handler_export`].
pub fn command_complete_export(name: &str) -> String {
    format!("command\u{0}complete\u{0}{}", normalize_command_name(name))
}

/// Outcome of a frontend-target invocation (see
/// [`CommandRegistry::invoke_frontend`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrontendInvokeOutcome {
    /// The handler ran. `replacement_draft` is the draft the frontend
    /// should replace its composer text with, when the handler returned
    /// one (a string, or a `{draft = ...}` table); `None` keeps the
    /// current draft untouched.
    Handled { replacement_draft: Option<String> },
    /// The command exists but needs arguments the caller did not supply;
    /// no handler ran.
    MissingArgs,
    /// No enabled frontend-target registration for the name, or no
    /// dispatcher wired.
    Unavailable,
}

/// Normalize a spoken command name for lookup/registration: surrounding
/// whitespace and one leading `/` are stripped.
pub fn normalize_command_name(name: &str) -> String {
    name.trim()
        .strip_prefix('/')
        .unwrap_or(name.trim())
        .to_string()
}

/// What follows the `/` when `draft` is a command. No command name holds a
/// second `/`, so a message that starts with a path is not one.
pub fn command_text(draft: &str) -> Option<&str> {
    let command = draft.strip_prefix('/')?;
    let name = command.split_whitespace().next().unwrap_or_default();
    (!name.contains('/')).then_some(command)
}

/// A registrable command name: non-empty after normalization, with no
/// whitespace, `/` or control characters.
pub fn is_valid_command_name(name: &str) -> bool {
    let name = normalize_command_name(name);
    !name.is_empty()
        && !name
            .chars()
            .any(|c| c.is_whitespace() || c == '/' || c.is_control())
}

/// Where a command's handler runs. `Session` handlers run through the
/// session (conversation/history actions); `Frontend` handlers are local
/// UI actions a frontend client performs without the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandTarget {
    Session,
    Frontend,
}

impl CommandTarget {
    pub fn from_name(name: &str) -> ResultOf<CommandTarget> {
        match name.trim().to_ascii_lowercase().as_str() {
            "session" => Ok(CommandTarget::Session),
            "frontend" => Ok(CommandTarget::Frontend),
            other => Err(Fault::Invalid(format!(
                "unknown command target '{other}' (expected \"session\" or \"frontend\")"
            ))),
        }
    }
}

/// The selected definition of one command: what discovery/completion UI
/// shows and what invocation dispatches to. `name` has no leading `/`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandDefinition {
    pub name: String,
    pub description: String,
    pub target: CommandTarget,
    /// Selected owner: a plugin id, or [`BUILTIN_OWNER`].
    pub owner: String,
    /// Minimum argument count; fewer arguments invoke as
    /// [`InvokeOutcome::MissingArgs`] without calling any handler.
    pub required_args: usize,
    /// Static argument completions (filtered by prefix). Commands with a
    /// dynamic completer report these empty and answer through
    /// [`CommandRegistry::complete_argument`].
    pub completions: Vec<String>,
    pub builtin: bool,
}

/// One plugin's committed command registration, as collected by the
/// extension host from `mote.commands.register`. The handler (and the
/// optional completer) are Lua exports on the owning plugin; the
/// registry never holds Lua values itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCommand {
    pub owner: String,
    pub name: String,
    pub description: String,
    pub target: CommandTarget,
    pub required_args: usize,
    pub completions: Vec<String>,
    pub export: String,
    pub complete_export: Option<String>,
}

impl PluginCommand {
    fn definition(&self) -> CommandDefinition {
        CommandDefinition {
            name: self.name.clone(),
            description: self.description.clone(),
            target: self.target,
            owner: self.owner.clone(),
            required_args: self.required_args,
            completions: self.completions.clone(),
            builtin: false,
        }
    }
}

/// Built-in definitions, before any plugin replacement.
pub fn builtin_definitions() -> Vec<CommandDefinition> {
    let builtin = |name: &str, description: &str, target: CommandTarget, required_args: usize| {
        CommandDefinition {
            name: name.to_string(),
            description: description.to_string(),
            target,
            owner: BUILTIN_OWNER.to_string(),
            required_args,
            completions: Vec::new(),
            builtin: true,
        }
    };
    let mut definitions = vec![
        builtin(
            COMMAND_FORK,
            "Fork the session at a history position",
            CommandTarget::Session,
            1,
        ),
        builtin(
            COMMAND_REWIND,
            "Go back to an earlier prompt; files on disk are not changed",
            CommandTarget::Frontend,
            0,
        ),
        builtin(
            COMMAND_HELP,
            "Show commands, shortcuts and keyboard controls for the focused surface",
            CommandTarget::Frontend,
            0,
        ),
        builtin(
            COMMAND_COMPACT,
            "Compact the session history",
            CommandTarget::Session,
            0,
        ),
        builtin(
            COMMAND_RELOAD,
            "Reload extensions and reopen the session",
            CommandTarget::Session,
            0,
        ),
        builtin(
            COMMAND_MODELS,
            "Choose a model from connected providers",
            CommandTarget::Frontend,
            0,
        ),
        builtin(
            COMMAND_MODEL,
            "Choose a model or switch by model ID",
            CommandTarget::Frontend,
            0,
        ),
        builtin(
            COMMAND_LOGIN,
            "Connect a provider account",
            CommandTarget::Frontend,
            0,
        ),
        builtin(
            COMMAND_LOGOUT,
            "Remove a provider account's stored access",
            CommandTarget::Frontend,
            0,
        ),
        builtin(
            COMMAND_THEME,
            "Preview and save the terminal color theme",
            CommandTarget::Frontend,
            0,
        ),
        builtin(
            COMMAND_EFFORT,
            "Show or set reasoning effort: /effort [level|default|save LEVEL|save-model LEVEL]",
            CommandTarget::Frontend,
            0,
        ),
        builtin(
            COMMAND_HISTORY,
            "Redraw older history: /history <n|all> (keeps the expanded or collapsed view)",
            CommandTarget::Frontend,
            0,
        ),
        builtin(
            COMMAND_RESUME,
            "Open a saved session: /resume [ID or name]",
            CommandTarget::Frontend,
            0,
        ),
        builtin(
            COMMAND_NEW,
            "Start a fresh session in this directory: /new [name]",
            CommandTarget::Frontend,
            0,
        ),
        builtin(
            COMMAND_NAME,
            "Name this session, or show its name: /name [text]",
            CommandTarget::Frontend,
            0,
        ),
        builtin(
            COMMAND_SESSION,
            "Show this session's name, ID, directory and resume command",
            CommandTarget::Frontend,
            0,
        ),
        builtin(
            COMMAND_RETRY,
            "Try a failed or interrupted turn again",
            CommandTarget::Frontend,
            0,
        ),
        builtin(COMMAND_QUIT, "Leave Mote", CommandTarget::Frontend, 0),
        builtin(COMMAND_EXIT, "Leave Mote", CommandTarget::Frontend, 0),
    ];
    definitions.push(builtin(
        COMMAND_PROMPT,
        "Show the system prompt that the model gets",
        CommandTarget::Session,
        0,
    ));
    let mut plugins = builtin(
        COMMAND_PLUGINS,
        "Plugin repositories: /plugins [list|check|install|update [REPO]|restore|clean]",
        CommandTarget::Session,
        0,
    );
    plugins.completions = crate::extensions::repositories::ACTIONS
        .map(str::to_string)
        .to_vec();
    definitions.push(plugins);
    let mut mcp = builtin(
        COMMAND_MCP,
        &format!("MCP servers: {}", Action::synopsis()),
        CommandTarget::Session,
        0,
    );
    mcp.completions = Action::ALL.map(|action| action.verb().to_string()).to_vec();
    definitions.push(mcp);
    definitions.sort_by(|a, b| a.name.cmp(&b.name));
    definitions
}

/// A bound life-cycle handler for one built-in. The headless owner binds
/// the real methods (`fork`/`compact`/`reload`) here as closures over
/// its session/store handles; it must capture those weakly (or through
/// an out-of-session cell), never the session the registry is installed
/// on — see the module docs on cycles.
pub type LifecycleFn =
    Arc<dyn Fn(Vec<String>) -> Pending<'static, ResultOf<InvokeOutcome>> + Send + Sync>;

/// Life-cycle bindings for the built-ins. A missing binding keeps the
/// built-in discoverable but invokes as [`InvokeOutcome::Unavailable`],
/// mirroring "no registry wired" in the contract.
#[derive(Clone, Default)]
pub struct BuiltinHandlers {
    pub fork: Option<LifecycleFn>,
    pub compact: Option<LifecycleFn>,
    pub reload: Option<LifecycleFn>,
    pub plugins: Option<LifecycleFn>,
    pub prompt: Option<LifecycleFn>,
    pub mcp: Option<LifecycleFn>,
}

impl BuiltinHandlers {
    fn handler_for(&self, name: &str) -> Option<&LifecycleFn> {
        match name {
            COMMAND_FORK => self.fork.as_ref(),
            COMMAND_COMPACT => self.compact.as_ref(),
            COMMAND_RELOAD => self.reload.as_ref(),
            COMMAND_PLUGINS => self.plugins.as_ref(),
            COMMAND_PROMPT => self.prompt.as_ref(),
            COMMAND_MCP => self.mcp.as_ref(),
            _ => None,
        }
    }
}

/// Runs one plugin callback (a command handler or completer export) with
/// the given services. The extension host's handle implements this; the
/// registry depends only on this trait so it never imports the host.
pub trait PluginCommandRunner: Send + Sync {
    fn run(
        &self,
        owner: &str,
        export: &str,
        args: Vec<JsonValue>,
        services: HostServices,
    ) -> Pending<'static, ResultOf<JsonValue>>;
}

impl PluginCommandRunner for HostHandle {
    fn run(
        &self,
        owner: &str,
        export: &str,
        args: Vec<JsonValue>,
        services: HostServices,
    ) -> Pending<'static, ResultOf<JsonValue>> {
        let handle = self.clone();
        let owner = owner.to_string();
        let export = export.to_string();
        Box::pin(async move {
            let (generation, cancel) = handle.generation_scope();
            let req = InvokeRequest::new(
                generation,
                cancel,
                owner,
                export,
                CallbackKind::Command,
                args,
            )
            .with_services(services);
            handle.invoke(req).await
        })
    }
}

/// Pairs a [`PluginCommandRunner`] with a factory for the services a
/// callback runs under. The factory is called per invocation so the
/// headless owner can supply the *current* session's history view,
/// appender, tools and direct model (capturing them weakly or through
/// its session cell — never the session this registry is installed on).
#[derive(Clone)]
pub struct PluginDispatcher {
    runner: Arc<dyn PluginCommandRunner>,
    services: Arc<dyn Fn() -> HostServices + Send + Sync>,
}

impl PluginDispatcher {
    pub fn new(
        runner: Arc<dyn PluginCommandRunner>,
        services: Arc<dyn Fn() -> HostServices + Send + Sync>,
    ) -> PluginDispatcher {
        PluginDispatcher { runner, services }
    }

    fn run(
        &self,
        owner: &str,
        export: &str,
        args: Vec<JsonValue>,
    ) -> Pending<'static, ResultOf<JsonValue>> {
        let services = (self.services)();
        self.runner.run(owner, export, args, services)
    }

    fn run_with_services(
        &self,
        owner: &str,
        export: &str,
        args: Vec<JsonValue>,
        services: HostServices,
    ) -> Pending<'static, ResultOf<JsonValue>> {
        self.runner.run(owner, export, args, services)
    }
}

/// Several owners registered the same command and none was explicitly
/// chosen. `owners` is sorted; selection never depends on order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandConflict {
    pub name: String,
    pub owners: Vec<String>,
    /// Whether the built-in registration was retained (false when the
    /// command has no built-in and therefore activates nothing).
    pub retained_builtin: bool,
}

/// The shared registry: resolved definitions for discovery/completion,
/// plus dispatch to built-in life-cycle handlers and plugin callbacks.
///
/// Build it per VM generation from the host's committed registrations
/// (`Loaded::command_registrations` / `Loaded::command_registry` in the
/// extension host) and the headless owner's bindings, then install it
/// with `Session::set_command_handler`. A `reload` therefore installs a
/// fresh registry on the reopened session.
pub struct CommandRegistry {
    definitions: Vec<CommandDefinition>,
    by_name: BTreeMap<String, usize>,
    /// Selected plugin registration per command name (absent for
    /// built-ins and for names that resolved to nothing).
    plugins: BTreeMap<String, PluginCommand>,
    builtins: BuiltinHandlers,
    dispatcher: Option<PluginDispatcher>,
    conflicts: Vec<CommandConflict>,
    diagnostics: Vec<String>,
}

impl CommandRegistry {
    /// Resolve `plugins` against the built-ins. `explicit` maps a
    /// command name (with or without `/`) to the explicitly chosen
    /// owner (`mote.extensions.use("command.<name>", owner)`); the owner
    /// [`BUILTIN_OWNER`] explicitly keeps the built-in.
    pub fn new(
        builtins: BuiltinHandlers,
        plugins: Vec<PluginCommand>,
        explicit: &BTreeMap<String, String>,
    ) -> CommandRegistry {
        let builtin_defs = builtin_definitions();
        let builtin_names: BTreeSet<String> =
            builtin_defs.iter().map(|def| def.name.clone()).collect();

        // Group candidates by normalized name; a repeated registration
        // by the same owner replaces its earlier one.
        let mut grouped: BTreeMap<String, Vec<PluginCommand>> = BTreeMap::new();
        for mut plugin in plugins {
            plugin.name = normalize_command_name(&plugin.name);
            if plugin.name.is_empty() {
                continue;
            }
            let candidates = grouped.entry(plugin.name.clone()).or_default();
            candidates.retain(|existing| existing.owner != plugin.owner);
            candidates.push(plugin);
        }
        let explicit: BTreeMap<String, String> = explicit
            .iter()
            .map(|(name, owner)| (normalize_command_name(name), owner.clone()))
            .collect();

        let mut names: BTreeSet<String> = builtin_names.clone();
        names.extend(grouped.keys().cloned());

        let mut definitions: Vec<CommandDefinition> = Vec::new();
        let mut selected_plugins: BTreeMap<String, PluginCommand> = BTreeMap::new();
        let mut conflicts: Vec<CommandConflict> = Vec::new();
        let mut diagnostics: Vec<String> = Vec::new();

        for name in &names {
            let builtin_present = builtin_names.contains(name);
            let candidates: Vec<PluginCommand> = grouped.get(name).cloned().unwrap_or_default();
            let owners: Vec<String> = candidates.iter().map(|c| c.owner.clone()).collect();
            let explicit_owner = explicit.get(name);
            let builtin_def = || builtin_defs.iter().find(|def| &def.name == name).cloned();

            // An explicit "builtin" choice keeps the built-in even over
            // a sole replacement.
            if explicit_owner.map(String::as_str) == Some(BUILTIN_OWNER) {
                if builtin_present {
                    definitions.push(builtin_def().expect("builtin name listed"));
                } else {
                    diagnostics.push(format!(
                        "command '/{name}': explicit owner '{BUILTIN_OWNER}' has no built-in registration; command unavailable"
                    ));
                }
                continue;
            }

            match resolve_role(explicit_owner.map(String::as_str), &owners, builtin_present) {
                crate::extensions::RoleChoice::Selected(owner)
                | crate::extensions::RoleChoice::SoleAuto(owner) => {
                    let plugin = candidates
                        .iter()
                        .find(|candidate| candidate.owner == owner)
                        .expect("selected owner registered")
                        .clone();
                    definitions.push(plugin.definition());
                    selected_plugins.insert(name.clone(), plugin);
                }
                crate::extensions::RoleChoice::MissingExplicit { owner } => {
                    diagnostics.push(format!(
                        "command '/{name}': explicit owner '{owner}' did not register it; {}",
                        if builtin_present {
                            "retaining the built-in"
                        } else {
                            "command unavailable"
                        }
                    ));
                    if builtin_present {
                        definitions.push(builtin_def().expect("builtin name listed"));
                    }
                }
                crate::extensions::RoleChoice::Ambiguous {
                    owners,
                    retain_builtin,
                } => {
                    diagnostics.push(format!(
                        "command '/{name}': conflicting registrations from {}; {}",
                        owners.join(", "),
                        if retain_builtin {
                            "retaining the built-in"
                        } else {
                            "activating none"
                        }
                    ));
                    conflicts.push(CommandConflict {
                        name: name.clone(),
                        owners,
                        retained_builtin: retain_builtin,
                    });
                    if retain_builtin {
                        definitions.push(builtin_def().expect("builtin name listed"));
                    }
                }
                crate::extensions::RoleChoice::None => {
                    if builtin_present {
                        definitions.push(builtin_def().expect("builtin name listed"));
                    }
                }
            }
        }

        definitions.sort_by(|a, b| a.name.cmp(&b.name));
        let by_name = definitions
            .iter()
            .enumerate()
            .map(|(index, def)| (def.name.clone(), index))
            .collect();
        CommandRegistry {
            definitions,
            by_name,
            plugins: selected_plugins,
            builtins,
            dispatcher: None,
            conflicts,
            diagnostics,
        }
    }

    /// Attach the plugin dispatcher (runner + services factory).
    pub fn with_dispatcher(mut self, dispatcher: PluginDispatcher) -> CommandRegistry {
        self.dispatcher = Some(dispatcher);
        self
    }

    /// Selected definitions in name order, for discovery/completion UI.
    pub fn definitions(&self) -> &[CommandDefinition] {
        &self.definitions
    }

    /// Generated `/help` content for a focus surface from this
    /// registry's selected definitions and the host's committed actions.
    /// The selected definition for one name (`/fork` and `fork` alike).
    pub fn definition(&self, name: &str) -> Option<&CommandDefinition> {
        self.by_name
            .get(&normalize_command_name(name))
            .map(|index| &self.definitions[*index])
    }

    /// Unresolved conflicts, in command-name order.
    pub fn conflicts(&self) -> &[CommandConflict] {
        &self.conflicts
    }

    /// Resolution warnings (missing explicit owners, conflicts).
    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }

    /// Invoke a command by name with already-collected arguments.
    ///
    /// Unknown (or conflict-deactivated) names, frontend-target commands
    /// and unbound built-ins report [`InvokeOutcome::Unavailable`];
    /// too-few arguments report [`InvokeOutcome::MissingArgs`] without
    /// calling any handler. A plugin handler receives one table argument
    /// `{name, arguments, args}` (`args` is the space-joined text) and
    /// runs with the dispatcher's current services; a handler fault
    /// propagates as `Err`. Nothing here appends history or starts a
    /// turn — handlers do that explicitly through their services.
    pub async fn invoke(&self, name: &str, arguments: &[String]) -> ResultOf<InvokeOutcome> {
        let name = normalize_command_name(name);
        let Some(definition) = self.definition(&name) else {
            return Ok(InvokeOutcome::Unavailable);
        };
        if definition.target == CommandTarget::Frontend {
            return Ok(InvokeOutcome::Unavailable);
        }
        if arguments.len() < definition.required_args {
            return Ok(InvokeOutcome::MissingArgs);
        }
        if definition.builtin {
            let Some(handler) = self.builtins.handler_for(&name) else {
                return Ok(InvokeOutcome::Unavailable);
            };
            return handler(arguments.to_vec()).await;
        }
        let Some(plugin) = self.plugins.get(&name) else {
            return Ok(InvokeOutcome::Unavailable);
        };
        let Some(dispatcher) = &self.dispatcher else {
            return Ok(InvokeOutcome::Unavailable);
        };
        let payload = json!({
            "name": name,
            "arguments": arguments,
            "args": arguments.join(" "),
        });
        dispatcher
            .run(&plugin.owner, &plugin.export, vec![payload])
            .await?;
        Ok(InvokeOutcome::Handled)
    }

    /// Dispatch a selected frontend-target command from a frontend that
    /// owns the composer (e.g. the terminal handling `/stash pop`).
    /// The handler receives `{name, arguments, args, draft}` (`draft` is
    /// the current composer text, or null) and runs with the
    /// dispatcher's services. Its return value selects the result: a
    /// string replaces the draft, a `{draft = "..."}` /
    /// `{replacement_draft = "..."}` table does the same, and nil (or a
    /// table without a draft field) keeps the current draft. Any other
    /// return type is an owner-attributed fault. Too-few arguments
    /// report [`FrontendInvokeOutcome::MissingArgs`] without calling the
    /// handler; session-target and unknown names report `Unavailable`.
    /// Session invocation of frontend commands stays `Unavailable` —
    /// this path never goes through `CommandHandler`.
    pub async fn invoke_frontend(
        &self,
        name: &str,
        arguments: &[String],
        draft: Option<&str>,
    ) -> ResultOf<FrontendInvokeOutcome> {
        let name = normalize_command_name(name);
        let Some(definition) = self.definition(&name) else {
            return Ok(FrontendInvokeOutcome::Unavailable);
        };
        if definition.target != CommandTarget::Frontend {
            return Ok(FrontendInvokeOutcome::Unavailable);
        }
        if arguments.len() < definition.required_args {
            return Ok(FrontendInvokeOutcome::MissingArgs);
        }
        if definition.builtin {
            return Ok(FrontendInvokeOutcome::Handled {
                replacement_draft: None,
            });
        }
        let Some(plugin) = self.plugins.get(&name) else {
            return Ok(FrontendInvokeOutcome::Unavailable);
        };
        let Some(dispatcher) = &self.dispatcher else {
            return Ok(FrontendInvokeOutcome::Unavailable);
        };
        let payload = json!({
            "name": name,
            "arguments": arguments,
            "args": arguments.join(" "),
            "draft": draft,
        });
        let value = dispatcher
            .run(&plugin.owner, &plugin.export, vec![payload])
            .await?;
        let replacement_draft = match value {
            JsonValue::Null => None,
            JsonValue::String(text) => Some(text),
            JsonValue::Object(fields) => {
                let what = format!("what frontend command '/{name}' returned");
                crate::fields::only(fields.keys().map(String::as_str), &what, &["draft"])
                    .map_err(|error| Fault::extension(&plugin.owner, format!("{error:#}")))?;
                match fields.get("draft") {
                    None | Some(JsonValue::Null) => None,
                    Some(JsonValue::String(text)) => Some(text.clone()),
                    Some(other) => {
                        return Err(Fault::extension(
                            &plugin.owner,
                            format!(
                                "frontend command '/{name}' returned a non-string draft: {other}"
                            ),
                        ));
                    }
                }
            }
            other => {
                return Err(Fault::extension(
                    &plugin.owner,
                    format!(
                        "frontend command '/{name}' must return a draft string, a {{draft=...}} table, or nil; got {other}"
                    ),
                ));
            }
        };
        Ok(FrontendInvokeOutcome::Handled { replacement_draft })
    }

    /// Argument completions for the selected registration: static
    /// completions filtered by `prefix`, or the plugin's dynamic
    /// completer (called with `{name, prefix, arguments}` and
    /// the supplied `services`; its string-array result is likewise
    /// prefix-filtered). Unknown or built-in names complete from their
    /// (usually empty) static list.
    pub async fn complete_argument(
        &self,
        name: &str,
        prefix: &str,
        preceding: &[String],
        services: HostServices,
    ) -> ResultOf<Vec<String>> {
        let name = normalize_command_name(name);
        let Some(definition) = self.definition(&name) else {
            return Ok(Vec::new());
        };
        let static_filtered = || {
            definition
                .completions
                .iter()
                .filter(|candidate| candidate.starts_with(prefix))
                .cloned()
                .collect::<Vec<String>>()
        };
        let Some(plugin) = self.plugins.get(&name) else {
            return Ok(static_filtered());
        };
        let Some(complete_export) = &plugin.complete_export else {
            return Ok(static_filtered());
        };
        let Some(dispatcher) = &self.dispatcher else {
            return Ok(static_filtered());
        };
        let payload = json!({
            "name": name,
            "prefix": prefix,
            "arguments": preceding,
        });
        let value = dispatcher
            .run_with_services(&plugin.owner, complete_export, vec![payload], services)
            .await?;
        let candidates = match value {
            JsonValue::Null => Vec::new(),
            JsonValue::Array(items) => {
                let mut candidates = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        JsonValue::String(text) => candidates.push(text),
                        other => {
                            return Err(Fault::extension(
                                &plugin.owner,
                                format!(
                                    "command completer for '/{name}' returned a non-string completion: {other}"
                                ),
                            ));
                        }
                    }
                }
                candidates
            }
            other => {
                return Err(Fault::extension(
                    &plugin.owner,
                    format!(
                        "command completer for '/{name}' must return an array of strings, got {other}"
                    ),
                ));
            }
        };
        Ok(candidates
            .into_iter()
            .filter(|candidate| candidate.starts_with(prefix))
            .collect())
    }
}

impl CommandHandler for CommandRegistry {
    fn invoke(&self, name: &str, arguments: &[String]) -> Pending<'_, ResultOf<InvokeOutcome>> {
        let name = name.to_string();
        let arguments = arguments.to_vec();
        Box::pin(async move { self.invoke(&name, &arguments).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::CharEstimator;
    use std::sync::Mutex as StdMutex;

    struct PluginInvocation {
        owner: String,
        export: String,
        args: Vec<JsonValue>,
    }

    struct FakeRunner {
        calls: Arc<StdMutex<Vec<PluginInvocation>>>,
        result: StdMutex<ResultOf<JsonValue>>,
    }

    impl Default for FakeRunner {
        fn default() -> FakeRunner {
            FakeRunner {
                calls: Arc::new(StdMutex::new(Vec::new())),
                result: StdMutex::new(Ok(JsonValue::Null)),
            }
        }
    }

    impl PluginCommandRunner for FakeRunner {
        fn run(
            &self,
            owner: &str,
            export: &str,
            args: Vec<JsonValue>,
            _services: HostServices,
        ) -> Pending<'static, ResultOf<JsonValue>> {
            self.calls.lock().unwrap().push(PluginInvocation {
                owner: owner.to_string(),
                export: export.to_string(),
                args,
            });
            let result = self.result.lock().unwrap().clone();
            Box::pin(async move { result })
        }
    }

    fn plugin(owner: &str, name: &str) -> PluginCommand {
        PluginCommand {
            owner: owner.to_string(),
            name: name.to_string(),
            description: format!("by {owner}"),
            target: CommandTarget::Session,
            required_args: 0,
            completions: Vec::new(),
            export: command_handler_export(name),
            complete_export: None,
        }
    }

    fn dispatcher(runner: Arc<FakeRunner>) -> PluginDispatcher {
        PluginDispatcher::new(
            runner,
            Arc::new(|| {
                HostServices::new(
                    1,
                    crate::contracts::CancelToken::new(),
                    Arc::new(CharEstimator),
                )
            }),
        )
    }

    fn recording_handler(seen: Arc<StdMutex<Vec<Vec<String>>>>) -> LifecycleFn {
        Arc::new(
            move |args: Vec<String>| -> Pending<'static, ResultOf<InvokeOutcome>> {
                seen.lock().unwrap().push(args);
                Box::pin(async move { Ok(InvokeOutcome::Handled) })
            },
        )
    }

    fn names(registry: &CommandRegistry) -> Vec<&str> {
        registry
            .definitions()
            .iter()
            .map(|def| def.name.as_str())
            .collect()
    }

    #[test]
    fn mcp_builtin_has_its_description_and_completions() {
        let definitions = builtin_definitions();
        let mcp = definitions
            .iter()
            .find(|definition| definition.name == COMMAND_MCP)
            .expect("mcp defined");
        assert_eq!(
            mcp.description,
            "MCP servers: /mcp [approve|enable|disable|reconnect|login|logout NAME]"
        );
        assert_eq!(mcp.target, CommandTarget::Session);
        assert_eq!(
            mcp.completions,
            [
                "approve",
                "enable",
                "disable",
                "reconnect",
                "login",
                "logout"
            ]
        );
    }

    #[test]
    fn builtins_are_discoverable_with_target_description_and_args() {
        let registry = CommandRegistry::new(BuiltinHandlers::default(), vec![], &BTreeMap::new());
        assert_eq!(
            names(&registry),
            [
                "compact", "effort", "exit", "fork", "help", "history", "login", "logout", "mcp",
                "model", "models", "name", "new", "plugins", "prompt", "quit", "reload", "resume",
                "retry", "rewind", "session", "theme"
            ]
        );
        let fork = registry.definition("/fork").expect("fork defined");
        assert_eq!(fork.owner, BUILTIN_OWNER);
        assert!(fork.builtin);
        assert_eq!(fork.target, CommandTarget::Session);
        assert_eq!(fork.required_args, 1);
        assert!(!fork.description.is_empty());
        assert_eq!(registry.definition("compact").unwrap().required_args, 0);
        assert_eq!(registry.definition("reload").unwrap().required_args, 0);
        assert!(registry.conflicts().is_empty());
        assert!(registry.diagnostics().is_empty());
        assert_eq!(command_role("fork"), "command.fork");
    }

    #[tokio::test]
    async fn sole_plugin_replaces_builtin_and_runs_through_dispatcher() {
        let runner = Arc::new(FakeRunner::default());
        let builtin_seen = Arc::new(StdMutex::new(Vec::new()));
        let mut goal = plugin("goaler", "goal");
        goal.required_args = 1;
        let registry = CommandRegistry::new(
            BuiltinHandlers {
                fork: Some(recording_handler(builtin_seen.clone())),
                ..Default::default()
            },
            vec![plugin("forker", "fork"), goal],
            &BTreeMap::new(),
        )
        .with_dispatcher(dispatcher(runner.clone()));

        let fork = registry.definition("fork").unwrap();
        assert_eq!(fork.owner, "forker");
        assert!(!fork.builtin);

        assert_eq!(
            registry.invoke("/fork", &["3".to_string()]).await.unwrap(),
            InvokeOutcome::Handled
        );
        assert!(builtin_seen.lock().unwrap().is_empty());
        let calls = runner.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].owner, "forker");
        assert_eq!(calls[0].export, command_handler_export("fork"));
        assert_eq!(calls[0].args[0]["arguments"], json!(["3"]));
        assert_eq!(calls[0].args[0]["args"], json!("3"));
    }

    #[tokio::test]
    async fn builtin_lifecycle_binding_runs_and_unbound_is_unavailable() {
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let registry = CommandRegistry::new(
            BuiltinHandlers {
                compact: Some(recording_handler(seen.clone())),
                ..Default::default()
            },
            vec![],
            &BTreeMap::new(),
        );
        assert_eq!(
            registry.invoke("compact", &[]).await.unwrap(),
            InvokeOutcome::Handled
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
        // reload is discoverable but has no bound handler.
        assert_eq!(
            registry.invoke("reload", &[]).await.unwrap(),
            InvokeOutcome::Unavailable
        );
        assert_eq!(
            registry.invoke("nosuch", &[]).await.unwrap(),
            InvokeOutcome::Unavailable
        );
    }

    #[test]
    fn explicit_choice_wins_and_explicit_builtin_keeps_builtin() {
        let plugins = vec![plugin("alpha", "fork"), plugin("zeta", "fork")];
        let mut explicit = BTreeMap::from([("fork".to_string(), "zeta".to_string())]);
        let registry = CommandRegistry::new(BuiltinHandlers::default(), plugins.clone(), &explicit);
        assert_eq!(registry.definition("fork").unwrap().owner, "zeta");
        assert!(registry.conflicts().is_empty());

        explicit.insert("fork".to_string(), BUILTIN_OWNER.to_string());
        let registry = CommandRegistry::new(BuiltinHandlers::default(), plugins, &explicit);
        let fork = registry.definition("fork").unwrap();
        assert_eq!(fork.owner, BUILTIN_OWNER);
        assert!(fork.builtin);
    }

    #[test]
    fn missing_explicit_retains_builtin_with_diagnostic() {
        let explicit = BTreeMap::from([("/fork".to_string(), "ghost".to_string())]);
        let registry = CommandRegistry::new(
            BuiltinHandlers::default(),
            vec![plugin("alpha", "fork")],
            &explicit,
        );
        let fork = registry.definition("fork").unwrap();
        assert!(fork.builtin);
        assert_eq!(registry.diagnostics().len(), 1);
        assert!(registry.diagnostics()[0].contains("/fork"));
        assert!(registry.diagnostics()[0].contains("ghost"));
    }

    #[test]
    fn conflicting_replacements_retain_builtin_order_independently() {
        let forward = CommandRegistry::new(
            BuiltinHandlers::default(),
            vec![plugin("zeta", "fork"), plugin("alpha", "fork")],
            &BTreeMap::new(),
        );
        let reverse = CommandRegistry::new(
            BuiltinHandlers::default(),
            vec![plugin("alpha", "fork"), plugin("zeta", "fork")],
            &BTreeMap::new(),
        );
        assert_eq!(forward.definition("fork"), reverse.definition("fork"));
        assert!(forward.definition("fork").unwrap().builtin);
        assert_eq!(forward.conflicts(), reverse.conflicts());
        assert_eq!(forward.diagnostics(), reverse.diagnostics());
        assert_eq!(forward.conflicts().len(), 1);
        let conflict = &forward.conflicts()[0];
        assert_eq!(conflict.name, "fork");
        assert_eq!(conflict.owners, ["alpha", "zeta"]);
        assert!(conflict.retained_builtin);
        let diagnostic = &forward.diagnostics()[0];
        assert!(diagnostic.contains("/fork"));
        assert!(diagnostic.contains("alpha") && diagnostic.contains("zeta"));
    }

    #[tokio::test]
    async fn conflict_without_builtin_activates_nothing() {
        let runner = Arc::new(FakeRunner::default());
        let registry = CommandRegistry::new(
            BuiltinHandlers::default(),
            vec![plugin("alpha", "goal"), plugin("zeta", "goal")],
            &BTreeMap::new(),
        )
        .with_dispatcher(dispatcher(runner.clone()));
        assert!(registry.definition("goal").is_none());
        assert!(!registry.conflicts()[0].retained_builtin);
        assert_eq!(
            registry.invoke("goal", &[]).await.unwrap(),
            InvokeOutcome::Unavailable
        );
        assert!(runner.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn missing_args_never_calls_a_handler() {
        let runner = Arc::new(FakeRunner::default());
        let builtin_seen = Arc::new(StdMutex::new(Vec::new()));
        let mut goal = plugin("goaler", "goal");
        goal.required_args = 2;
        let registry = CommandRegistry::new(
            BuiltinHandlers {
                fork: Some(recording_handler(builtin_seen.clone())),
                ..Default::default()
            },
            vec![goal],
            &BTreeMap::new(),
        )
        .with_dispatcher(dispatcher(runner.clone()));
        assert_eq!(
            registry.invoke("fork", &[]).await.unwrap(),
            InvokeOutcome::MissingArgs
        );
        assert_eq!(
            registry.invoke("goal", &["one".to_string()]).await.unwrap(),
            InvokeOutcome::MissingArgs
        );
        assert!(builtin_seen.lock().unwrap().is_empty());
        assert!(runner.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn frontend_target_and_missing_dispatcher_are_unavailable_via_session() {
        let runner = Arc::new(FakeRunner::default());
        let mut stash = plugin("stasher", "stash");
        stash.target = CommandTarget::Frontend;
        let registry = CommandRegistry::new(
            BuiltinHandlers::default(),
            vec![stash, plugin("goaler", "goal")],
            &BTreeMap::new(),
        )
        .with_dispatcher(dispatcher(runner.clone()));
        assert_eq!(
            registry.definition("stash").unwrap().target,
            CommandTarget::Frontend
        );
        assert_eq!(
            registry
                .invoke("stash", &["pop".to_string()])
                .await
                .unwrap(),
            InvokeOutcome::Unavailable
        );
        assert!(runner.calls.lock().unwrap().is_empty());

        let undispatchable = CommandRegistry::new(
            BuiltinHandlers::default(),
            vec![plugin("goaler", "goal")],
            &BTreeMap::new(),
        );
        assert_eq!(
            undispatchable.invoke("goal", &[]).await.unwrap(),
            InvokeOutcome::Unavailable
        );
    }

    #[tokio::test]
    async fn plugin_fault_propagates_and_no_handler_is_called_for_unknown_names() {
        let runner = Arc::new(FakeRunner {
            calls: Arc::new(StdMutex::new(Vec::new())),
            result: StdMutex::new(Err(Fault::extension("goaler", "boom"))),
        });
        let registry = CommandRegistry::new(
            BuiltinHandlers::default(),
            vec![plugin("goaler", "goal")],
            &BTreeMap::new(),
        )
        .with_dispatcher(dispatcher(runner.clone()));
        assert_eq!(
            registry.invoke("nope", &[]).await.unwrap(),
            InvokeOutcome::Unavailable
        );
        assert!(runner.calls.lock().unwrap().is_empty());
        let error = registry.invoke("goal", &[]).await.unwrap_err();
        assert_eq!(error, Fault::extension("goaler", "boom"));
        assert_eq!(runner.calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn completions_filter_static_and_dynamic_candidates() {
        let runner = Arc::new(FakeRunner {
            calls: Arc::new(StdMutex::new(Vec::new())),
            result: StdMutex::new(Ok(json!(["pop", "push", "other"]))),
        });
        let mut stash = plugin("stasher", "stash");
        stash.completions = vec!["pop".to_string(), "push".to_string()];
        let mut goal = plugin("goaler", "goal");
        goal.complete_export = Some(command_complete_export("goal"));
        let registry = CommandRegistry::new(
            BuiltinHandlers::default(),
            vec![stash, goal],
            &BTreeMap::new(),
        )
        .with_dispatcher(dispatcher(runner.clone()));
        let services = HostServices::new(
            1,
            crate::contracts::CancelToken::new(),
            Arc::new(CharEstimator),
        );
        assert_eq!(
            registry
                .complete_argument("stash", "p", &[], services.clone())
                .await
                .unwrap(),
            ["pop", "push"]
        );
        assert_eq!(
            registry
                .complete_argument("goal", "p", &["x".to_string()], services)
                .await
                .unwrap(),
            ["pop", "push"]
        );
        let calls = runner.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].export, command_complete_export("goal"));
        assert_eq!(calls[0].args[0]["prefix"], json!("p"));
        assert_eq!(calls[0].args[0]["arguments"], json!(["x"]));
    }

    #[tokio::test]
    async fn dynamic_completer_must_return_strings() {
        let runner = Arc::new(FakeRunner {
            calls: Arc::new(StdMutex::new(Vec::new())),
            result: StdMutex::new(Ok(json!([1]))),
        });
        let mut goal = plugin("goaler", "goal");
        goal.complete_export = Some(command_complete_export("goal"));
        let registry =
            CommandRegistry::new(BuiltinHandlers::default(), vec![goal], &BTreeMap::new())
                .with_dispatcher(dispatcher(runner.clone()));
        let services = HostServices::new(
            1,
            crate::contracts::CancelToken::new(),
            Arc::new(CharEstimator),
        );
        let error = registry
            .complete_argument("goal", "", &[], services)
            .await
            .unwrap_err();
        assert!(matches!(error, Fault::Extension { owner, .. } if owner == "goaler"));
    }

    #[test]
    fn command_names_are_validated_and_normalized() {
        assert!(is_valid_command_name("fork"));
        assert!(is_valid_command_name("/fork"));
        assert!(!is_valid_command_name(""));
        assert!(!is_valid_command_name("/"));
        assert!(!is_valid_command_name("bad name"));
        assert!(!is_valid_command_name("a/b"));
        assert_eq!(normalize_command_name(" /fork "), "fork");
    }

    #[test]
    fn provider_commands_classify_each_builtin_name_once() {
        assert_eq!(
            ProviderCommand::parse(COMMAND_MODELS),
            Some(ProviderCommand::Models)
        );
        assert_eq!(
            ProviderCommand::parse(COMMAND_MODEL),
            Some(ProviderCommand::Model)
        );
        assert_eq!(
            ProviderCommand::parse(COMMAND_LOGIN),
            Some(ProviderCommand::Login)
        );
        assert_eq!(
            ProviderCommand::parse(COMMAND_LOGOUT),
            Some(ProviderCommand::Logout)
        );
        assert_eq!(
            ProviderCommand::parse(COMMAND_EFFORT),
            Some(ProviderCommand::Effort)
        );
        assert_eq!(ProviderCommand::parse("unknown"), None);
        assert_eq!(ProviderCommand::parse(""), None);
    }
}

#[cfg(test)]
mod effort_tests {
    use super::*;
    use crate::contracts::{EffortState, EffortStatus};
    use crate::providers::effort::{EffortLevel, EffortSupport, NativeEffort, ResolvedEffort};

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn levels(values: &[EffortLevel]) -> EffortSupport {
        EffortSupport::validated(values.to_vec()).unwrap()
    }

    fn resolved(choice: EffortChoice, effective: Option<EffortLevel>) -> ResolvedEffort {
        ResolvedEffort {
            requested: choice,
            effective,
            native: effective.map(NativeEffort::Level).unwrap_or_default(),
            output_reserve: 0,
            adjustment: None,
        }
    }

    #[test]
    fn effort_command_parses_show_set_and_saves() {
        assert_eq!(
            parse_effort_command(&args(&[])).unwrap(),
            EffortCommand::Show
        );
        assert_eq!(
            parse_effort_command(&args(&["High"])).unwrap(),
            EffortCommand::Set(EffortChoice::Level(EffortLevel::High))
        );
        assert_eq!(
            parse_effort_command(&args(&["default"])).unwrap(),
            EffortCommand::Set(EffortChoice::ProviderDefault)
        );
        assert_eq!(
            parse_effort_command(&args(&["save", "low"])).unwrap(),
            EffortCommand::SaveDefault(EffortChoice::Level(EffortLevel::Low))
        );
        assert_eq!(
            parse_effort_command(&args(&["save-model", "default"])).unwrap(),
            EffortCommand::SaveModel(EffortChoice::ProviderDefault)
        );
    }

    #[test]
    fn effort_command_errors_name_the_problem_and_usage() {
        let unknown = format!("{:#}", parse_effort_command(&args(&["turbo"])).unwrap_err());
        assert!(unknown.contains("unknown effort `turbo`"), "{unknown}");
        let missing = format!("{:#}", parse_effort_command(&args(&["save"])).unwrap_err());
        assert!(missing.contains("needs a level"), "{missing}");
        let extra = parse_effort_command(&args(&["high", "now"])).unwrap_err();
        assert_eq!(extra.to_string(), EFFORT_USAGE);
        assert!(parse_effort_choice("").is_err());
    }

    #[test]
    fn badge_shows_pending_next_and_fallback_in_text() {
        let support = levels(&[EffortLevel::Low, EffortLevel::Medium, EffortLevel::High]);
        let medium = resolved(
            EffortChoice::Level(EffortLevel::Medium),
            Some(EffortLevel::Medium),
        );
        let high = resolved(
            EffortChoice::Level(EffortLevel::High),
            Some(EffortLevel::High),
        );

        // Idle: just the level the next request uses.
        let idle = EffortState {
            selected: EffortChoice::Level(EffortLevel::Medium),
            pending: None,
            active: None,
        };
        assert_eq!(
            effort_badge(&idle, &support, &medium).as_deref(),
            Some("medium")
        );

        // In flight at medium, confirmed selection moved to high.
        let in_flight = EffortState {
            selected: EffortChoice::Level(EffortLevel::High),
            pending: None,
            active: Some(medium.clone()),
        };
        assert_eq!(
            effort_badge(&in_flight, &support, &high).as_deref(),
            Some("medium · next high")
        );

        // Save of high not yet confirmed while medium is in flight.
        let saving = EffortState {
            selected: EffortChoice::Level(EffortLevel::Medium),
            pending: Some(EffortChoice::Level(EffortLevel::High)),
            active: Some(medium.clone()),
        };
        assert_eq!(
            effort_badge(&saving, &support, &medium).as_deref(),
            Some("medium · next high")
        );

        // Fallback: requested xhigh resolved to high on this route.
        let fallback = ResolvedEffort {
            requested: EffortChoice::Level(EffortLevel::XHigh),
            effective: Some(EffortLevel::High),
            native: NativeEffort::Level(EffortLevel::High),
            output_reserve: 0,
            adjustment: Some("XHigh is unavailable; using High".to_string()),
        };
        let idle_fallback = EffortState {
            selected: EffortChoice::Level(EffortLevel::XHigh),
            pending: None,
            active: None,
        };
        assert_eq!(
            effort_badge(&idle_fallback, &support, &fallback).as_deref(),
            Some("xhigh (using high)")
        );
    }

    #[test]
    fn badge_explains_fixed_unsupported_and_unknown_routes() {
        let idle = EffortState::default();
        let fixed = levels(&[EffortLevel::High]);
        assert_eq!(
            effort_badge(
                &idle,
                &fixed,
                &resolved(
                    EffortChoice::Level(EffortLevel::High),
                    Some(EffortLevel::High)
                )
            )
            .as_deref(),
            Some("high (fixed)")
        );
        assert_eq!(
            effort_badge(
                &idle,
                &EffortSupport::Unsupported,
                &ResolvedEffort::default()
            )
            .as_deref(),
            Some("effort unsupported")
        );
        assert_eq!(
            effort_badge(&idle, &EffortSupport::Unknown, &ResolvedEffort::default()).as_deref(),
            Some("effort unknown on this route")
        );
    }

    #[test]
    fn status_report_lists_requested_effective_and_available() {
        let status = EffortStatus {
            state: EffortState {
                selected: EffortChoice::Level(EffortLevel::High),
                pending: None,
                active: None,
            },
            support: levels(&[EffortLevel::Low, EffortLevel::High]),
            next: resolved(
                EffortChoice::Level(EffortLevel::High),
                Some(EffortLevel::High),
            ),
        };
        assert_eq!(
            effort_status_report(&status),
            "effort: requested high · effective high · available: low, high"
        );
        let unknown = EffortStatus {
            state: EffortState::default(),
            support: EffortSupport::Unknown,
            next: ResolvedEffort::default(),
        };
        assert_eq!(
            effort_status_report(&unknown),
            "effort: requested default · effective default · available: unknown on this route"
        );
    }
}
