//! The small session boundary the terminal drives. It depends only
//! on the Phase 3A contracts, never on the headless client: Phase 3D
//! supplies the production implementation over its headless core,
//! while tests supply a scripted fake.
//!
//! Turn controls map to `docs/design/session-runtime-and-agent-loop.md`:
//! `Submit -> Started(turn)`, `userSteer(turn, input) -> Queued(turn)`,
//! `FollowUp(input) -> QueuedForLater`, `Cancel(turn) -> Stopping(turn)`.
//! An unmatched control returns an error reply and the terminal
//! retains the draft. Command discovery/completion and UI-only
//! commands go through the same port, so the selected registry (and
//! its dynamic completers) is the only source the terminal consults.

pub mod provider;

use std::sync::Arc;

use crate::clients::port::provider::{ProviderActionReply, ProviderOverview, provider_unavailable};
use crate::commands::CommandDefinition;
use crate::contracts::{
    CancelToken, ControlReply, EffortStatus, Fault, InvokeOutcome, LiveEvent, LiveReceiver, Page,
    Pending, PendingInput, Pos, QueueChange, ResultOf, SessionId, Snapshot, TurnId, UserText,
};
use crate::extensions::host::Loaded;
use crate::providers::catalog::management::ModelKey;
use crate::session::catalog::SessionRow;
use crate::session::prompt_history::SavedPrompt;
use crate::session::rewind::{RewindTarget, Rewound};
use crate::tools::mcp::hub::{Action as McpAction, Overview as McpOverview, Review as McpReview};
use crate::user_shell::{ShellCommand, ShellDone, ShellOutputSink};

/// Cached display metadata for the terminal status footer. The session port
/// supplies it from session configuration/state; `branch` is read from git
/// metadata once per directory, never per frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionAppearance {
    pub cwd: Option<String>,
    pub branch: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub context_window: Option<u64>,
    /// Tokens of the newest request and its reply, as the provider counted
    /// them. `None` when there is no current count.
    pub context_used: Option<u64>,
    /// Why a conversation with replies has no count: `compacted` or
    /// `uncounted`.
    pub context_unknown: Option<&'static str>,
    /// Reasoning-effort facts for the footer, derived by the frontend
    /// core from the confirmed session effort state.
    pub effort: EffortDisplay,
}

/// Display text for reasoning effort. Each field is `None` when the fact
/// does not apply (no route capability yet, or no pending or fallback
/// distinction to show). Text only: a border colour never carries it alone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EffortDisplay {
    /// Compact badge: `medium`, `medium · next high`, `high (using medium)`,
    /// or an explanation for routes without effort control.
    pub badge: Option<String>,
    /// The confirmed requested choice (`default` or a level).
    pub requested: Option<String>,
    /// The level the next request resolves to on this route.
    pub effective: Option<String>,
    /// The next request's level when it differs from the in-flight one,
    /// or the unconfirmed save in flight.
    pub next: Option<String>,
}

/// A live-event stream independent of the concrete receiver type, so
/// test doubles can feed scripted events (including `PendingInput`
/// and `Interrupted`) without the crate-private receiver constructor.
pub trait LiveSource: Send {
    fn recv(&mut self) -> Pending<'_, Option<LiveEvent>>;
}

/// Wrapper adapting a real [`LiveReceiver`] to [`LiveSource`].
pub struct ReceiverSource(pub LiveReceiver);

impl LiveSource for ReceiverSource {
    fn recv(&mut self) -> Pending<'_, Option<LiveEvent>> {
        Box::pin(self.0.recv())
    }
}

/// The result of [`SessionPort::attach`]: snapshot plus the live
/// events registered in the same atomic operation.
pub struct Attached {
    pub snapshot: Snapshot,
    pub source: Box<dyn LiveSource>,
}

fn sessions_unavailable<T>() -> ResultOf<T> {
    Err(crate::contracts::Fault::Invalid(
        "saved sessions are not available here".to_string(),
    ))
}

pub trait SessionPort: Send + Sync {
    /// Start a turn on the saved history without adding a message.
    fn retry_turn(&self) -> Pending<'_, ResultOf<ControlReply>> {
        Box::pin(async {
            Err(crate::contracts::Fault::Invalid(
                "retrying is not available here".to_string(),
            ))
        })
    }
    /// Atomically capture the attach snapshot and register the live
    /// receiver (see Decision 0046).
    fn attach(&self) -> Pending<'_, ResultOf<Attached>>;
    /// One bounded history page through `through`, starting at `cursor`.
    fn page(
        &self,
        session: Option<SessionId>,
        through: Pos,
        cursor: Pos,
        limit: usize,
    ) -> Pending<'_, ResultOf<Page>>;
    /// Invoke a named registry command; never submits a chat entry.
    fn invoke(&self, name: &str, arguments: Vec<String>) -> Pending<'_, ResultOf<InvokeOutcome>>;
    fn mcp_overview(&self) -> Pending<'_, ResultOf<McpOverview>> {
        Box::pin(async { Err(Fault::Invalid("MCP servers are not managed here".into())) })
    }

    /// The overview once it differs from `seen`.
    fn mcp_overview_after(&self, _seen: McpOverview) -> Pending<'_, ResultOf<McpOverview>> {
        Box::pin(async { Err(Fault::Invalid("MCP servers are not managed here".into())) })
    }
    fn mcp_action(
        &self,
        _action: McpAction,
        _name: String,
        _review: Option<McpReview>,
    ) -> Pending<'_, ResultOf<()>> {
        Box::pin(async { Err(Fault::Invalid("MCP servers are not managed here".into())) })
    }

    /// The selected registrations, for discovery (`/commands`) and
    /// Tab completion of command names.
    fn command_definitions(&self) -> Pending<'_, ResultOf<Vec<CommandDefinition>>>;
    /// Argument completions for `name`: the partial token `prefix`
    /// after the already-entered `preceding` arguments (static list
    /// filtered, or a dynamic completer).
    fn complete_argument(
        &self,
        name: &str,
        prefix: &str,
        preceding: Vec<String>,
    ) -> Pending<'_, ResultOf<Vec<String>>>;
    /// Run a `Frontend`-target (UI-only) command. `draft` is the
    /// composer text as submitted, leading `/` included.
    /// `Ok(Some(draft))` replaces the composer draft verbatim,
    /// `Ok(None)` means handled with no draft change.
    fn ui_command(
        &self,
        name: &str,
        arguments: Vec<String>,
        draft: String,
    ) -> Pending<'_, ResultOf<Option<String>>>;
    /// Submit a literal prompt to an idle session.
    fn prompt(&self, text: UserText) -> Pending<'_, ResultOf<ControlReply>>;
    /// Queue a correction for the active turn's next step boundary.
    fn steer(&self, turn: TurnId, text: UserText) -> Pending<'_, ResultOf<ControlReply>>;
    /// Queue a prompt to start its own turn after the current one.
    fn followup(&self, text: UserText) -> Pending<'_, ResultOf<ControlReply>>;
    /// Save a `persist = true` notice with the open session, during a turn or
    /// between turns. The payload is described at
    /// [`crate::contracts::NOTICE_OWNER`]. The default has no session store,
    /// so it fails and the notice is shown for this run only.
    fn save_notice(
        &self,
        _payload: serde_json::Value,
    ) -> Pending<'_, ResultOf<crate::contracts::Pos>> {
        Box::pin(async {
            Err(crate::contracts::Fault::Invalid(
                "no session store to save the notice in".to_string(),
            ))
        })
    }
    /// Run a command the user typed with `!`, giving `sink` its output as it
    /// arrives. Replies when the command has ended, by itself or because
    /// `cancel` fired. The run is saved with the session unless it is hidden.
    fn run_shell(
        &self,
        _shell: ShellCommand,
        _cancel: CancelToken,
        _sink: ShellOutputSink,
    ) -> Pending<'_, ResultOf<ShellDone>> {
        Box::pin(async {
            Err(crate::contracts::Fault::Invalid(
                "shell commands are not available here".to_string(),
            ))
        })
    }
    /// Ask the active turn to stop before final saving.
    fn interrupt(&self, turn: TurnId) -> Pending<'_, ResultOf<ControlReply>>;
    /// Resume queued follow-ups after a pause.
    fn resume_followups(&self) -> Pending<'_, ResultOf<()>>;
    /// The messages that wait to be sent.
    fn queue(&self) -> Vec<PendingInput> {
        Vec::new()
    }
    /// Change them. Returns the texts [`QueueChange::Take`] took out.
    fn change_queue(&self, _change: QueueChange) -> Pending<'_, ResultOf<Vec<String>>> {
        Box::pin(async {
            Err(crate::contracts::Fault::Invalid(
                "the queue cannot be changed here".to_string(),
            ))
        })
    }
    /// Whether the session has ended as it should, so it cannot be attached
    /// to again. The open session never does while the terminal runs.
    fn ended(&self) -> bool {
        false
    }
    /// The session identity pages must be scoped to, if known without
    /// attaching first.
    fn session_id(&self) -> Option<SessionId> {
        None
    }
    /// The current UI extension host, when the session has opened
    /// one (Phase 6B). The terminal routes plugin editor input,
    /// autocomplete and view shortcuts through it, and re-reads it
    /// whenever the host is retired: a *new* `Arc` identity means
    /// the previous host's registrations, editor and view cache are
    /// invalid (the draft is preserved). `None` keeps the legacy
    /// no-host terminal behavior. Implementations return a snapshot
    /// `Arc` and never hold their lock across the call.
    fn ui_host(&self) -> Option<Arc<Loaded>> {
        None
    }

    /// Synchronous cached display metadata for the status footer. Never
    /// performs work on the render path; implementations cache filesystem
    /// metadata and stay safe to call on every frame.
    fn session_appearance(&self) -> SessionAppearance {
        SessionAppearance::default()
    }

    /// Why a prompt would be refused for lack of a model. Cheap, as it is
    /// asked before each input.
    fn model_missing(&self) -> Option<String> {
        None
    }

    /// Whether the open session was newly created in this process and its
    /// transcript is still known to be empty. Resumed/forked sessions remain
    /// false so an empty resumed transcript never looks like fresh startup.
    fn session_fresh(&self) -> bool {
        false
    }

    /// Saved sessions, newest use first: those of the current directory, or
    /// of every directory in the store.
    fn session_rows(&self, _all_directories: bool) -> Pending<'_, ResultOf<Vec<SessionRow>>> {
        Box::pin(async { sessions_unavailable() })
    }
    /// Earlier prompts, newest first: those of the current directory, or of
    /// every directory in the store. There are none without a store.
    fn saved_prompts(&self, _all_directories: bool) -> Pending<'_, ResultOf<Vec<SavedPrompt>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Leave the open session for a saved one. The terminal attaches again
    /// afterwards. On failure the open session is still open, or open again.
    fn session_switch(&self, _id: SessionId) -> Pending<'_, ResultOf<()>> {
        Box::pin(async { sessions_unavailable() })
    }
    /// Leave the open session for a fresh one in the same directory.
    fn session_new(&self, _title: Option<String>) -> Pending<'_, ResultOf<()>> {
        Box::pin(async { sessions_unavailable() })
    }
    /// Name the open session, or read its name. Returns the text to show.
    fn session_name(&self, _title: Option<String>) -> Pending<'_, ResultOf<String>> {
        Box::pin(async { sessions_unavailable() })
    }
    /// What `/session` shows.
    fn session_info(&self) -> Pending<'_, ResultOf<String>> {
        Box::pin(async { sessions_unavailable() })
    }
    /// The open session's prompts, oldest first, for `/rewind`.
    fn rewind_targets(&self) -> Pending<'_, ResultOf<Vec<RewindTarget>>> {
        Box::pin(async { sessions_unavailable() })
    }
    /// Leave the open session for a fork of it from before the prompt at
    /// `prompt`. Fails like [`Self::session_switch`].
    fn session_rewind(&self, _prompt: Pos) -> Pending<'_, ResultOf<Rewound>> {
        Box::pin(async { sessions_unavailable() })
    }
    /// The filter of a session list asked for at launch. Returned once.
    fn take_session_picker(&self) -> Option<String> {
        None
    }

    /// Catalog and preference snapshot for the model picker.
    /// `refresh` asks for the background catalog refresh to settle;
    /// the picker opens from the local snapshot first.
    fn provider_overview(&self, _refresh: bool) -> Pending<'_, ResultOf<ProviderOverview>> {
        Box::pin(async { provider_unavailable() })
    }
    /// Select an exact catalog entry for this session. With
    /// `save_default` the same choice also becomes the default for
    /// new sessions.
    fn provider_select(
        &self,
        _key: ModelKey,
        _save_default: bool,
    ) -> Pending<'_, ResultOf<String>> {
        Box::pin(async { provider_unavailable() })
    }
    /// Cycle to the next preferred model.
    fn provider_cycle(&self) -> Pending<'_, ResultOf<String>> {
        Box::pin(async { provider_unavailable() })
    }
    /// Resolve `/model <id>` directly, requiring an unambiguous entry.
    fn provider_model(&self, _arguments: Vec<String>) -> Pending<'_, ResultOf<String>> {
        Box::pin(async { provider_unavailable() })
    }
    /// Start or continue `/login` through Rust-owned provider actions.
    fn provider_login(
        &self,
        _arguments: Vec<String>,
    ) -> Pending<'_, ResultOf<ProviderActionReply>> {
        Box::pin(async { provider_unavailable() })
    }
    /// Submit one masked secret answer; never routed through the draft.
    fn provider_secret(&self, _secret: String) -> Pending<'_, ResultOf<ProviderActionReply>> {
        Box::pin(async { provider_unavailable() })
    }
    /// Cancel an in-progress masked login without restoring a secret.
    fn provider_cancel_secret(&self) -> Pending<'_, ResultOf<()>> {
        Box::pin(async { Ok(()) })
    }
    /// Remove stored access for `/logout`.
    fn provider_logout(&self, _arguments: Vec<String>) -> Pending<'_, ResultOf<String>> {
        Box::pin(async { provider_unavailable() })
    }
    /// Current effort view (confirmed, pending and active state plus the
    /// route's capability). Read-only; never starts a model request.
    fn effort_status(&self) -> Pending<'_, ResultOf<EffortStatus>> {
        Box::pin(async {
            Err(crate::contracts::Fault::Invalid(
                "effort is not available in this session".to_string(),
            ))
        })
    }
    /// Run the arguments of `/effort` and return the status text to show.
    /// Errors are returned as faults and shown in the status line, never
    /// in the draft.
    fn effort_command(&self, _arguments: Vec<String>) -> Pending<'_, ResultOf<String>> {
        Box::pin(async {
            Err(crate::contracts::Fault::Invalid(
                "effort is not available in this session".to_string(),
            ))
        })
    }
}
