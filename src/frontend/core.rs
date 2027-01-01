//! Terminal core: a synchronous state machine between session events /
//! user input and terminal effects. The event loop executes effects;
//! tests drive the core directly and assert on effects and on the
//! capturing writer's trace.
//!
//! Invariants implemented here (Decisions 0019, 0046, 0047, 0076):
//! - committed lines are emitted once, in position order, per session;
//! - a cumulative preview's stable blocks commit once, tracked by
//!   source byte offset independently of terminal width;
//! - failed/interrupted attempts discard their unprinted preview and
//!   are marked below any blocks that already reached scrollback;
//! - live records arriving before the initial page completes are
//!   buffered and matched by position, so an accepted record prints
//!   exactly once across snapshot, pages, and subscription;

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod connect;
mod context;
mod mcp;
mod pick;
mod quit;
mod recall;
mod reflow;
mod retry;
mod rewind;
mod sessions;
mod shell;
mod startup;

pub use pick::PickChoice;

use crate::commands::{
    COMMAND_MCP, CommandDefinition, CommandTarget, ProviderCommand, command_text,
};
use crate::contracts::{
    Call, ControlReply, Entry, Fault, InvokeOutcome, LiveEvent, NoticeLevel, Page, PendingInput,
    PendingKind, Phase, Pos, PreviewState, QueueId, Record, ResultOf, SessionId, Snapshot,
    ToolPreview, TurnId, Undelivered, UserText,
};
use crate::providers::catalog::management::ModelKey;
use crate::sanitize::sanitize_text;
use crate::terminal::frontend::clock::{Clock, SystemClock};
use crate::terminal::frontend::composer::{
    Composer, ComposerPresentation, ComposerStyle, ComposerTokens, DefaultAction, KeyStroke,
};
use crate::terminal::frontend::input::{
    EXTERNAL_EDITOR_KEY, InputEvent, PROMPT_SEARCH_KEY, TOGGLE_EXPANDED_KEYS, TOGGLE_THINKING_KEY,
};
use crate::terminal::frontend::native;
use crate::terminal::frontend::picker::{
    MaskedPrompt, ModelPicker, PickerPresentation, PickerStyle, ProviderActionReply,
    ProviderOverview, SecretInput, masked_prompt_frame, model_label,
};
use crate::terminal::frontend::recall::Load;
use crate::terminal::frontend::render::markdown::{self, MarkdownStream, MarkdownStyle};
use crate::terminal::frontend::render::report::fault_report;
use crate::terminal::frontend::render::{
    MessagePrefixes, apply_message_prefix, fault_label, message_body_width,
    render_assistant_markdown, render_call_rows, render_record_styled_with_style, render_thinking,
    thinking_prefix, wrap_line,
};
use crate::terminal::frontend::session_port::SessionPort;
use crate::terminal::frontend::shown::ShownAs;
use crate::terminal::frontend::spacing::{
    BlockKind, TranscriptStyle, is_unpainted_blank, place_block,
};
use crate::terminal::frontend::styled::{
    self, SemanticToken, Span, StyledLine, Token, to_plain_lines, tokens,
};
use crate::terminal::frontend::theme::ThemePicker;
use crate::terminal::frontend::tool_presentation::ToolPresentation;
use crate::terminal::frontend::views::ViewInput;

/// Longest wait for a submitted prompt's record before a frame is drawn
/// without it.
const PROMPT_HANDOVER: Duration = Duration::from_millis(100);

/// Said when a correction comes just as its turn ends.
const TOO_LATE: &str = "too late for this turn: your message is back in the composer";

#[derive(Clone, Debug, PartialEq)]
pub enum PagePurpose {
    /// Session history from a snapshot bound (initial load, overflow
    /// catch-up, or gap fill).
    CatchUp,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PageToken {
    pub purpose: PagePurpose,
    pub session: Option<SessionId>,
    pub through: Pos,
    pub cursor: Pos,
}

/// Work for the event loop. `Commit`/`Live` carry rendered lines;
/// everything else is a session call or a sink mode change.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Attach,
    /// Stop showing another session in place of the open one.
    ShowMain,
    Page(PageToken),
    Prompt(UserText),
    Steer(TurnId, UserText),
    FollowUp(UserText),
    Interrupt(TurnId),
    /// Ask the model again for the unanswered end of history (`/retry`).
    RetryTurn,
    ResumeFollowUps,
    /// Take back the follow-up the user saw at `number`.
    RemoveFollowUp {
        number: usize,
        id: QueueId,
    },
    Invoke {
        name: String,
        args: Vec<String>,
    },
    /// A `Frontend`-target (UI-only) command. `draft` is the
    /// composer draft as submitted, leading `/` included.
    UiCommand {
        name: String,
        args: Vec<String>,
        draft: String,
    },
    /// Open the interactive `/theme` picker. The loop supplies the shared
    /// registry's names and the active theme.
    ThemeOpen,
    ThemePreview {
        name: String,
    },
    ThemeCancel,
    ThemeConfirm {
        name: String,
    },
    /// Fetch the selected command definitions for discovery and
    /// completion (sent on attach).
    FetchDefinitions,
    /// Ask the port for argument completions. `prefix` is the
    /// partial argument token; the reply inserts at the core's
    /// recorded token position.
    CompleteArgument {
        name: String,
        prefix: String,
        preceding: Vec<String>,
    },
    Commit(Vec<String>),
    /// Draw the recorded notice with this order through the notifier, then
    /// commit it with [`TerminalCore::commit_notice`].
    Notice(u64),
    Live(Vec<String>),
    /// Fetch and open the model picker (`query` starts its filter).
    /// `query: None` refreshes an already-open picker in place.
    ProviderOverview {
        query: Option<String>,
    },
    ProviderSelect {
        key: ModelKey,
        save_default: bool,
    },
    ProviderCycle,
    McpPicker {
        id: u64,
        action: Option<mcp::ServerAction>,
    },
    /// Run `/effort` arguments through the port; the reply is status text.
    Effort {
        arguments: Vec<String>,
    },
    /// Re-read route capability and next-request effort from the port.
    EffortRefresh,
    ProviderModel {
        arguments: Vec<String>,
    },
    ProviderLogin {
        arguments: Vec<String>,
    },
    ProviderLogout {
        arguments: Vec<String>,
    },
    ProviderSecret {
        secret: SecretInput,
    },
    ProviderCancelSecret,
    /// Hand the terminal to the user's editor with the current draft.
    OpenExternalEditor,
    /// Redraw the retained transcript for the current [`ReplayView`],
    /// through the same replacement a resize or `/reload` uses.
    ReplayView,
    Resize {
        width: u16,
        height: u16,
    },
    /// Run a `!` command. Output goes to [`TerminalCore::shell_sink`] and the
    /// reply to [`TerminalCore::on_shell_done`].
    RunShell(crate::user_shell::ShellCommand),
    /// Stop the running command.
    StopShell,
    /// Read the saved sessions for `/resume`. With a `query`, open the one
    /// session it names if there is exactly one.
    SessionList {
        all_directories: bool,
        query: Option<String>,
    },
    SessionSwitch {
        id: SessionId,
    },
    SessionNew {
        title: Option<String>,
    },
    /// Name the session, or show its name.
    SessionName {
        title: Option<String>,
    },
    SessionInfo,
    /// Read the open session's prompts for `/rewind`.
    RewindList,
    /// Leave for a fork from before the prompt at this position.
    Rewind {
        prompt: Pos,
    },
    /// Read the saved prompts in the background.
    LoadPrompts(Load),
    Quit,
    /// Terminal failure (a `Fault::Save` from the session): the
    /// loop finishes the sink and returns this error instead of
    /// continuing against a session that can no longer persist.
    Fatal(Fault),
}

#[derive(Clone, Debug)]
struct Collecting {
    name: String,
    args: Vec<String>,
}

/// Terminal-local slash actions. A registered definition with the
/// same name takes precedence; these only fire when no selected
/// registration shadows them. The same actions stay available on
/// keyboard shortcuts (Alt+Enter follow-up, Ctrl-C interrupt).
const LOCAL_COMMANDS: [&str; 7] = [
    "commands",
    "editor",
    "steer",
    "followup",
    "interrupt",
    "resume-followups",
    "remove-followup",
];

/// Active Tab-completion cycle: candidates for one token, the
/// current choice, and the char index where the token starts.
#[derive(Clone, Debug)]
struct Completion {
    candidates: Vec<String>,
    index: usize,
    token_start: usize,
}

/// An outstanding `CompleteArgument` request and the char index its
/// token starts at in the draft.
#[derive(Clone, Debug)]
struct PendingCompletion {
    token_start: usize,
}

pub type TranscriptPreview = (TurnId, u64, u64);
type PreviewKey = TranscriptPreview;

/// Identity of the retained inline source a replay may render. Work
/// captured with one boundary must not be applied after the session,
/// accepted history, preview identity, committed source offset or
/// source revision changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptBoundary {
    pub session: Option<SessionId>,
    /// Accepted position included by the source, including live
    /// accepted records printed ahead of the snapshot bound.
    pub through: Pos,
    /// Active preview attempt identity, if any.
    pub preview: Option<TranscriptPreview>,
    /// Stable source bytes already committed from the active preview.
    pub committed_source_offset: usize,
    /// Bumped when retained source changes without otherwise changing
    /// the fields above (same-length preview corrections, replays
    /// invalidated by notices, interruptions, overflow or reattach).
    pub source_revision: u64,
}

/// Rows rendered from retained source at a target width, paired with
/// the boundary they represent. The sink replacement operation takes
/// only the rows; scheduling uses the boundary to reject stale work.
#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptReplay {
    pub boundary: TranscriptBoundary,
    pub rows: Vec<StyledLine>,
    /// Kind of the last replayed block, so live commits continue the gap rule.
    pub last_block: Option<BlockKind>,
    /// Calls in history that have no result there. They have no row here: the
    /// tool tracker draws them, and needs their arguments for it.
    pub open_calls: Vec<Call>,
    /// Work counters for the replay pass (pages/records/source/rows/time).
    pub stats: ReplayStats,
}

/// Rendered display-row budget for a collapsed replay.
pub const TRANSCRIPT_ROW_BUDGET: usize = 4000;
/// Source-byte budget for the committed preview and oversized prose text in a
/// collapsed replay. Raw tool outcomes and extension payloads are never cut by
/// it; rendered rows bound the window and segments release raw records.
pub const TRANSCRIPT_SOURCE_BYTE_BUDGET: usize = 1024 * 1024;
/// Bounded display-only replay notices (count and UTF-8 bytes).
pub(super) const REPLAY_NOTICE_LIMIT: usize = 512;
pub(super) const REPLAY_NOTICE_BYTE_BUDGET: usize = 64 * 1024;
pub(super) const TRANSCRIPT_STREAM_BYTE_BUDGET: usize = 32 * 1024;
/// While thinking is shown, the unaccepted step occupies only the live area.
const LIVE_THINKING_TAIL_BYTES: usize = 32 * 1024;
/// Expanded replays (Ctrl+O) keep a larger, still bounded, row window.
pub const EXPANDED_ROW_BUDGET: usize = 8000;
pub const EXPANDED_SOURCE_BYTE_BUDGET: usize = 4 * 1024 * 1024;
/// `/history n` selects the newest `n` records up to a safety row cap and a
/// prose text fit cap; `/history all` removes row and record caps.
pub const HISTORY_ROW_CAP: usize = 50_000;
pub const HISTORY_SOURCE_BYTE_CAP: usize = 32 * 1024 * 1024;

/// How much older history a replay reads beyond the default window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HistoryDepth {
    /// The newest part of the session within the mode's row budget.
    #[default]
    Newest,
    /// The newest `n` records (`/history n`).
    Records(usize),
    /// The entire session, without row or record caps (`/history all`).
    All,
}

/// Display choices that change what a replay renders.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReplayView {
    pub expanded: bool,
    pub thinking_visible: bool,
    pub history: HistoryDepth,
}

/// Row, per-record source and record caps for one replay pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ReplayBudget {
    /// Display rows kept in the final rebuilt window.
    pub rows: usize,
    /// Committed preview suffix budget and prose text fit budget.
    pub source_bytes: usize,
    /// History records selected (`usize::MAX` unless `/history n`).
    pub records: usize,
}

impl ReplayView {
    pub(super) fn budget(self) -> ReplayBudget {
        match (self.history, self.expanded) {
            (HistoryDepth::Newest, false) => ReplayBudget {
                rows: TRANSCRIPT_ROW_BUDGET,
                source_bytes: TRANSCRIPT_SOURCE_BYTE_BUDGET,
                records: usize::MAX,
            },
            (HistoryDepth::Newest, true) => ReplayBudget {
                rows: EXPANDED_ROW_BUDGET,
                source_bytes: EXPANDED_SOURCE_BYTE_BUDGET,
                records: usize::MAX,
            },
            (HistoryDepth::Records(n), _) => ReplayBudget {
                rows: HISTORY_ROW_CAP,
                source_bytes: HISTORY_SOURCE_BYTE_CAP,
                records: n,
            },
            (HistoryDepth::All, _) => ReplayBudget {
                rows: usize::MAX,
                source_bytes: usize::MAX,
                records: usize::MAX,
            },
        }
    }
}

/// Counters returned with every [`TranscriptReplay`] for instrumentation
/// and offline tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReplayStats {
    pub pages_read: usize,
    /// Records returned by page reads (cumulative read work, including raw
    /// outcomes released after their segment rendered).
    pub records_read: usize,
    /// History records rendered into the candidate replay window.
    pub retained_records: usize,
    /// Source bytes of rendered history records plus preview and stream source.
    pub retained_source_bytes: usize,
    /// Peak raw source bytes held in the unrendered working set at once (plus
    /// preview and stream source). Completed segments release raw records.
    pub peak_retained_bytes: usize,
    /// Peak raw source bytes of the single bottom segment held open while
    /// fetching toward its left semantic boundary. One indivisible tool group
    /// can exceed normal batch bounds; closed groups above it are released.
    pub peak_open_segment_bytes: usize,
    pub rendered_rows: usize,
    pub elapsed_nanos: u64,
    pub truncated: bool,
}

/// Block kind of one accepted record for separation.
fn record_block_kind(record: &Record) -> BlockKind {
    if shell::is_shell_record(record) {
        return BlockKind::Shell;
    }
    match &record.entry {
        Entry::User(_) | Entry::Message(_) => BlockKind::User,
        Entry::Assistant(reply) if !reply.text.trim().is_empty() => BlockKind::Prose,
        Entry::Assistant(_) | Entry::Tool(_) => BlockKind::ToolGroup,
        Entry::Extension(_) => BlockKind::Extension,
    }
}

fn bounded_tail(text: &str, max_bytes: usize) -> &str {
    &text[text.ceil_char_boundary(text.len().saturating_sub(max_bytes))..]
}

pub(super) fn bounded_suffix(text: &str, max_bytes: usize) -> String {
    bounded_tail(text, max_bytes).to_string()
}

fn keep_live_tail(mut rows: Vec<StyledLine>, height: usize) -> Vec<StyledLine> {
    rows.drain(..rows.len().saturating_sub(height));
    rows
}

/// One notice on the single notice path. `owner` is `None` for notices
/// Mote itself posts. `persist` asks for the notice to be saved with the
/// session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub level: NoticeLevel,
    pub owner: Option<String>,
    pub persist: bool,
}

impl Notice {
    /// A notice Mote posts itself: no owner, not saved.
    pub fn mote(text: impl Into<String>, level: NoticeLevel) -> Notice {
        Notice {
            text: text.into(),
            level,
            owner: None,
            persist: false,
        }
    }
}

/// Longest notice text kept, in characters. Longer text is cut with an ellipsis.
pub const NOTICE_MAX_CHARS: usize = 4_000;

/// Sanitised, bounded text of a notice. Escape sequences and control
/// characters are removed, and line breaks are kept (a `/help` report is
/// several lines).
pub fn clean_notice_text(text: &str) -> String {
    let flat = text
        .lines()
        .map(|line| {
            sanitize_text(line)
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    let trimmed = flat.trim();
    if trimmed.chars().count() > NOTICE_MAX_CHARS {
        let mut cut: String = trimmed.chars().take(NOTICE_MAX_CHARS - 1).collect();
        cut.push('…');
        cut
    } else {
        trimmed.to_string()
    }
}

/// Display-only facts that accepted history cannot reconstruct. They are
/// anchored after the accepted position that had been printed when emitted.
#[derive(Clone, Debug)]
pub(super) struct ReplayNotice {
    pub session: Option<SessionId>,
    pub after: Pos,
    pub order: u64,
    pub text: String,
    pub level: NoticeLevel,
    pub owner: Option<String>,
    pub persist: bool,
    /// Posted while calls were grouped, so printed above that group.
    pub above_group: bool,
    /// A persisted notice whose save has succeeded. It is drawn once more,
    /// then left out of the in-memory list: replay reads it from the session.
    pub saved: bool,
}

/// Stable streamed source printed for an attempt that was later discarded
/// by retry or interruption. The accepted history does not contain that
/// attempt, so replay renders this source before the lifecycle marker.
#[derive(Clone, Debug)]
pub(super) struct ReplayStream {
    pub session: Option<SessionId>,
    pub after: Pos,
    pub order: u64,
    pub source: String,
}

/// Stable preview blocks committed to scrollback whose accepted
/// record has not been printed yet, retained across an overflow
/// reattach that no longer reports the same preview key (typically
/// an idle snapshot taken after the final `Accepted` but before
/// it was read). The next matching accepted Assistant record
/// during catch-up prints only the suffix beyond `printed_source`;
/// unrelated history is never sliced by it, and it is dropped when
/// catch-up completes without a match.
struct RetainedPrinted {
    text: String,
    stream: MarkdownStream,
}

/// Whether a record came from the live subscription or a history page.
/// Tracker ownership applies only to live records and is captured when
/// that event arrives, before paging can delay its rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecordOrigin {
    History,
    Live { tracker_owned: bool },
}

/// Keys that reach the native provider layer even when an extension UI
/// host has focus (the picker's own keys are handled by its modal state).
pub fn is_provider_global_shortcut(input: &InputEvent) -> bool {
    matches!(input, InputEvent::Key(stroke) if stroke.key == "ctrl+p")
}

/// The rows Mote draws above the composer itself, by view ID and from the top:
/// the wait before a retry, and the messages that wait. A layout moves and hides
/// them like the views of plugins.
pub const NATIVE_VIEWS: [&str; 2] = ["retry", "queue"];

pub struct TerminalCore {
    width: u16,
    height: u16,
    started: bool,
    session: Option<SessionId>,
    session_fresh: bool,
    startup_empty: bool,
    /// Confirmed/pending/active effort state from the attach snapshot and
    /// live `Effort` events.
    effort: crate::contracts::EffortState,
    /// Route capability and next-request resolution, refreshed from the
    /// port after each effort change or attach. `None` until the first
    /// refresh, so no badge is shown before the route is known.
    effort_route: Option<crate::contracts::EffortStatus>,
    startup: startup::Startup,
    /// Highest position printed to scrollback, per session.
    printed: HashMap<Option<SessionId>, Pos>,
    /// Snapshot bound for page requests.
    bound: Pos,
    /// Bound of the in-flight catch-up paging, kept separate from
    /// `bound` so live completions advancing `bound` cannot
    /// invalidate a held page reply.
    catchup_through: Option<Pos>,
    /// Whether the initial/catch-up paging has finished.
    paging_done: bool,
    /// Live accepted records held until paging reaches them.
    /// Held live records (`pos -> (record, tracker_owned)`).
    /// `tracker_owned` is captured when the record arrives:
    /// only then may printing suppress the call/outcome lines
    /// the bridge's tool tracker already owns. Catch-up page
    /// records are never tracker-owned, so historical calls are
    /// never lost to suppression.
    buffered: BTreeMap<Pos, (Record, bool)>,
    /// Per-position rendered rows prepared for buffered live records
    /// (for example catch-up tool summaries prepared before flushing).
    buffered_rendered: HashMap<Pos, Vec<StyledLine>>,
    /// Rows rendered for unresolved calls after all buffered live records
    /// have been flushed (for example catch-up ending outside a turn).
    buffered_tail_rendered: Vec<StyledLine>,
    active_turn: Option<TurnId>,
    phase: Phase,
    step: u64,
    attempt: u64,
    pending_input: Vec<PendingInput>,
    /// Selected command definitions from the last discovery reply.
    definitions: Vec<CommandDefinition>,
    /// The last definitions fetch failed and its notice was posted.
    definitions_failed: bool,
    completion: Option<Completion>,
    pending_completion: Option<PendingCompletion>,
    /// Cumulative preview text of the current attempt.
    partial: String,
    partial_thinking: String,
    thinking_prefix: Vec<StyledLine>,
    thinking_live: OnceCell<Vec<StyledLine>>,
    /// The call the model is writing now, before the reply is accepted.
    provisional_tool: Option<(ToolPreview, ToolPresentation)>,
    calls: Vec<crate::contracts::CallActivity>,
    preview_key: Option<PreviewKey>,
    /// A preview obtained with an attach belongs after that snapshot's history.
    preview_after: Pos,
    /// Byte offset into `partial` already committed to scrollback.
    printed_source: usize,
    markdown_style: MarkdownStyle,
    message_prefixes: MessagePrefixes,
    /// Spacing from `mote.ui.register_transcript`; shared with replay.
    transcript_style: TranscriptStyle,
    /// Kind of the last block printed to scrollback, for the gap rule.
    last_block: Option<BlockKind>,
    markdown: MarkdownStream,
    markdown_live: Vec<StyledLine>,
    /// Optional structured/legacy composer and picker styles from the
    /// active Lua UI hooks. `None` keeps the shipped plain presentation.
    composer_style: Option<ComposerStyle>,
    picker_style: Option<PickerStyle>,
    /// Printed stable prefix retained across a reattach whose
    /// snapshot does not carry the tracked preview key. See
    /// [`RetainedPrinted`].
    retained_printed: Option<RetainedPrinted>,
    /// The one draft store (decision 0026): Rust owns
    /// draft/cursor/selection/undo even when a selected Lua
    /// editor interprets the keys. Legacy input edits it through
    /// the same `Composer` default path the loop uses for a
    /// deferred key, so there is exactly one editing model.
    composer: Composer,
    /// Rows supplied by the UI bridge (live tool-group rows plus
    /// registered view rows) drawn immediately above the prompt.
    above_composer: Vec<String>,
    above_composer_styled: Vec<StyledLine>,
    /// How many of those rows belong to open tool groups.
    above_composer_tool_rows: usize,
    /// Structured lines emitted alongside the compatibility `Effect`
    /// rows. The loop drains them when the matching effect runs.
    styled_commits: std::cell::RefCell<Vec<Vec<StyledLine>>>,
    styled_live: std::cell::RefCell<Option<Vec<StyledLine>>>,
    /// The bridge draws [`NATIVE_VIEWS`] among the views of plugins.
    external_views: bool,
    /// Rows reserved below the composer by the UI bridge's styled footer.
    footer_height: usize,
    /// True while the bridge's tool-group tracker owns call rows
    /// (live and committed): the core suppresses its per-call
    /// lines (decision 0020).
    external_tools: bool,
    /// Set by the loop per live event: the bridge tracker will
    /// mirror this event (host present, paging complete).
    /// Captured into buffered records at arrival time.
    tracker_active: bool,
    /// See [`TerminalCore::set_group_open`].
    group_open: bool,
    /// Start index of `above_composer` within the last computed
    /// live frame (for pointer routing); interior because
    /// `live_frame` takes `&self`.
    last_above_start: std::cell::Cell<Option<usize>>,
    /// Submitted text retained until the session accepts it, so an
    /// unmatched control restores the draft.
    submitted_text: Option<String>,
    collecting: Option<Collecting>,
    /// The invoke awaiting its reply, so `MissingArgs` can resume
    /// collection with the arguments already given.
    invoking: Option<(String, Vec<String>)>,
    /// The running `!` command and the runs history does not hold.
    shell: shell::ShellState,
    /// Native model picker; while open it owns keyboard input and
    /// leaves the composer draft untouched.
    picker: Option<ModelPicker>,
    /// The `/resume` list; while open it owns keyboard input.
    session_picker: Option<sessions::SessionPicker>,
    /// The `/login` list; while open it owns keyboard input.
    login_picker: Option<connect::LoginPicker>,
    mcp_picker: Option<mcp::McpPicker>,
    mcp_picker_id: u64,
    /// The open list of a plugin.
    plugin_picker: Option<pick::PluginPicker>,
    /// The row chosen from it, until the plugin is told.
    pick_choice: Option<PickChoice>,
    /// Why a prompt cannot be sent for lack of a model.
    model_missing: Option<String>,
    /// A prompt was held back until a model is connected.
    awaiting_model: bool,
    /// The double Escape and the notice of a rewind in progress.
    rewind: rewind::RewindState,
    context_notice: context::ContextNotice,
    prompt_search: Option<recall::PromptSearch>,
    /// Native theme picker; while open it owns keyboard input without
    /// touching the composer draft or the active turn.
    theme_picker: Option<ThemePicker>,
    /// Last name sent to the loop for live preview, to avoid duplicate
    /// palette swaps on unrelated keys.
    theme_previewed: Option<String>,
    /// Native masked `/login` prompt; secrets never reach the draft.
    masked: Option<MaskedPrompt>,
    clock: Arc<dyn Clock>,
    /// Monotonic revision of retained transcript source. Width-only
    /// changes do not alter source; commits, preview corrections and
    /// source invalidations do.
    transcript_revision: std::cell::Cell<u64>,
    pub(super) replay_notices: Vec<ReplayNotice>,
    /// Notices posted from paths that cannot return effects. Drained by
    /// [`TerminalCore::take_notice_effects`] on the live step.
    pending_notices: Vec<Notice>,
    /// True while a `mote.ui.register_notice` notifier is active: the loop then
    /// renders each notice through it before committing.
    notifier_active: bool,
    /// Orders of `persist = true` notices waiting to be saved with the
    /// session. The loop drains them through `SessionPort::save_notice`.
    persist_queue: Vec<u64>,
    /// Orders of recorded notices not yet drawn (a notifier is active).
    /// Together with `persist_queue` they are never trimmed.
    undrawn_notices: BTreeSet<u64>,
    /// Ids of the undelivered batches already restored to the composer (see
    /// `restore_batch`).
    restored_undelivered: BTreeSet<(Option<SessionId>, u64)>,
    /// What the session shown in place of the open one is called.
    shown: Option<ShownAs>,
    /// The next attach changes only which session is shown, so what belongs
    /// to the last one is kept for when it comes back.
    turning: bool,
    /// Drafts of the sessions that are not on screen, with the cursor.
    drafts: BTreeMap<Option<SessionId>, (String, usize)>,
    /// A view drawn in place of the composer, and where its text field is.
    replacement: Option<(Vec<StyledLine>, Option<ViewInput>)>,
    /// The draft from before that view came, and its session.
    set_aside: Option<(Option<SessionId>, String, usize)>,
    /// Live rows of the last drawn frame above the composer, and how many
    /// of its natural rows were content rather than gap.
    composer_hold: usize,
    composer_hold_content: usize,
    composer_hold_gap: usize,
    /// The next drawn frame may move the composer up.
    composer_hold_released: bool,
    /// The last drawn frame showed the startup view.
    composer_hold_startup: bool,
    /// Rows of the last computed frame from the composer down, without
    /// the gap above it.
    last_composer_rows: std::cell::Cell<usize>,
    /// Gap rows of the last computed frame above the composer.
    last_gap_rows: std::cell::Cell<usize>,
    /// When a submitted prompt left the draft, until its record arrives.
    prompt_sent: Option<Instant>,
    countdown: Option<retry::Countdown>,
    pub(super) replay_streams: Vec<ReplayStream>,
    replay_notice_order: u64,
    replay_notice_bytes: usize,
    replay_truncated: bool,
    /// Expanded tool output and history depth for the next replay.
    pub(super) replay_view: ReplayView,
    /// A first quit gesture waiting for the second.
    quit_armed: Option<quit::QuitArm>,
    quit: bool,
}

impl TerminalCore {
    pub fn new(width: u16, height: u16) -> TerminalCore {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        TerminalCore {
            width: width.max(1),
            height: height.max(1),
            started: false,
            session: None,
            session_fresh: false,
            startup_empty: false,
            effort: crate::contracts::EffortState::default(),
            effort_route: None,
            startup: Default::default(),
            printed: HashMap::new(),
            bound: 0,
            catchup_through: None,
            paging_done: false,
            buffered: BTreeMap::new(),
            buffered_rendered: HashMap::new(),
            buffered_tail_rendered: Vec::new(),
            active_turn: None,
            phase: Phase::Idle,
            step: 0,
            attempt: 0,
            pending_input: Vec::new(),
            definitions: Vec::new(),
            definitions_failed: false,
            completion: None,
            pending_completion: None,
            partial: String::new(),
            partial_thinking: String::new(),
            thinking_prefix: thinking_prefix(),
            thinking_live: OnceCell::new(),
            provisional_tool: None,
            calls: Vec::new(),
            preview_key: None,
            preview_after: 0,
            printed_source: 0,
            markdown_style: MarkdownStyle::default(),
            message_prefixes: MessagePrefixes::default(),
            transcript_style: TranscriptStyle::default(),
            last_block: None,
            markdown: MarkdownStream::new(MarkdownStyle::default()),
            markdown_live: Vec::new(),
            composer_style: None,
            picker_style: None,
            retained_printed: None,
            composer: Composer::new(),
            above_composer: Vec::new(),
            above_composer_styled: Vec::new(),
            above_composer_tool_rows: 0,
            styled_commits: std::cell::RefCell::new(Vec::new()),
            styled_live: std::cell::RefCell::new(None),
            external_views: false,
            footer_height: 0,
            external_tools: false,
            tracker_active: false,
            group_open: false,
            last_above_start: std::cell::Cell::new(None),
            submitted_text: None,
            collecting: None,
            invoking: None,
            shell: Default::default(),
            picker: None,
            theme_picker: None,
            session_picker: None,
            login_picker: None,
            mcp_picker: None,
            mcp_picker_id: 0,
            plugin_picker: None,
            pick_choice: None,
            model_missing: None,
            awaiting_model: false,
            rewind: rewind::RewindState::default(),
            countdown: None,
            context_notice: Default::default(),
            prompt_search: None,
            theme_previewed: None,
            masked: None,
            clock,
            transcript_revision: std::cell::Cell::new(0),
            replay_notices: Vec::new(),
            pending_notices: Vec::new(),
            notifier_active: false,
            persist_queue: Vec::new(),
            undrawn_notices: BTreeSet::new(),
            restored_undelivered: BTreeSet::new(),
            shown: None,
            turning: false,
            drafts: BTreeMap::new(),
            replacement: None,
            set_aside: None,
            composer_hold: 0,
            composer_hold_content: 0,
            composer_hold_gap: 0,
            last_gap_rows: std::cell::Cell::new(0),
            prompt_sent: None,
            composer_hold_released: false,
            composer_hold_startup: false,
            last_composer_rows: std::cell::Cell::new(0),
            replay_streams: Vec::new(),
            replay_notice_order: 0,
            replay_notice_bytes: 0,
            replay_truncated: false,
            replay_view: ReplayView::default(),
            quit_armed: None,
            quit: false,
        }
    }

    pub fn width(&self) -> usize {
        self.width as usize
    }

    pub fn is_quit(&self) -> bool {
        self.quit
    }

    pub fn set_clock(&mut self, clock: Arc<dyn Clock>) {
        self.clock = clock;
    }

    /// Supply the session port's cached fresh-session eligibility. The
    /// dismissal latch is bound to the live core session and survives
    /// reloads and overflow reattachs.
    pub fn set_session_fresh(&mut self, fresh: bool) {
        self.session_fresh = fresh;
    }

    /// Keep the composer from moving up by itself. Call it on every live
    /// frame just before it is drawn: `committed` is the number of rows
    /// written above it in the same write, and `below` the rows the frame
    /// has under the composer's own (a footer). When live content goes
    /// away (a discarded preview, a queue row) and less was committed, blank
    /// rows make up the difference until later commits absorb them. A change
    /// of gap alone, with nothing committed and no content lost, is let
    /// through: it is how a turn that printed nothing ends. The startup view
    /// going away releases the hold.
    pub fn hold_composer(&mut self, committed: usize, below: usize, frame: &mut Vec<StyledLine>) {
        let startup = self.startup_active();
        let mut released = std::mem::take(&mut self.composer_hold_released);
        released |= std::mem::replace(&mut self.composer_hold_startup, startup) && !startup;
        let above = frame
            .len()
            .saturating_sub(self.last_composer_rows.get() + below);
        let gap = self.last_gap_rows.get().min(above);
        let content = above - gap;
        let mut floor = if released {
            0
        } else {
            self.composer_hold.saturating_sub(committed)
        };
        if committed == 0 && content >= self.composer_hold_content {
            floor = floor.saturating_sub(self.composer_hold_gap.saturating_sub(gap));
        }
        let room = (self.height as usize).saturating_sub(frame.len());
        let pad = floor.saturating_sub(above).min(room);
        if pad > 0 {
            frame.splice(0..0, std::iter::repeat_n(StyledLine::default(), pad));
            self.last_above_start
                .set(self.last_above_start.get().map(|start| start + pad));
        }
        self.composer_hold = above + pad;
        self.composer_hold_content = content;
        self.composer_hold_gap = gap;
    }

    /// A submitted prompt has left the composer and is not in the transcript
    /// yet, so a frame drawn now would show it in neither. The loop keeps the
    /// last frame meanwhile, for at most `PROMPT_HANDOVER`.
    pub fn prompt_in_flight(&self) -> bool {
        self.prompt_sent
            .is_some_and(|sent| self.clock.now().duration_since(sent) < PROMPT_HANDOVER)
    }

    /// Let the next frame move the composer up: the transcript was redrawn,
    /// the terminal resized or the user ran an action that removes rows.
    pub fn release_composer_hold(&mut self) {
        self.composer_hold_released = true;
    }

    pub fn wants_tick(&self) -> bool {
        self.active_turn.is_some() || self.shell_running() || self.quit_armed.is_some()
    }

    pub fn printed_through(&self, session: &Option<SessionId>) -> Pos {
        self.printed.get(session).copied().unwrap_or(0)
    }

    /// Accepted tool calls whose outcome has not yet been recorded.
    pub fn open_calls(&self) -> Vec<crate::contracts::CallActivity> {
        self.calls
            .iter()
            .filter(|call| call.outcome().is_none())
            .cloned()
            .collect()
    }

    /// Identity of the retained inline transcript source currently
    /// represented by the core. A replay prepared against an older
    /// boundary is stale.
    pub fn transcript_boundary(&self) -> TranscriptBoundary {
        let buffered_through = self.buffered.keys().next_back().copied().unwrap_or(0);
        TranscriptBoundary {
            session: self.session.clone(),
            through: self.bound.max(self.printed_here()).max(buffered_through),
            preview: self.preview_key,
            committed_source_offset: self.printed_source,
            source_revision: self.transcript_revision.get(),
        }
    }

    fn bump_transcript_revision(&self) {
        self.transcript_revision
            .set(self.transcript_revision.get().saturating_add(1));
    }

    /// Append a notice record and return its order. The caller trims with
    /// [`TerminalCore::trim_replay_notices`] once it has marked what the
    /// record still waits for.
    fn push_replay_notice(
        &mut self,
        session: Option<SessionId>,
        after: Pos,
        mut text: String,
        level: NoticeLevel,
        owner: Option<String>,
        persist: bool,
    ) -> u64 {
        if text.len() > REPLAY_NOTICE_BYTE_BUDGET {
            text = bounded_suffix(&text, REPLAY_NOTICE_BYTE_BUDGET);
            self.replay_truncated = true;
        }
        let order = self.replay_notice_order;
        self.replay_notice_order = self.replay_notice_order.wrapping_add(1);
        self.replay_notice_bytes += text.len();
        self.replay_notices.push(ReplayNotice {
            session,
            after,
            order,
            text,
            level,
            owner,
            persist,
            above_group: self.group_open,
            saved: false,
        });
        self.bump_transcript_revision();
        order
    }

    /// Lifecycle markers are small; bound pathological retry loops by both
    /// count and UTF-8 bytes, keeping the newest. A notice still waiting to
    /// be drawn or saved is skipped, so a burst larger than the bound loses
    /// none; it is trimmed by a later call. A saved notice comes back from
    /// the session, so dropping it hides nothing.
    fn trim_replay_notices(&mut self) {
        let mut waiting: Option<BTreeSet<u64>> = None;
        let mut index = 0;
        while index < self.replay_notices.len()
            && (self.replay_notices.len() > REPLAY_NOTICE_LIMIT
                || self.replay_notice_bytes > REPLAY_NOTICE_BYTE_BUDGET)
        {
            let order = self.replay_notices[index].order;
            let waiting = waiting.get_or_insert_with(|| {
                let mut waiting = self.undrawn_notices.clone();
                waiting.extend(self.persist_queue.iter().copied());
                waiting
            });
            if waiting.contains(&order) {
                index += 1;
                continue;
            }
            let removed = self.replay_notices.remove(index);
            self.replay_truncated |= !removed.saved;
            self.replay_notice_bytes = self.replay_notice_bytes.saturating_sub(removed.text.len());
        }
    }

    fn push_replay_stream(&mut self, session: Option<SessionId>, after: Pos, mut source: String) {
        if source.is_empty() {
            return;
        }
        if source.len() > TRANSCRIPT_STREAM_BYTE_BUDGET {
            source = bounded_suffix(&source, TRANSCRIPT_STREAM_BYTE_BUDGET);
            self.replay_truncated = true;
        }
        let order = self.replay_notice_order;
        self.replay_notice_order = self.replay_notice_order.wrapping_add(1);
        self.replay_streams.push(ReplayStream {
            session,
            after,
            order,
            source,
        });
        let mut total: usize = self
            .replay_streams
            .iter()
            .map(|stream| stream.source.len())
            .sum();
        while (total > TRANSCRIPT_STREAM_BYTE_BUDGET
            || self.replay_streams.len() > REPLAY_NOTICE_LIMIT)
            && self.replay_streams.len() > 1
        {
            self.replay_truncated = true;
            let removed = self.replay_streams.remove(0);
            total = total.saturating_sub(removed.source.len());
        }
        self.bump_transcript_revision();
    }

    fn committed_preview_source(&self) -> String {
        let stream = self
            .retained_printed
            .as_ref()
            .map(|retained| &retained.stream)
            .unwrap_or(&self.markdown);
        let source = stream.committed_source();
        let end = source.len().min(self.printed_source);
        if !source.is_char_boundary(end) {
            return String::new();
        }
        // Only the newest source suffix within the replay budget is needed to
        // render the committed preview; never clone an arbitrarily long history.
        let start = end.saturating_sub(self.replay_view.budget().source_bytes);
        let mut start = start;
        while start < end && !source.is_char_boundary(start) {
            start += 1;
        }
        source[start..end].to_string()
    }

    fn store_replay_stream(&mut self) {
        // Retain the full discarded preview source, including the still-open
        // transient tail that was shown live but never committed as stable
        // blocks; a source-backed replacement must render it once.
        let source = bounded_suffix(&self.partial, TRANSCRIPT_SOURCE_BYTE_BUDGET);
        self.push_replay_stream(self.session.clone(), self.printed_here(), source);
    }

    /// The open model picker, for keyboard tests and focused state
    /// assertions.
    pub fn provider_picker(&self) -> Option<&ModelPicker> {
        self.picker.as_ref()
    }

    /// The open masked secret prompt, if `/login` is waiting for one.
    pub fn masked_prompt(&self) -> Option<&MaskedPrompt> {
        self.masked.as_ref()
    }

    /// True while a native picker or prompt owns input (and must bypass
    /// the extension UI bridge so real keys reach it).
    pub fn provider_modal_active(&self) -> bool {
        self.picker.is_some()
            || self.masked.is_some()
            || self.theme_picker.is_some()
            || self.session_picker.is_some()
            || self.login_picker.is_some()
            || self.mcp_picker.is_some()
            || self.plugin_picker.is_some()
            || self.prompt_search.is_some()
    }

    /// The open theme picker, for focused tests and rendering.
    pub fn theme_picker(&self) -> Option<&ThemePicker> {
        self.theme_picker.as_ref()
    }

    /// Open `/theme` over an explicit registry snapshot while leaving the
    /// composer draft, focus and session untouched.
    pub fn open_theme_picker(&mut self, names: Vec<String>, current: &str) {
        self.theme_picker = Some(ThemePicker::new(names, current));
        self.theme_previewed = Some(current.to_string());
    }

    pub fn draft(&self) -> &str {
        self.composer.draft()
    }

    /// The shared composer (draft/cursor/selection/menu). The loop
    /// routes plugin editor input through it when a UI host is
    /// present; legacy input edits the same store.
    pub fn composer(&self) -> &Composer {
        &self.composer
    }

    pub fn composer_mut(&mut self) -> &mut Composer {
        &mut self.composer
    }

    pub fn height(&self) -> usize {
        self.height as usize
    }

    pub fn active_turn(&self) -> Option<TurnId> {
        self.active_turn
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn markdown_style(&self) -> &MarkdownStyle {
        &self.markdown_style
    }

    pub fn message_prefixes(&self) -> &MessagePrefixes {
        &self.message_prefixes
    }

    pub fn step(&self) -> u64 {
        self.step
    }

    pub fn attempt(&self) -> u64 {
        self.attempt
    }

    pub fn pending_input(&self) -> &[PendingInput] {
        &self.pending_input
    }

    pub fn definitions(&self) -> &[CommandDefinition] {
        &self.definitions
    }

    pub fn paging_done(&self) -> bool {
        self.paging_done
    }

    /// Replace the whole draft (command replies, restored
    /// submissions), cursor at the end, through the composer so
    /// selection and menu stay consistent with the text.
    fn set_draft(&mut self, text: &str) {
        let cursor = text.chars().count();
        self.composer.load_draft(text, cursor);
    }

    /// Empty the draft as one edit, so undo brings it back.
    fn clear_draft(&mut self) {
        self.composer.replace_draft("");
    }

    /// Render the current live frame as an effect without input.
    pub fn render_live(&self) -> Effect {
        self.live()
    }

    /// Post a notice built by a caller with no notice of its own, at the
    /// level the caller passes. Shortcut ties, refresh failures and editor
    /// or plugin warnings come through here.
    #[must_use = "the effects draw the notice; use post_notice where they cannot be returned"]
    pub fn notify_text(&mut self, level: NoticeLevel, text: impl Into<String>) -> Vec<Effect> {
        self.notice(Notice::mote(text.into(), level))
    }

    /// Queue a notice from a path that cannot return effects. The loop
    /// drains the queue on the live step.
    pub fn post_notice(&mut self, text: impl Into<String>, level: NoticeLevel) {
        self.pending_notices.push(Notice::mote(text.into(), level));
    }

    /// Route every queued notice through [`TerminalCore::notice`].
    pub fn take_notice_effects(&mut self) -> Vec<Effect> {
        let pending = std::mem::take(&mut self.pending_notices);
        let mut effects = Vec::new();
        for notice in pending {
            effects.extend(self.notice(notice));
        }
        effects
    }

    /// Tell the core whether a notifier renders notices. Set by the UI bridge.
    pub fn set_notifier_active(&mut self, active: bool) {
        self.notifier_active = active;
    }

    /// The one notice path. Every notice Mote shows, its own or an
    /// extension's, is sanitised and bounded here, recorded for redraws
    /// (resize, expansion, resume), and drawn: natively now, or by the
    /// notifier when one is active (the loop then calls
    /// [`TerminalCore::commit_notice`]).
    #[must_use = "the effects draw the notice; use queue_notice where they cannot be returned"]
    pub fn notice(&mut self, notice: Notice) -> Vec<Effect> {
        let Some(order) = self.record_notice(notice) else {
            return Vec::new();
        };
        if self.notifier_active {
            return vec![Effect::Notice(order)];
        }
        self.commit_notice(order, None)
    }

    /// A notice drawn with the native look even when a notifier is active.
    /// Used for diagnostics and for notices a notifier posted while it ran,
    /// so a notifier cannot recurse into itself.
    #[must_use = "the effects draw the notice"]
    pub fn notice_native(&mut self, notice: Notice) -> Vec<Effect> {
        match self.record_notice(notice) {
            Some(order) => self.commit_notice(order, None),
            None => Vec::new(),
        }
    }

    /// Queue an already built notice (for example one from `mote.ui.notify`).
    pub fn queue_notice(&mut self, notice: Notice) {
        self.pending_notices.push(notice);
    }

    /// Sanitise, bound and record a notice for redraws. Returns its order,
    /// or `None` for empty text.
    fn record_notice(&mut self, notice: Notice) -> Option<u64> {
        let text = clean_notice_text(&notice.text);
        if text.is_empty() {
            return None;
        }
        let after = self.printed_here();
        let session = self.session.clone();
        let persist = notice.persist;
        let order =
            self.push_replay_notice(session, after, text, notice.level, notice.owner, persist);
        if persist {
            self.persist_queue.push(order);
        }
        if self.notifier_active {
            self.undrawn_notices.insert(order);
        }
        self.trim_replay_notices();
        Some(order)
    }

    /// Orders of persisted notices to save now.
    pub fn take_persist_queue(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.persist_queue)
    }

    /// The payload that saves the notice with this order, if it is still
    /// recorded.
    pub fn saved_notice_payload(&self, order: u64) -> Option<serde_json::Value> {
        let record = self
            .replay_notices
            .iter()
            .find(|record| record.order == order)?;
        let level = record.level.as_str();
        Some(serde_json::json!({
            "text": record.text,
            "level": level,
            "owner": record.owner,
            "above_group": record.above_group,
        }))
    }

    /// The save succeeded: replay reads the notice from the session now, so
    /// the in-memory copy goes.
    pub fn notice_saved(&mut self, order: u64) {
        if let Some(record) = self
            .replay_notices
            .iter_mut()
            .find(|record| record.order == order)
        {
            record.saved = true;
        }
    }

    /// The notice was saved with the open session while another one is shown,
    /// so it is not drawn here. The open session's transcript has it.
    pub fn notice_saved_elsewhere(&mut self, order: u64) {
        self.undrawn_notices.remove(&order);
        if let Some(index) = self
            .replay_notices
            .iter()
            .position(|record| record.order == order)
        {
            let record = self.replay_notices.remove(index);
            self.replay_notice_bytes = self.replay_notice_bytes.saturating_sub(record.text.len());
        }
    }

    /// The save failed. The notice stays for this run only, and its owner
    /// gets a diagnostic saying so.
    pub fn notice_not_saved(&mut self, order: u64, reason: &str) {
        let owner = self
            .replay_notices
            .iter()
            .find(|record| record.order == order)
            .and_then(|record| record.owner.clone());
        let text = match owner {
            Some(owner) => format!("{owner}: notice not saved, shown for this run only: {reason}"),
            None => format!("notice not saved, shown for this run only: {reason}"),
        };
        self.post_notice(text, NoticeLevel::Warning);
    }

    /// Commit a recorded notice. `rows` are the notifier's rows; `None`
    /// draws the native look.
    pub fn commit_notice(&mut self, order: u64, rows: Option<Vec<StyledLine>>) -> Vec<Effect> {
        let Some(record) = self
            .replay_notices
            .iter()
            .find(|record| record.order == order)
            .cloned()
        else {
            return Vec::new();
        };
        let rows = rows.unwrap_or_else(|| {
            reflow::replay_notice_rows(&record, self.width(), self.transcript_style.gutter)
        });
        self.undrawn_notices.remove(&order);
        if record.saved {
            self.replay_notices.retain(|kept| kept.order != order);
            self.replay_notice_bytes = self.replay_notice_bytes.saturating_sub(record.text.len());
        }
        self.trim_replay_notices();
        if rows.is_empty() {
            return Vec::new();
        }
        vec![self.emit_block(BlockKind::Notice, rows)]
    }

    /// The recorded notice with this order, for a notifier to render.
    pub(super) fn recorded_notice(&self, order: u64) -> Option<ReplayNotice> {
        self.replay_notices
            .iter()
            .find(|record| record.order == order)
            .cloned()
    }

    pub fn set_markdown_style(&mut self, style: MarkdownStyle) -> bool {
        if self.markdown_style == style {
            return false;
        }
        self.markdown_style = style.clone();
        self.markdown.set_style(style);
        self.refresh_markdown_live();
        true
    }

    pub fn set_message_prefixes(&mut self, prefixes: MessagePrefixes) -> bool {
        if self.message_prefixes == prefixes {
            return false;
        }
        self.message_prefixes = prefixes;
        self.refresh_markdown_live();
        true
    }

    /// The columns a notice's own rows have. The transcript gutter is added
    /// beside them.
    pub fn notice_width(&self) -> usize {
        self.width()
            .saturating_sub(self.transcript_style.gutter)
            .max(1)
    }

    /// The configured transcript spacing (gap and gutter).
    pub fn transcript_style(&self) -> TranscriptStyle {
        self.transcript_style
    }

    pub fn set_transcript_style(&mut self, style: TranscriptStyle) -> bool {
        if self.transcript_style == style {
            return false;
        }
        self.transcript_style = style;
        true
    }

    /// Place one block for scrollback: the gap from the last printed block,
    /// trimmed edges and gutter. Live commits, loop-owned tool groups and
    /// replay all use this rule.
    pub fn place_commit(&mut self, kind: BlockKind, rows: Vec<StyledLine>) -> Vec<StyledLine> {
        let mut placed = self.startup_before(kind);
        // Prose indents itself only when no assistant prefix supplies it.
        // The startup view draws its own margin.
        let rust_drawn = kind != BlockKind::Startup
            && (kind != BlockKind::Prose || self.message_prefixes.assistant.is_empty());
        placed.extend(place_block(
            &mut self.last_block,
            kind,
            rows,
            self.transcript_style,
            rust_drawn,
            true,
        ));
        placed
    }

    fn startup_before(&mut self, kind: BlockKind) -> Vec<StyledLine> {
        match kind {
            BlockKind::Startup => Vec::new(),
            _ => self.take_startup().unwrap_or_default(),
        }
    }

    /// Commit one block of rows in order with the effects of the core.
    pub fn emit_block(&mut self, kind: BlockKind, rows: Vec<StyledLine>) -> Effect {
        let placed = self.place_commit(kind, rows);
        self.emit_commit(placed)
    }

    /// Placement for a stable prose stage that more prose follows: its
    /// trailing blank row is Markdown paragraph spacing.
    fn place_prose_stage(&mut self, rows: Vec<StyledLine>) -> Vec<StyledLine> {
        let mut placed = self.startup_before(BlockKind::Prose);
        let rust_drawn = self.message_prefixes.assistant.is_empty();
        placed.extend(place_block(
            &mut self.last_block,
            BlockKind::Prose,
            rows,
            self.transcript_style,
            rust_drawn,
            false,
        ));
        placed
    }

    pub fn set_composer_style(&mut self, style: Option<ComposerStyle>) -> bool {
        if self.composer_style == style {
            return false;
        }
        self.composer_style = style;
        true
    }

    pub fn set_picker_style(&mut self, style: Option<PickerStyle>) -> bool {
        if self.picker_style == style {
            return false;
        }
        self.picker_style = style;
        true
    }

    fn assistant_prefix_started(&self) -> bool {
        self.markdown.committed_offset() > 0
            || self.printed_source > 0
            || self.retained_printed.is_some()
    }

    fn has_visible_transcript(&self) -> bool {
        self.printed_here() > 0
            || self.printed_source > 0
            || self.retained_printed.is_some()
            || self.markdown.committed_offset() > 0
            || !self.markdown_live.is_empty()
            || (self.thinking_visible()
                && self
                    .thinking_live
                    .get()
                    .is_some_and(|rows| !rows.is_empty()))
            || !self.above_composer_styled.is_empty()
    }

    fn reset_markdown_attempt(&mut self) {
        self.markdown.reset();
        self.markdown_live.clear();
    }

    fn refresh_markdown_live(&mut self) {
        if self.thinking_visible() {
            // The final summary may arrive with acceptance. Until then show
            // only a bounded tail of the unprinted answer, without advancing
            // the stream's printed source offset.
            let unprinted = self
                .partial
                .get(self.printed_source..)
                .unwrap_or(&self.partial);
            let tail = bounded_tail(unprinted, LIVE_THINKING_TAIL_BYTES);
            let prefix = &self.message_prefixes.assistant;
            let rows = markdown::render(
                tail,
                message_body_width(self.width(), prefix),
                &self.markdown_style,
            );
            let rows = apply_message_prefix(prefix, rows, !self.assistant_prefix_started());
            self.markdown_live = keep_live_tail(rows, self.height());
            return;
        }
        let live = if self.paging_done && !self.markdown.diverged() {
            Some(self.markdown.live(&self.partial, self.width()))
        } else {
            None
        };
        self.set_markdown_live(live);
    }

    fn set_markdown_live(&mut self, live: Option<Vec<StyledLine>>) {
        let prefix = &self.message_prefixes.assistant;
        let started = self.assistant_prefix_started();
        if self.paging_done && !self.markdown.diverged() {
            self.markdown_live = apply_message_prefix(prefix, live.unwrap_or_default(), !started);
            return;
        }
        let mut lines = Vec::new();
        if self.markdown.diverged() {
            let warning =
                "⟳ preview diverged from printed blocks; final reply will be rendered in full";
            lines.extend(self.wrap_role(warning, tokens::WARNING, self.width()));
        }
        let source = self.partial.trim_matches('\n');
        if !source.trim().is_empty() {
            let body_width = message_body_width(self.width(), prefix);
            let body = markdown::render(source, body_width, &self.markdown_style);
            lines.extend(apply_message_prefix(prefix, body, !started));
        }
        self.markdown_live = lines;
    }

    /// The explicit interrupt path (decision 0051): when an
    /// interrupt action was invoked by the UI bridge, cancel the
    /// active turn. Without an active turn this is a no-op status.
    pub fn interrupt_active(&mut self) -> Vec<Effect> {
        match self.active_turn {
            Some(turn) => {
                vec![Effect::Interrupt(turn), self.live()]
            }
            None if self.shell_running() => self.stop_shell(),
            None => vec![self.live()],
        }
    }

    /// Edit the draft in the user's external editor. Only the composer
    /// owns a draft, so modal pickers ignore the request.
    pub fn open_external_editor(&mut self) -> Vec<Effect> {
        if self.provider_modal_active() {
            return Vec::new();
        }
        self.completion = None;
        self.pending_completion = None;
        vec![Effect::OpenExternalEditor]
    }

    /// Switch the whole transcript between collapsed and expanded. The
    /// redraw is a replay; the draft, cursor, queue and turn are untouched.
    pub fn toggle_expanded(&mut self) -> Vec<Effect> {
        if self.provider_modal_active() {
            return Vec::new();
        }
        self.replay_view.expanded = !self.replay_view.expanded;
        vec![Effect::ReplayView, self.live()]
    }

    /// Whether the transcript is currently expanded (Ctrl+O).
    pub fn expanded(&self) -> bool {
        self.replay_view.expanded
    }

    pub fn toggle_thinking(&mut self) -> Vec<Effect> {
        if self.provider_modal_active() {
            return Vec::new();
        }
        self.replay_view.thinking_visible = !self.thinking_visible();
        self.thinking_live.take();
        vec![Effect::ReplayView, self.live()]
    }

    pub fn thinking_visible(&self) -> bool {
        self.replay_view.thinking_visible
    }

    pub(super) fn set_thinking_prefix(&mut self, prefix: Vec<StyledLine>) {
        self.thinking_prefix = prefix;
        self.thinking_live.take();
    }

    /// `/history n` shows the newest `n` records; `/history all` shows the
    /// entire session. A bad argument changes nothing.
    fn submit_history(&mut self, args: &[String]) -> Vec<Effect> {
        let depth = match args.first().map(String::as_str) {
            Some("all") if args.len() == 1 => HistoryDepth::All,
            Some(value) => match value.parse::<usize>() {
                Ok(0) | Err(_) => {
                    return self.notify_text(
                        NoticeLevel::Warning,
                        "usage: /history <n|all> with a positive number of records".to_string(),
                    );
                }
                Ok(n) => HistoryDepth::Records(n),
            },
            None => {
                return self
                    .notify_text(NoticeLevel::Warning, "usage: /history <n|all>".to_string());
            }
        };
        self.set_history_depth(depth)
    }

    /// The view the next replay renders with.
    pub fn replay_view(&self) -> ReplayView {
        self.replay_view
    }

    /// Set how much history the next redraws show (`/history`). The mode
    /// is kept, and the choice lasts until the session changes.
    pub fn set_history_depth(&mut self, depth: HistoryDepth) -> Vec<Effect> {
        self.replay_view.history = depth;
        vec![Effect::ReplayView, self.live()]
    }

    /// The external editor returned. An error keeps the draft as it was.
    pub fn on_external_editor(&mut self, result: anyhow::Result<String>) -> Vec<Effect> {
        match result {
            Ok(text) => {
                self.composer.replace_edited(&text);
            }
            Err(error) => {
                self.post_notice(format!("editor: {error:#}; draft kept"), NoticeLevel::Error)
            }
        }
        vec![self.live()]
    }

    /// Submit the draft as it is. The UI bridge uses this once an editor,
    /// menu or default key has already decided to submit.
    pub fn submit_composer(&mut self, followup: bool) -> Vec<Effect> {
        self.completion = None;
        self.pending_completion = None;
        self.submit_draft(followup)
    }

    /// A fresh UI host was installed (or removed): retire
    /// host-scoped composer state (open menu) but preserve the
    /// draft exactly (decision 0026).
    pub fn on_ui_host_changed(&mut self) {
        self.composer.menu_mut().close();
        self.composer.take_warnings();
        self.above_composer.clear();
        self.above_composer_styled.clear();
        self.above_composer_tool_rows = 0;
        self.external_views = false;
        self.external_tools = false;
        self.tracker_active = false;
        self.last_above_start.set(None);
    }

    /// Supply the bridge's above-composer rows (tool-group live
    /// rows and view rows) for the next live frame.
    pub fn set_above_composer_rows(&mut self, rows: Vec<String>) {
        self.above_composer_styled = styled::from_plain_lines(&rows);
        self.above_composer = rows;
    }

    /// Supply structured above-composer rows from the extension bridge.
    pub fn set_above_composer_styled_rows(&mut self, rows: Vec<StyledLine>) {
        self.above_composer = to_plain_lines(&rows);
        self.above_composer_styled = rows;
    }

    /// The native row that names the session shown in place of the open one.
    pub(super) fn shown_row(&self) -> Option<StyledLine> {
        Some(self.shown.as_ref()?.bar(self.width()))
    }

    /// Say how many of the above-composer rows belong to open tool groups.
    pub fn set_above_composer_tool_rows(&mut self, rows: usize) {
        self.above_composer_tool_rows = rows;
    }

    /// The rows of [`NATIVE_VIEWS`] now.
    pub fn native_views(&self) -> Vec<(&'static str, Vec<StyledLine>)> {
        let width = self.width();
        let queue = native::queue_lines(&self.pending_input, width, self.transcript_style.gutter);
        NATIVE_VIEWS
            .into_iter()
            .zip([self.countdown_rows(width), queue])
            .collect()
    }

    /// Whether the bridge draws the native views, among those of plugins.
    /// Without a plugin host the core draws them itself.
    pub fn set_external_views(&mut self, external: bool) {
        self.external_views = external;
    }

    /// Reserve rows below the live input for the UI bridge's styled footer.
    pub fn set_footer_height(&mut self, rows: usize) {
        self.footer_height = rows;
    }

    /// Toggle tool-group row ownership: with the bridge tracker
    /// live, the core stops drawing its own per-call lines.
    pub fn set_external_tools(&mut self, external: bool) {
        self.external_tools = external;
    }

    /// Per-live-event ownership flag from the loop: true only
    /// while the bridge tracker mirrors live events (host
    /// present and catch-up paging complete). Records buffered
    /// while this is false keep their call lines when printed.
    pub fn set_tracker_active(&mut self, active: bool) {
        self.tracker_active = active;
    }

    /// Say whether the bridge holds a group of calls that is not printed yet.
    /// A notice posted now prints above it, and a redraw puts it there too.
    pub fn set_group_open(&mut self, open: bool) {
        self.group_open = open;
    }

    /// Start index of the above-composer rows in the last live
    /// frame this core produced.
    pub fn above_composer_start(&self) -> Option<usize> {
        self.last_above_start.get()
    }

    /// The attached session identity, for tests and callers that need to
    /// verify presentation changes do not switch or clear the session.
    pub fn session_id(&self) -> Option<SessionId> {
        self.session.clone()
    }

    fn session_key(&self) -> Option<SessionId> {
        self.session.clone()
    }

    fn printed_here(&self) -> Pos {
        self.printed_through(&self.session_key())
    }

    fn mark_printed(&mut self, pos: Pos) {
        let key = self.session_key();
        let entry = self.printed.entry(key).or_insert(0);
        *entry = (*entry).max(pos);
    }

    fn live(&self) -> Effect {
        let styled = self.styled_live_frame();
        let plain = to_plain_lines(&styled);
        *self.styled_live.borrow_mut() = Some(styled);
        Effect::Live(plain)
    }

    fn emit_commit(&self, styled: Vec<StyledLine>) -> Effect {
        let plain = to_plain_lines(&styled);
        self.styled_commits.borrow_mut().push(styled);
        self.bump_transcript_revision();
        Effect::Commit(plain)
    }

    /// Drain the structured commit lines emitted by the next commit effect.
    pub fn take_styled_commit(&self) -> Option<Vec<StyledLine>> {
        let mut queue = self.styled_commits.borrow_mut();
        (!queue.is_empty()).then(|| queue.remove(0))
    }

    /// Wrap and commit generated `/help` report lines as typed spans.
    /// The report is one notice, so it is kept for redraws like any other.
    pub fn commit_help_report(&mut self, lines: &[String]) -> Vec<Effect> {
        self.notice(Notice::mote(lines.join("\n"), NoticeLevel::Info))
    }

    /// Take the structured live frame computed for the most recent live effect.
    pub fn take_styled_live(&self) -> Option<Vec<StyledLine>> {
        self.styled_live.borrow_mut().take()
    }

    // -- attach / snapshot -------------------------------------------------

    /// The next attach shows another session, or the open one again.
    pub fn show(&mut self, shown: Option<ShownAs>) {
        self.shown = shown;
        self.turning = true;
    }

    /// What the session shown in place of the open one is called.
    pub fn shown(&self) -> Option<&ShownAs> {
        self.shown.as_ref()
    }

    /// Draw these rows in place of the composer, or the composer again. What is
    /// typed meanwhile is for the view, so the draft is set aside and comes
    /// back after it.
    pub fn replace_composer(&mut self, view: Option<(Vec<StyledLine>, Option<ViewInput>)>) {
        if view.is_some() && self.set_aside.is_none() {
            let (draft, cursor) = (self.composer.draft().to_string(), self.composer.cursor());
            self.set_aside = Some((self.session.clone(), draft, cursor));
            self.composer.load_draft("", 0);
        } else if view.is_none()
            && let Some((session, draft, cursor)) = self.set_aside.take()
        {
            if session == self.session {
                self.composer.load_draft(&draft, cursor);
            } else {
                self.drafts.insert(session, (draft, cursor));
            }
        }
        self.replacement = view;
    }

    /// Whether a view is drawn in place of the composer.
    pub fn is_replaced(&self) -> bool {
        self.replacement.is_some()
    }

    /// Rows of the composer in the last frame, or of what replaces it.
    pub fn composer_rows(&self) -> usize {
        self.last_composer_rows.get()
    }

    /// Text that was not sent stays with the session it was written in.
    fn swap_draft(&mut self, next: &Option<SessionId>) {
        self.collecting = None;
        self.completion = None;
        self.pending_completion = None;
        let cursor = self.composer.cursor();
        let draft = self.composer.draft().to_string();
        self.drafts.insert(self.session.clone(), (draft, cursor));
        let (draft, cursor) = self.drafts.remove(next).unwrap_or_default();
        self.composer.load_draft(&draft, cursor);
    }

    pub fn on_attached(&mut self, snapshot: Snapshot) -> Vec<Effect> {
        self.attach_with(snapshot, true)
    }

    /// Initial resume attach for a long session whose history replay is
    /// scheduled before committing anything. Unlike [`Self::on_attached`],
    /// this emits no catch-up page request: live records stay buffered until
    /// [`Self::adopt_replayed_transcript`] finishes the source-backed replay.
    pub fn on_attached_replaying(&mut self, snapshot: Snapshot) -> Vec<Effect> {
        self.attach_with(snapshot, false)
    }

    fn attach_with(&mut self, snapshot: Snapshot, request_catchup: bool) -> Vec<Effect> {
        self.bump_transcript_revision();
        self.countdown = None;
        let mut effects = Vec::new();
        let switched = self.started && snapshot.session != self.session;
        let turning = std::mem::take(&mut self.turning);
        if !self.started || switched {
            self.startup.switch_session();
        }
        self.startup_empty =
            snapshot.through == 0 && snapshot.turn.is_none() && snapshot.partial_reply.is_empty();
        if switched {
            self.group_open = false;
            self.composer.prompts_mut().forget_saved();
            self.partial.clear();
            self.partial_thinking.clear();
            self.thinking_live.take();
            self.provisional_tool = None;
            self.calls.clear();
            self.preview_key = None;
            self.printed_source = 0;
            self.reset_markdown_attempt();
            self.retained_printed = None;
            self.active_turn = None;
        }
        self.started = true;
        if switched && turning {
            self.swap_draft(&snapshot.session);
        }
        self.session = snapshot.session;
        self.restore_batch(&snapshot.ended_undelivered);
        self.effort = snapshot.effort;
        if switched {
            // `/history` depth lasts until the session changes. Display
            // modes belong to the terminal and stay.
            self.replay_view.history = HistoryDepth::Newest;
        }
        if switched && !turning {
            self.replay_notices
                .retain(|notice| notice.session == self.session);
            self.replay_notice_bytes = self
                .replay_notices
                .iter()
                .map(|notice| notice.text.len())
                .sum();
            self.replay_streams
                .retain(|stream| stream.session == self.session);
            self.replay_truncated = false;
            // The banner is posted once the new session is current, so its
            // replay record belongs to that session and sits at its start.
            let id = self
                .session
                .clone()
                .unwrap_or_else(|| "(in-memory)".to_string());
            effects.extend(self.notice(Notice::mote(
                format!("── session {id} ──"),
                NoticeLevel::Info,
            )));
            effects.extend(self.rewind_notice(snapshot.through));
        }
        self.bound = snapshot.through;
        self.paging_done = false;
        self.buffered.clear();
        self.buffered_rendered.clear();
        self.buffered_tail_rendered.clear();
        self.pending_input = snapshot.pending_input;
        self.phase = snapshot.phase;
        self.step = snapshot.step;
        self.attempt = snapshot.attempt;
        // Preview identity is the (turn, step, attempt) key, never
        // text-prefix compatibility: an empty snapshot partial is
        // a prefix of everything, and a retry can repeat the exact
        // text of a failed attempt. Real snapshots report 1-based
        // step/attempt while a turn is active, so key equality is
        // the identity check. On a key match the printed-source
        // offset (clamped to the stable prefix) survives the
        // reattach and stable blocks are never committed again.
        let snapshot_key = snapshot
            .turn
            .map(|turn| (turn, snapshot.step, snapshot.attempt));
        let same_attempt = snapshot_key.is_some() && self.preview_key == snapshot_key;
        if !same_attempt
            && self.retained_printed.is_none()
            && self.printed_source > 0
            && !self.partial.is_empty()
        {
            // The snapshot no longer reports the preview whose
            // stable blocks are already in scrollback — e.g. an
            // idle snapshot after the final Accepted, read before
            // the consumer saw it. Retain the printed prefix so
            // catch-up history prints only its unprinted suffix;
            // the snapshot preview (if any) is adopted below as the
            // live preview and is not discarded by the match.
            let stream = std::mem::replace(
                &mut self.markdown,
                MarkdownStream::new(self.markdown_style.clone()),
            );
            self.retained_printed = Some(RetainedPrinted {
                text: self.partial.clone(),
                stream,
            });
            self.markdown_live.clear();
        }
        if same_attempt {
            if snapshot.partial_reply.len() >= self.partial.len() {
                self.partial = snapshot.partial_reply;
            }
            self.printed_source = self.markdown.committed_offset();
        } else {
            self.partial = snapshot.partial_reply;
            self.printed_source = 0;
            self.preview_key = snapshot
                .turn
                .map(|turn| (turn, snapshot.step, snapshot.attempt));
            self.reset_markdown_attempt();
            // Blocks already stable in the snapshot preview commit on
            // the next preview/accepted event via the same machinery;
            // (Accepted history, not completion, prints the rest.)
        }
        self.preview_after = snapshot.through;
        self.partial_thinking = snapshot.partial_thinking;
        self.thinking_live.take();
        self.provisional_tool = snapshot.provisional_tool.map(|tool| {
            let presentation = ToolPresentation::from_preview(&tool);
            (tool, presentation)
        });
        self.calls = snapshot.calls;
        self.active_turn = snapshot.turn;
        let cursor = self.printed_here().saturating_add(1);
        if cursor <= self.bound {
            self.catchup_through = Some(self.bound);
            if request_catchup {
                effects.push(Effect::Page(PageToken {
                    purpose: PagePurpose::CatchUp,
                    session: self.session_key(),
                    through: self.bound,
                    cursor,
                }));
            }
        } else {
            self.paging_done = true;
            self.catchup_through = None;
            // No catch-up will run, so no accepted record can
            // consume a retained prefix; drop it rather than let
            // it truncate a later unrelated reply.
            self.retained_printed = None;
        }
        // Stable blocks of an adopted snapshot preview print once,
        // but only once catch-up history is in place: preview
        // output must never precede earlier records.
        if self.paging_done {
            effects.extend(self.commit_stable_blocks());
        } else {
            self.refresh_markdown_live();
        }
        effects.push(Effect::FetchDefinitions);
        effects.push(Effect::EffortRefresh);
        effects.push(self.live());
        effects
    }

    /// Continue the gap rule from the last block a replay printed.
    pub fn set_last_block(&mut self, kind: Option<BlockKind>) {
        self.last_block = kind;
    }

    /// After replacing scrollback, move any previously committed answer
    /// prefix back to the live area when thinking is shown. A summary can
    /// arrive as late as acceptance and has to precede that answer.
    pub(super) fn on_transcript_replaced(&mut self, last_block: Option<BlockKind>) -> Vec<Effect> {
        self.set_last_block(last_block);
        if self.thinking_visible() && self.printed_source > 0 {
            self.printed_source = 0;
            self.reset_markdown_attempt();
        }
        let mut effects = self.commit_stable_blocks();
        effects.push(self.live());
        effects
    }

    /// Records accepted while the first history page was read, beyond what it
    /// covers. The caller shows each to the tool tracker and then accepts it,
    /// as it does with a live one. Take them before
    /// [`TerminalCore::adopt_replayed_transcript`], which prints what is left.
    pub fn take_held_records(&mut self, boundary: &TranscriptBoundary) -> Vec<Record> {
        if boundary.session != self.session {
            return Vec::new();
        }
        let held = self.buffered.split_off(&(boundary.through + 1));
        held.into_values().map(|(record, _)| record).collect()
    }

    /// Finish an initial long-session replay. Commits any buffered stable
    /// preview blocks and preserves live accepted records newer than the
    /// replayed boundary exactly once.
    pub fn adopt_replayed_transcript(&mut self, boundary: &TranscriptBoundary) -> Vec<Effect> {
        if boundary.session != self.session {
            return vec![self.live()];
        }
        let through = boundary.through;
        self.mark_printed(through);
        // Replay already rendered the committed preview prefix. Advance the
        // fresh stream through that exact source so it is never committed a
        // second time; only blocks stable after the replay boundary follow.
        let offset = boundary.committed_source_offset;
        if !self.thinking_visible()
            && offset > 0
            && self.preview_key == boundary.preview
            && offset <= self.partial.len()
            && self.partial.is_char_boundary(offset)
        {
            let prefix = self.partial[..offset].to_string();
            let _ = self.markdown.update(&prefix, self.width());
            if self.markdown.committed_offset() == offset {
                self.printed_source = offset;
            }
        }
        self.paging_done = true;
        self.catchup_through = None;
        self.buffered.retain(|pos, _| *pos > through);
        self.buffered_rendered.retain(|pos, _| *pos > through);
        self.retained_printed = None;
        // Stable blocks that had not yet committed belong after the replay
        // boundary and before any live records accepted beyond it.
        let mut effects = self.commit_stable_blocks();
        effects.extend(self.flush_buffered());
        effects.push(self.live());
        effects
    }

    /// Prepare source-backed rows for D's replay schedule. The future owns
    /// every snapshot it needs and never borrows the core across an await.
    pub fn prepare_replay<P: SessionPort + 'static>(
        &self,
        port: Arc<P>,
        host: Option<Arc<crate::extensions::host::Loaded>>,
    ) -> impl std::future::Future<Output = ResultOf<TranscriptReplay>> + Send + 'static {
        self.prepare_replay_with_theme(port, host, String::new(), true, 0)
    }

    /// [`TerminalCore::prepare_replay`] for a loop that knows the active
    /// theme, which a notifier receives in its context on replay.
    ///
    /// `replaces` is false when the rows are appended after the notices
    /// already committed; those notices are then left out of the replay.
    pub fn prepare_replay_with_theme<P: SessionPort + 'static>(
        &self,
        port: Arc<P>,
        host: Option<Arc<crate::extensions::host::Loaded>>,
        theme: String,
        replaces: bool,
        now_ms: u64,
    ) -> impl std::future::Future<Output = ResultOf<TranscriptReplay>> + Send + 'static {
        let snapshot = reflow::ReplaySnapshot {
            theme,
            now_ms,
            previous: if replaces { None } else { self.last_block },
            boundary: self.transcript_boundary(),
            width: self.width(),
            active_turn: self.active_turn.is_some(),
            open_call_ids: self.open_calls().into_iter().map(|call| call.id).collect(),
            source_truncated: self.replay_truncated,
            markdown_style: self.markdown_style.clone(),
            prefixes: self.message_prefixes.clone(),
            transcript: self.transcript_style,
            thinking_prefix: if self.thinking_visible() {
                self.thinking_prefix.clone()
            } else {
                Vec::new()
            },
            committed_preview_source: if self.thinking_visible() {
                String::new()
            } else {
                self.committed_preview_source()
            },
            notices: if replaces {
                // Saved notices come back from the session, not from here.
                self.replay_notices
                    .iter()
                    .filter(|record| !record.saved)
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            },
            streams: self.replay_streams.clone(),
            runs: self.shell.local.clone(),
            view: self.replay_view,
            heading: match self.shown.as_ref() {
                _ if !replaces => Vec::new(),
                Some(shown) => shown.heading(self.width()),
                None => self.startup_heading(),
            },
        };
        reflow::prepare_replay(port, host, snapshot)
    }

    // -- pages --------------------------------------------------------------

    pub fn accepts_catchup_token(&self, token: &PageToken) -> bool {
        self.catchup_through == Some(token.through) && token.session == self.session
    }

    /// Buffered live records in recorded position order. The loop can
    /// render these as a continuation of a catch-up page before the
    /// core flushes them.
    pub fn buffered_records(&self) -> Vec<Record> {
        self.buffered
            .values()
            .map(|(record, _)| record.clone())
            .collect()
    }

    /// Pre-rendered rows keyed by the position of a record that is buffered or
    /// about to be accepted. Printing the record uses and removes its rows, so
    /// ordering and deduplication stay with the core's buffer.
    pub fn set_buffered_rendered(&mut self, rows: Vec<(Pos, Vec<StyledLine>)>) {
        for (pos, lines) in rows {
            self.buffered_rendered.insert(pos, lines);
        }
    }

    /// Rows to commit once after every buffered live record has flushed.
    pub fn set_buffered_tail_rendered(&mut self, rows: Vec<StyledLine>) {
        self.buffered_tail_rendered = rows;
    }

    /// Apply a catch-up page with optional pre-rendered rows per record
    /// position and trailing summary rows from the loaded presentation.
    pub fn on_page_styled(
        &mut self,
        token: PageToken,
        result: ResultOf<Page>,
        rows: Option<Vec<(Pos, Vec<StyledLine>)>>,
        tail: Option<Vec<StyledLine>>,
    ) -> Vec<Effect> {
        match &token.purpose {
            PagePurpose::CatchUp => self.on_catchup_page(&token, result, rows, tail),
        }
    }

    pub fn on_page(&mut self, token: PageToken, result: ResultOf<Page>) -> Vec<Effect> {
        self.on_page_styled(token, result, None, None)
    }

    fn on_catchup_page(
        &mut self,
        token: &PageToken,
        result: ResultOf<Page>,
        rows: Option<Vec<(Pos, Vec<StyledLine>)>>,
        tail: Option<Vec<StyledLine>>,
    ) -> Vec<Effect> {
        let Some(through) = self.catchup_through else {
            return Vec::new();
        };
        if token.session != self.session || token.through != through {
            return Vec::new();
        }
        let page = match result {
            Ok(page) => page,
            Err(fault) => {
                self.post_notice(
                    format!("history read failed: {}", fault_label(&fault)),
                    NoticeLevel::Error,
                );
                self.paging_done = true;
                self.catchup_through = None;
                // Catch-up is abandoned; a retained printed prefix
                // must not slice a later unrelated reply.
                self.retained_printed = None;
                self.refresh_markdown_live();
                return vec![self.live()];
            }
        };
        let mut pre_rendered: HashMap<Pos, Vec<StyledLine>> =
            rows.unwrap_or_default().into_iter().collect();
        let mut effects = Vec::new();
        let has_records = !page.records.is_empty();
        for record in page.records {
            if record.pos > self.printed_here() {
                let rendered = pre_rendered.remove(&record.pos);
                effects.extend(self.print_record_styled(record, RecordOrigin::History, rendered));
            }
        }
        let cursor = match page.next {
            Some(next) => next,
            None => through.saturating_add(1),
        };
        if cursor <= through && has_records {
            effects.push(Effect::Page(PageToken {
                purpose: PagePurpose::CatchUp,
                session: self.session_key(),
                through,
                cursor,
            }));
        } else {
            if let Some(tail) = tail.filter(|rows| !rows.is_empty()) {
                effects.push(self.emit_block(BlockKind::ToolGroup, tail));
            }
            self.paging_done = true;
            self.catchup_through = None;
            effects.extend(self.flush_buffered());
            let trailing = std::mem::take(&mut self.buffered_tail_rendered);
            if !trailing.is_empty() {
                effects.push(self.emit_block(BlockKind::Prose, trailing));
            }
            // Catch-up is over: a retained printed prefix that no
            // accepted record matched belongs to an attempt that
            // will never be accepted here. Drop it.
            self.retained_printed = None;
            effects.extend(self.commit_stable_blocks());
        }
        effects.push(self.live());
        effects
    }

    // -- live events ----------------------------------------------------------

    pub fn on_live(&mut self, event: LiveEvent) -> Vec<Effect> {
        if !matches!(
            event,
            LiveEvent::PendingInput { .. }
                | LiveEvent::Effort(_)
                | LiveEvent::Confirmed { .. }
                // The prompt is not printed yet.
                | LiveEvent::Started { .. }
        ) {
            self.prompt_sent = None;
        }
        match event {
            LiveEvent::Effort(state) => {
                self.effort = state;
                vec![Effect::EffortRefresh, self.live()]
            }
            LiveEvent::Started { turn, .. } => {
                self.active_turn = Some(turn);
                Vec::new()
            }
            LiveEvent::Accepted { turn: _, record } => self.on_accepted(record),
            LiveEvent::Confirmed { turn: _, through } => {
                let _ = through;
                Vec::new()
            }
            LiveEvent::Preview {
                turn,
                step,
                attempt,
                preview,
            } => self.on_preview(turn, step, attempt, preview),
            LiveEvent::Retrying {
                turn,
                step,
                attempt,
                wait,
            } => {
                self.start_countdown(turn, wait);
                self.on_retrying(turn, step, attempt)
            }
            LiveEvent::Call {
                turn: _,
                step: _,
                attempt: _,
                call,
            } => {
                let activity = !call.id.trim().is_empty()
                    || !call.name.trim().is_empty()
                    || call.parent.is_some()
                    || call
                        .preview
                        .as_deref()
                        .is_some_and(|preview| !preview.trim().is_empty())
                    || call.outcome().is_some();
                if activity {
                    self.dismiss_startup();
                }
                match self
                    .calls
                    .iter_mut()
                    .find(|existing| existing.id == call.id)
                {
                    Some(existing) => *existing = call,
                    None => self.calls.push(call),
                }
                vec![self.live()]
            }
            LiveEvent::Completed { turn, through } => self.on_completed(turn, through),
            LiveEvent::Failed {
                turn: _,
                fault,
                undelivered,
            } => {
                if matches!(fault, Fault::Save(_)) {
                    // A persistence failure ends the session: mark
                    // the turn ended, keep the unsent steering in the
                    // transcript (the composer is about to go away),
                    // then exit with the error.
                    let label = fault_label(&fault);
                    let mut effects =
                        self.on_turn_ended(&label, Notice::mote(&label, NoticeLevel::Error));
                    if let Some(batch) = &undelivered {
                        effects.push(self.unsent_block(&batch.texts));
                    }
                    effects.push(Effect::Fatal(fault));
                    effects
                } else {
                    self.restore_batch(&undelivered);
                    match fault_report(&fault) {
                        Some(report) => self.on_turn_ended(
                            "incomplete reply",
                            Notice::mote(report.block(), NoticeLevel::Error),
                        ),
                        None => {
                            let label = fault_label(&fault);
                            self.on_turn_ended(&label, Notice::mote(&label, NoticeLevel::Error))
                        }
                    }
                }
            }
            LiveEvent::Overflow => {
                self.bump_transcript_revision();
                vec![Effect::Attach]
            }
            LiveEvent::PendingInput { pending_input } => self.on_pending_input(pending_input),
            LiveEvent::Interrupted {
                turn,
                through,
                undelivered,
            } => self.on_interrupted(turn, through, undelivered),
        }
    }

    /// The session's queued steer/follow-up input changed: adopt
    /// the full queue as the pending-input display.
    pub fn on_pending_input(&mut self, pending_input: Vec<PendingInput>) -> Vec<Effect> {
        if pending_input
            .iter()
            .any(|input| !input.text.trim().is_empty())
        {
            self.dismiss_startup();
        }
        self.pending_input = pending_input;
        vec![self.live()]
    }

    /// The turn was interrupted: history through `through` is
    /// confirmed and work has stopped. Unprinted preview is
    /// discarded; printed blocks are marked. Steering it never
    /// delivered goes back into the composer.
    pub fn on_interrupted(
        &mut self,
        _turn: TurnId,
        through: Pos,
        undelivered: Option<Undelivered>,
    ) -> Vec<Effect> {
        self.bound = self.bound.max(through);
        self.restore_batch(&undelivered);
        self.on_turn_ended(
            "interrupted",
            Notice::mote("interrupted", NoticeLevel::Info),
        )
    }

    /// Put steering the turn never delivered back in front of the
    /// composer: one message per line group, in send order, joined by
    /// a newline. Text typed since stays after it, and its cursor keeps
    /// the same place in that text.
    /// Put `restored` in front of whatever is in the composer now, with the
    /// cursor kept in the text the user typed. Used for every text that
    /// Mote hands back (undelivered steering, a refused submission).
    fn restore_before_draft(&mut self, restored: &str) {
        let restored = &self.composer.collapse(restored);
        if self.composer.draft().is_empty() {
            self.set_draft(restored);
            return;
        }
        let cursor = self.composer.cursor() + restored.chars().count() + 1;
        let text = format!("{restored}\n{}", self.composer.draft());
        self.composer.load_draft(&text, cursor);
    }

    /// Restore one undelivered batch, at most once: the live event and a later
    /// snapshot both carry it, and a batch from a reopened session with the same
    /// turn number is a different batch.
    fn restore_batch(&mut self, batch: &Option<Undelivered>) {
        let Some(batch) = batch else { return };
        // Sessions of other processes count their batches themselves.
        let id = (self.session.clone(), batch.id);
        if !self.restored_undelivered.insert(id) {
            return;
        }
        self.restore_before_draft(&batch.texts.join("\n"));
    }

    /// The transcript block for text that was never sent (a save fault ends
    /// the session, so it cannot go back into the composer). Line breaks
    /// are kept and the text is not truncated.
    fn unsent_block(&mut self, undelivered: &[String]) -> Effect {
        let mut rows = vec![StyledLine::plain(
            "Not sent: the session stopped on a save error. Copy this text if you still need it.",
        )];
        for text in undelivered {
            for line in text.split('\n') {
                let clean: String = sanitize_text(line)
                    .chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect();
                rows.push(StyledLine::plain(clean.trim_end()));
            }
        }
        self.emit_block(BlockKind::Notice, rows)
    }

    fn on_accepted(&mut self, record: Record) -> Vec<Effect> {
        self.dismiss_startup();
        if !self.paging_done {
            let owned = self.tracker_active;
            self.buffered.insert(record.pos, (record, owned));
            return Vec::new();
        }
        if record.pos <= self.printed_here() {
            return Vec::new();
        }
        // The record is the queued message, delivered. Drop its queue row in
        // the frame that prints it; the session reports the new queue next.
        if let Entry::User(text) = &record.entry
            && let Some(index) = self
                .pending_input
                .iter()
                .position(|item| item.text == text.text)
        {
            self.pending_input.remove(index);
        }
        if record.pos == self.printed_here() + 1 {
            let rendered = self.buffered_rendered.remove(&record.pos);
            let mut effects = self.print_record_styled(
                record,
                RecordOrigin::Live {
                    tracker_owned: self.tracker_active,
                },
                rendered,
            );
            effects.extend(self.flush_buffered());
            if !effects.is_empty() {
                effects.push(self.live());
            }
            return effects;
        }
        // Gap: buffer and fetch the missing range through the bound.
        let pos = record.pos;
        self.bound = self.bound.max(pos);
        self.buffered.insert(pos, (record, self.tracker_active));
        self.catchup_through = Some(self.bound);
        self.paging_done = false;
        vec![
            Effect::Page(PageToken {
                purpose: PagePurpose::CatchUp,
                session: self.session_key(),
                through: self.bound,
                cursor: self.printed_here() + 1,
            }),
            self.live(),
        ]
    }

    fn flush_buffered(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        loop {
            let next_pos = self.printed_here() + 1;
            match self.buffered.remove(&next_pos) {
                Some((record, tracker_owned)) => {
                    let rendered = self.buffered_rendered.remove(&next_pos);
                    effects.extend(self.print_record_styled(
                        record,
                        RecordOrigin::Live { tracker_owned },
                        rendered,
                    ));
                }
                None => break,
            }
        }
        effects
    }

    fn call_lines(&self, calls: &[crate::contracts::Call], width: usize) -> Vec<StyledLine> {
        calls
            .iter()
            .flat_map(|call| native::call_rows(call, width))
            .collect()
    }

    /// Commit one accepted record exactly once. Returns the commit
    /// effect, if the record produces lines not already printed.
    fn print_record_styled(
        &mut self,
        record: Record,
        origin: RecordOrigin,
        pre_rendered: Option<Vec<StyledLine>>,
    ) -> Vec<Effect> {
        let (tracker_owned, live_accepted) = match origin {
            RecordOrigin::History => (false, false),
            RecordOrigin::Live { tracker_owned } => (tracker_owned, true),
        };
        self.mark_printed(record.pos);
        // An assistant record for the turn whose preview is being
        // tracked consumes that preview: stable blocks may already
        // be printed, so only the unprinted suffix is committed.
        // Either way the preview state is cleared below, so a later
        // accepted reply in the same turn is never sliced by a stale
        // offset and completion never reprints the tail.
        let consumed_preview = matches!(record.entry, Entry::Assistant(_))
            && self
                .preview_key
                .is_some_and(|(turn, _, _)| self.active_turn == Some(turn));
        // A retained printed prefix (see `RetainedPrinted`) matches
        // only an accepted Assistant whose text extends the whole
        // retained cumulative preview. That record is the accepted
        // form of an attempt whose stable blocks are already in
        // scrollback; unrelated history never matches it and prints
        // in full. A retained match consumes the retained prefix,
        // not the tracked live preview (which may belong to a newer
        // turn adopted from the snapshot).
        let retained_match = matches!(
            (&record.entry, &self.retained_printed),
            (Entry::Assistant(reply), Some(retained)) if reply.text.starts_with(&retained.text)
        );
        let started_before = self.assistant_prefix_started();
        let retained_printed = if retained_match {
            self.retained_printed.take()
        } else {
            None
        };
        // The tracked preview is consumed only by its own accepted
        // form. A normal live acceptance owns the preview by
        // identity even when its text changed after stable blocks
        // were printed. Older history read during catch-up still has
        // to be text-compatible so it cannot discard a newer live
        // preview that happens to share the active turn display.
        let tracked_consumed = consumed_preview
            && !retained_match
            && record.pos > self.preview_after
            && match &record.entry {
                Entry::Assistant(reply) => {
                    live_accepted
                        || self.partial.is_empty()
                        || reply.text.starts_with(&self.partial)
                        || self.partial.starts_with(&reply.text)
                }
                _ => false,
            };
        if let Some(rows) = self.print_shell_record(&record, live_accepted) {
            return vec![self.emit_block(BlockKind::Shell, rows)];
        }
        let width = self.width();
        let style = self.markdown_style.clone();
        let prefixes = self.message_prefixes.clone();
        let assistant_prefix = &prefixes.assistant;
        let body_width = message_body_width(width, assistant_prefix);
        let mut effects = Vec::new();
        let summary_owns_calls = pre_rendered.is_some();
        let streamed_suffix = matches!(
            &record.entry,
            Entry::Assistant(_) if retained_printed.is_some() || tracked_consumed
        );
        if self.thinking_visible()
            && let Entry::Assistant(reply) = &record.entry
            && !reply.thinking.trim().is_empty()
            // A replacement still pending will insert thinking before any
            // answer prefix already printed under the previous view.
            && retained_printed.is_none()
            && (!tracked_consumed || self.printed_source == 0)
        {
            let rows = render_thinking(
                &reply.thinking,
                width,
                &self.markdown_style,
                &self.thinking_prefix,
            );
            effects.push(self.emit_block(BlockKind::Thinking, rows));
        }
        if let Some(lines) = pre_rendered.filter(|_| !streamed_suffix) {
            if !lines.is_empty() {
                effects.push(self.emit_block(record_block_kind(&record), lines));
            }
        } else {
            match &record.entry {
                Entry::Assistant(reply) if retained_printed.is_some() || tracked_consumed => {
                    // Finish the streamed attempt once: commit only the
                    // accepted suffix beyond the printed source offset.
                    let (finished, diverged) = if let Some(mut retained) = retained_printed {
                        retained.stream.set_style(style.clone());
                        let finished = retained.stream.finish(&reply.text, width);
                        (finished, retained.stream.diverged())
                    } else {
                        let finish_width = if self.thinking_visible() && self.printed_source == 0 {
                            body_width
                        } else {
                            width
                        };
                        let finished = self.markdown.finish(&reply.text, finish_width);
                        (finished, self.markdown.diverged())
                    };
                    let mut lines = Vec::new();
                    if diverged {
                        let warning = "⟳ accepted reply differs from printed preview; rendering final reply in full";
                        lines.extend(self.wrap_role(warning, tokens::WARNING, width));
                        let source = reply.text.trim_matches('\n');
                        if !source.trim().is_empty() {
                            let body = markdown::render(source, body_width, &style);
                            lines.extend(apply_message_prefix(
                                assistant_prefix,
                                body,
                                !started_before,
                            ));
                        }
                    } else {
                        lines.extend(apply_message_prefix(
                            assistant_prefix,
                            finished,
                            !started_before,
                        ));
                    }
                    // When the tracker owns this record it already
                    // committed the group rows before this text; the
                    // per-call lines are the no-host fallback. Catch-up
                    // summaries also own calls at their paired outcome
                    // positions, so the streaming suffix only renders text.
                    // The fallback calls are their own tool block: they take the
                    // tool gutter and the gap after prose, not the prose gutter.
                    let mut fallback_calls = Vec::new();
                    if !tracker_owned && !summary_owns_calls {
                        let calls = self.call_lines(&reply.calls, body_width);
                        fallback_calls = apply_message_prefix(assistant_prefix, calls, false);
                    }
                    if !lines.is_empty() {
                        effects.push(self.emit_block(BlockKind::Prose, lines));
                    }
                    if !fallback_calls.is_empty() {
                        effects.push(self.emit_block(BlockKind::ToolGroup, fallback_calls));
                    }
                }
                _ => {
                    let lines = match &record.entry {
                        // Same ownership rule as the suffix branch: no
                        // per-call lines when the tracker owns groups.
                        Entry::Assistant(reply) if tracker_owned => {
                            render_assistant_markdown(&reply.text, width, &style, assistant_prefix)
                        }
                        // The tracker's settled group rows already show
                        // this outcome; printing the record too would
                        // duplicate it.
                        Entry::Tool(_) if tracker_owned => Vec::new(),
                        _ => render_record_styled_with_style(&record, width, &style, &prefixes),
                    };
                    if !lines.is_empty() {
                        effects.push(self.emit_block(record_block_kind(&record), lines));
                    }
                }
            }
        }
        if tracked_consumed {
            self.partial.clear();
            self.partial_thinking.clear();
            self.thinking_live.take();
            self.provisional_tool = None;
            self.printed_source = 0;
            self.reset_markdown_attempt();
            self.preview_key = None;
        }
        effects
    }

    fn on_preview(
        &mut self,
        turn: TurnId,
        step: u64,
        attempt: u64,
        preview: PreviewState,
    ) -> Vec<Effect> {
        self.active_turn = Some(turn);
        self.dismiss_startup();
        self.step = step;
        self.attempt = attempt;
        let key = (turn, step, attempt);
        let key_changed = self.preview_key != Some(key);
        if key_changed {
            // New attempt (or step): its preview starts fresh. Blocks
            // already committed stay in scrollback untouched.
            self.preview_key = Some(key);
            self.preview_after = self.printed_here();
            self.printed_source = 0;
            self.reset_markdown_attempt();
        }
        let text_changed = key_changed || self.partial != preview.text;
        let thinking_changed = self.partial_thinking != preview.thinking;
        let tool_changed =
            self.provisional_tool.as_ref().map(|(tool, _)| tool) != preview.tool.as_ref();
        self.partial_thinking = preview.thinking;
        if thinking_changed {
            self.thinking_live.take();
        }
        if tool_changed {
            self.provisional_tool = preview.tool.map(|tool| {
                let presentation = ToolPresentation::from_preview(&tool);
                (tool, presentation)
            });
        }
        let mut effects = Vec::new();
        if text_changed {
            if self.partial.get(..self.printed_source) != preview.text.get(..self.printed_source) {
                self.bump_transcript_revision();
            }
            self.partial = preview.text;
            if self.paging_done {
                effects.extend(self.commit_stable_blocks());
            } else {
                self.refresh_markdown_live();
            }
        }
        if text_changed || tool_changed || (thinking_changed && self.thinking_visible()) {
            effects.push(self.live());
        }
        effects
    }

    /// Commit every stable block of the current preview not yet
    /// printed. Source offset advances past the separator so the
    /// printed block is never recomputed at a new width.
    fn commit_stable_blocks(&mut self) -> Vec<Effect> {
        if !self.paging_done {
            return Vec::new();
        }
        if self.thinking_visible() {
            self.refresh_markdown_live();
            return Vec::new();
        }
        let started = self.assistant_prefix_started();
        let update = self.markdown.update(&self.partial, self.width());
        let committed =
            apply_message_prefix(&self.message_prefixes.assistant, update.committed, !started);
        self.printed_source = self.markdown.committed_offset();
        self.set_markdown_live(Some(update.live));
        if committed.is_empty() {
            Vec::new()
        } else {
            let placed = self.place_prose_stage(committed);
            vec![self.emit_commit(placed)]
        }
    }

    fn on_retrying(&mut self, turn: TurnId, step: u64, attempt: u64) -> Vec<Effect> {
        self.active_turn = Some(turn);
        self.dismiss_startup();
        self.step = step;
        self.attempt = attempt;
        let printed_any = self.printed_source > 0;
        let failed_attempt = attempt.saturating_sub(1).max(1);
        if printed_any {
            self.store_replay_stream();
        }
        self.partial.clear();
        self.partial_thinking.clear();
        self.thinking_live.take();
        self.provisional_tool = None;
        self.printed_source = 0;
        self.reset_markdown_attempt();
        self.preview_key = Some((turn, step, attempt));
        self.preview_after = self.printed_here();
        let mut effects = Vec::new();
        if printed_any {
            let marker = format!("⟳ attempt {failed_attempt} discarded below this line; retrying");
            effects.extend(self.notice(Notice::mote(marker, NoticeLevel::Warning)));
        }
        self.retained_printed = None;
        effects.push(self.live());
        effects
    }

    fn on_completed(&mut self, _turn: TurnId, through: Pos) -> Vec<Effect> {
        // Advancing the live bound must not disturb an in-flight
        // catch-up (tracked separately in `catchup_through`).
        self.bound = self.bound.max(through);
        // No tail flush here: accepted history already printed the
        // reply text exactly once (`print_record` consumed the
        // preview). Completion only closes the turn.
        let mut effects = Vec::new();
        self.partial.clear();
        self.partial_thinking.clear();
        self.thinking_live.take();
        self.provisional_tool = None;
        self.calls.clear();
        self.printed_source = 0;
        self.reset_markdown_attempt();
        self.preview_key = None;
        self.active_turn = None;
        self.phase = Phase::Idle;
        effects.push(self.live());
        effects
    }

    /// A turn failed or was interrupted: drop the unprinted preview, mark
    /// printed text with `marker` and post `outcome`.
    fn on_turn_ended(&mut self, marker: &str, outcome: Notice) -> Vec<Effect> {
        let mut effects = Vec::new();
        if self.printed_source > 0 {
            self.store_replay_stream();
            effects.extend(self.notice(Notice::mote(format!("[{marker}]"), NoticeLevel::Info)));
        }
        self.partial.clear();
        self.partial_thinking.clear();
        self.thinking_live.take();
        self.provisional_tool = None;
        self.printed_source = 0;
        self.reset_markdown_attempt();
        self.retained_printed = None;
        self.preview_key = None;
        self.countdown = None;
        self.calls.clear();
        self.active_turn = None;
        self.phase = Phase::Idle;
        effects.extend(self.notice(outcome));
        effects.push(self.live());
        effects
    }

    // -- input ---------------------------------------------------------------

    pub fn on_input(&mut self, input: InputEvent) -> Vec<Effect> {
        if matches!(&input, InputEvent::Resize { .. }) {
            self.thinking_live.take();
        }
        if !matches!(&input, InputEvent::Tick | InputEvent::Resize { .. }) {
            self.note_input(&input);
        }
        self.withdraw_quit(&input);
        // Two Escapes only count with no other input between them.
        let escaped = match &input {
            InputEvent::Tick | InputEvent::Resize { .. } | InputEvent::Pointer(_) => None,
            _ => self.rewind.escape.take(),
        };
        if self.masked.is_some() {
            return self.on_masked_input(input);
        }
        if self.theme_picker.is_some() {
            return self.on_theme_picker_input(input);
        }
        if self.picker.is_some() {
            return self.on_picker_input(input);
        }
        if self.session_picker.is_some() {
            return match input {
                InputEvent::Tick | InputEvent::Pointer(_) => Vec::new(),
                input => self.on_session_picker_input(input),
            };
        }
        if self.login_picker.is_some() {
            return match input {
                InputEvent::Tick | InputEvent::Pointer(_) => Vec::new(),
                input => self.on_login_list_input(input),
            };
        }
        if self.mcp_picker.is_some() {
            return self.on_mcp_picker_input(input);
        }
        if self.plugin_picker.is_some() {
            return match input {
                InputEvent::Tick | InputEvent::Pointer(_) => Vec::new(),
                input => self.on_plugin_picker_input(input),
            };
        }
        if self.prompt_search.is_some() {
            return match input {
                InputEvent::Tick | InputEvent::Pointer(_) => Vec::new(),
                input => self.on_prompt_search_input(input),
            };
        }
        // Any edit other than Tab itself abandons the current
        // completion cycle and any in-flight completion request.
        if !matches!(
            &input,
            InputEvent::Tab | InputEvent::Tick | InputEvent::Resize { .. }
        ) {
            self.completion = None;
            self.pending_completion = None;
        }
        match input {
            InputEvent::Char(c) => {
                self.insert_draft(&c.to_string());
                vec![self.live()]
            }
            InputEvent::Paste(text) => {
                self.composer.paste(&text);
                vec![self.live()]
            }
            InputEvent::Backspace => {
                self.composer
                    .apply_default_key(&KeyStroke::named("backspace", None));
                vec![self.live()]
            }
            InputEvent::Delete => {
                self.composer
                    .apply_default_key(&KeyStroke::named("delete", None));
                vec![self.live()]
            }
            InputEvent::Left => {
                self.composer
                    .apply_default_key(&KeyStroke::named("left", None));
                vec![self.live()]
            }
            InputEvent::Right => {
                self.composer
                    .apply_default_key(&KeyStroke::named("right", None));
                vec![self.live()]
            }
            InputEvent::Home => {
                self.composer
                    .apply_default_key(&KeyStroke::named("home", None));
                vec![self.live()]
            }
            InputEvent::End => {
                self.composer
                    .apply_default_key(&KeyStroke::named("end", None));
                vec![self.live()]
            }
            InputEvent::Up => {
                self.composer
                    .apply_default_key(&KeyStroke::named("up", None));
                vec![self.live()]
            }
            InputEvent::Down => {
                self.composer
                    .apply_default_key(&KeyStroke::named("down", None));
                vec![self.live()]
            }
            InputEvent::PageUp | InputEvent::PageDown => Vec::new(),
            InputEvent::Escape => {
                // Escape closes a collecting prompt first, then stops an
                // active turn and keeps the draft. When idle it clears the
                // draft, and twice on an empty one opens /rewind. It never
                // quits. In a session shown in place of the open one it goes
                // back, and stops nothing.
                if self.collecting.take().is_some() {
                    self.clear_draft();
                    vec![self.live()]
                } else if self.shown.is_some() {
                    vec![Effect::ShowMain]
                } else if let Some(turn) = self.active_turn {
                    vec![Effect::Interrupt(turn), self.live()]
                } else if self.shell_running() {
                    self.stop_shell()
                } else if !self.composer.draft().is_empty() {
                    self.clear_draft();
                    vec![self.live()]
                } else {
                    self.on_idle_escape(escaped)
                }
            }
            InputEvent::InterruptKey => {
                // A press with something else to do is not one of the two.
                let armed = self.quit_armed.take();
                if let Some(turn) = self.active_turn {
                    vec![Effect::Interrupt(turn), self.live()]
                } else if self.shell_running() {
                    self.stop_shell()
                } else if self.collecting.take().is_some() || !self.composer.draft().is_empty() {
                    self.clear_draft();
                    vec![self.live()]
                } else if self.shown.is_some() {
                    vec![Effect::ShowMain]
                } else {
                    self.quit_armed = armed;
                    self.request_quit(quit::QuitGesture::CtrlC)
                }
            }
            InputEvent::Enter if self.composer.continue_line() => vec![self.live()],
            InputEvent::Enter => self.submit_draft(false),
            InputEvent::FollowUpSubmit => self.submit_draft(true),
            InputEvent::Tab => self.on_tab(),
            InputEvent::Resize { width, height } => {
                self.width = width.max(1);
                self.height = height.max(1);
                // Committed rows are outside the redraw: only the
                // live frame is rewrapped at the new width. The
                // printed source offset is width-independent, so no
                // text is lost or repeated after this point.
                self.refresh_markdown_live();
                vec![
                    Effect::Resize {
                        width: self.width,
                        height: self.height,
                    },
                    self.live(),
                ]
            }
            InputEvent::Tick => {
                // The tick that finds the quit hint expired also removes it.
                let redraw = self.wants_tick();
                if self.quit_hint().is_none() {
                    self.quit_armed = None;
                }
                if redraw {
                    vec![self.live()]
                } else {
                    Vec::new()
                }
            }
            InputEvent::Key(stroke) if stroke.key == "ctrl+p" => {
                vec![Effect::ProviderCycle, self.live()]
            }
            // The loop's UI bridge offers rich keys to editors and
            // shortcuts first when a host is present. What it leaves
            // gets the same defaults here as without a host.
            InputEvent::Key(stroke) => match self.composer.apply_default_key(&stroke) {
                DefaultAction::Edited => vec![self.live()],
                DefaultAction::Submit => self.submit_draft(false),
                DefaultAction::Unhandled if stroke.key == PROMPT_SEARCH_KEY => {
                    self.open_prompt_search()
                }
                DefaultAction::Unhandled if stroke.key == EXTERNAL_EDITOR_KEY => {
                    self.open_external_editor()
                }
                // The composer leaves Ctrl+D alone only when it is empty.
                DefaultAction::Unhandled
                    if stroke.key == "ctrl+d"
                        && self.active_turn.is_none()
                        && !self.shell_running() =>
                {
                    if self.shown.is_some() {
                        return vec![Effect::ShowMain];
                    }
                    self.request_quit(quit::QuitGesture::CtrlD)
                }
                DefaultAction::Unhandled if TOGGLE_EXPANDED_KEYS.contains(&stroke.key.as_str()) => {
                    self.toggle_expanded()
                }
                DefaultAction::Unhandled if stroke.key == TOGGLE_THINKING_KEY => {
                    self.toggle_thinking()
                }
                DefaultAction::Unhandled => Vec::new(),
            },
            InputEvent::Pointer(_) => Vec::new(),
        }
    }

    fn submit_provider_command(
        &mut self,
        command: ProviderCommand,
        args: Vec<String>,
        original: &str,
    ) -> Vec<Effect> {
        match command {
            ProviderCommand::Effort => {
                // Errors are shown in the status line; the draft is cleared
                // like any submitted command and never restored from here.
                self.take_draft();
                self.submitted_text = None;
                vec![Effect::Effort { arguments: args }, self.live()]
            }
            ProviderCommand::Models => {
                let query = args.join(" ");
                self.take_draft();
                self.submitted_text = Some(original.trim_end().to_string());
                self.picker = None;
                vec![Effect::ProviderOverview { query: Some(query) }, self.live()]
            }
            ProviderCommand::Model if args.is_empty() => {
                self.take_draft();
                self.submitted_text = Some(original.trim_end().to_string());
                self.picker = None;
                vec![
                    Effect::ProviderOverview {
                        query: Some(String::new()),
                    },
                    self.live(),
                ]
            }
            ProviderCommand::Model => {
                self.take_draft();
                self.submitted_text = Some(original.trim_end().to_string());
                vec![Effect::ProviderModel { arguments: args }, self.live()]
            }
            ProviderCommand::Login => {
                self.take_draft();
                self.submitted_text = Some(original.trim_end().to_string());
                vec![Effect::ProviderLogin { arguments: args }, self.live()]
            }
            ProviderCommand::Logout => {
                self.take_draft();
                self.submitted_text = Some(original.trim_end().to_string());
                vec![Effect::ProviderLogout { arguments: args }, self.live()]
            }
        }
    }

    fn on_theme_picker_input(&mut self, input: InputEvent) -> Vec<Effect> {
        match input {
            InputEvent::Resize { width, height } => {
                self.width = width.max(1);
                self.height = height.max(1);
                return vec![
                    Effect::Resize {
                        width: self.width,
                        height: self.height,
                    },
                    self.live(),
                ];
            }
            InputEvent::Tick | InputEvent::Pointer(_) => return Vec::new(),
            _ => {}
        }
        match input {
            InputEvent::Char(c) => {
                if let Some(picker) = &mut self.theme_picker {
                    picker.query_mut().push(c);
                    picker.refilter();
                }
            }
            InputEvent::Paste(text) => {
                if let Some(picker) = &mut self.theme_picker {
                    picker
                        .query_mut()
                        .push_str(&text.replace(['\n', '\r'], " "));
                    picker.refilter();
                }
            }
            InputEvent::Backspace | InputEvent::Delete => {
                if let Some(picker) = &mut self.theme_picker {
                    picker.query_mut().pop();
                    picker.refilter();
                }
            }
            InputEvent::Up => {
                if let Some(picker) = &mut self.theme_picker {
                    picker.move_selection(-1);
                }
            }
            InputEvent::Down => {
                if let Some(picker) = &mut self.theme_picker {
                    picker.move_selection(1);
                }
            }
            InputEvent::PageUp => {
                if let Some(picker) = &mut self.theme_picker {
                    picker.move_selection(-10);
                }
            }
            InputEvent::PageDown => {
                if let Some(picker) = &mut self.theme_picker {
                    picker.move_selection(10);
                }
            }
            InputEvent::Home => {
                if let Some(picker) = &mut self.theme_picker {
                    picker.select_first();
                }
            }
            InputEvent::End => {
                if let Some(picker) = &mut self.theme_picker {
                    picker.select_last();
                }
            }
            InputEvent::Enter => {
                let Some(name) = self
                    .theme_picker
                    .as_ref()
                    .and_then(|picker| picker.selected_name().map(str::to_string))
                else {
                    self.post_notice("no matching themes", NoticeLevel::Warning);
                    return vec![self.live()];
                };
                self.theme_picker = None;
                self.theme_previewed = None;
                self.post_notice(format!("theme saved: {name}"), NoticeLevel::Info);
                return vec![Effect::ThemeConfirm { name }, self.live()];
            }
            InputEvent::Escape | InputEvent::InterruptKey => {
                self.theme_picker = None;
                self.theme_previewed = None;
                return vec![Effect::ThemeCancel, self.live()];
            }
            _ => return Vec::new(),
        }
        let selected = self
            .theme_picker
            .as_ref()
            .and_then(|picker| picker.selected_name())
            .map(str::to_string);
        if let Some(name) = selected
            && self.theme_previewed.as_deref() != Some(name.as_str())
        {
            self.theme_previewed = Some(name.clone());
            return vec![Effect::ThemePreview { name }, self.live()];
        }
        vec![self.live()]
    }

    fn on_picker_input(&mut self, input: InputEvent) -> Vec<Effect> {
        match input {
            InputEvent::Resize { width, height } => {
                self.width = width.max(1);
                self.height = height.max(1);
                return vec![
                    Effect::Resize {
                        width: self.width,
                        height: self.height,
                    },
                    self.live(),
                ];
            }
            InputEvent::Tick | InputEvent::Pointer(_) => return Vec::new(),
            _ => {}
        }
        match input {
            InputEvent::Char(c) => {
                if let Some(picker) = &mut self.picker {
                    picker.query_mut().push(c);
                    picker.refilter();
                }
            }
            InputEvent::Paste(text) => {
                if let Some(picker) = &mut self.picker {
                    picker
                        .query_mut()
                        .push_str(&text.replace(['\n', '\r'], " "));
                    picker.refilter();
                }
            }
            InputEvent::Backspace | InputEvent::Delete => {
                if let Some(picker) = &mut self.picker {
                    picker.query_mut().pop();
                    picker.refilter();
                }
            }
            InputEvent::Up => {
                if let Some(picker) = &mut self.picker {
                    picker.move_selection(-1);
                }
            }
            InputEvent::Down => {
                if let Some(picker) = &mut self.picker {
                    picker.move_selection(1);
                }
            }
            InputEvent::PageUp => {
                if let Some(picker) = &mut self.picker {
                    picker.move_selection(-10);
                }
            }
            InputEvent::PageDown => {
                if let Some(picker) = &mut self.picker {
                    picker.move_selection(10);
                }
            }
            InputEvent::Home => {
                if let Some(picker) = &mut self.picker {
                    picker.select_first();
                }
            }
            InputEvent::End => {
                if let Some(picker) = &mut self.picker {
                    picker.select_last();
                }
            }
            InputEvent::Enter => return self.activate_picker(),
            InputEvent::Key(stroke) if stroke.key == "ctrl+s" => {
                return self.activate_picker();
            }
            InputEvent::Key(stroke) if stroke.key == "ctrl+p" => {
                self.picker = None;
                self.submitted_text = None;
                return vec![Effect::ProviderCycle, self.live()];
            }
            InputEvent::Escape | InputEvent::InterruptKey => {
                self.picker = None;
                self.submitted_text = None;
                return vec![self.live()];
            }
            _ => return Vec::new(),
        }
        vec![self.live()]
    }

    fn activate_picker(&mut self) -> Vec<Effect> {
        let Some(picker) = &self.picker else {
            return vec![self.live()];
        };
        let Some(entry) = picker.selected_entry().cloned() else {
            self.post_notice("no model selected".to_string(), NoticeLevel::Warning);
            return vec![self.live()];
        };
        if !entry.available {
            self.post_notice(
                format!(
                    "{} is unavailable — use /login or /models",
                    model_label(&entry.key)
                ),
                NoticeLevel::Error,
            );
            return vec![self.live()];
        }
        let key = entry.key;
        self.picker = None;
        vec![
            Effect::ProviderSelect {
                key,
                save_default: true,
            },
            self.live(),
        ]
    }

    fn on_masked_input(&mut self, input: InputEvent) -> Vec<Effect> {
        match input {
            InputEvent::Resize { width, height } => {
                self.width = width.max(1);
                self.height = height.max(1);
                return vec![
                    Effect::Resize {
                        width: self.width,
                        height: self.height,
                    },
                    self.live(),
                ];
            }
            InputEvent::Tick | InputEvent::Pointer(_) => return Vec::new(),
            _ => {}
        }
        match input {
            InputEvent::Char(c) => {
                if let Some(masked) = &mut self.masked {
                    masked.push(&c.to_string());
                }
            }
            InputEvent::Paste(text) => {
                if let Some(masked) = &mut self.masked {
                    masked.push(&text.replace(['\n', '\r'], ""));
                }
            }
            InputEvent::Backspace | InputEvent::Delete => {
                if let Some(masked) = &mut self.masked {
                    masked.backspace();
                }
            }
            InputEvent::Enter => {
                let Some(masked) = &mut self.masked else {
                    return Vec::new();
                };
                if masked.value().is_empty() {
                    self.post_notice(
                        "credentials cannot be empty".to_string(),
                        NoticeLevel::Error,
                    );
                    return vec![self.live()];
                }
                let secret = SecretInput::new(masked.take_value());
                self.masked = None;
                return vec![Effect::ProviderSecret { secret }, self.live()];
            }
            InputEvent::Escape | InputEvent::InterruptKey => {
                self.masked = None;
                self.post_notice("login cancelled".to_string(), NoticeLevel::Warning);
                return vec![Effect::ProviderCancelSecret, self.live()];
            }
            _ => return Vec::new(),
        }
        vec![self.live()]
    }

    /// Apply a picker overview reply. `query: Some` opens the picker
    /// (filtered by the supplied text); `None` refreshes an open one.
    pub fn on_provider_overview(
        &mut self,
        reply: ResultOf<ProviderOverview>,
        query: Option<String>,
    ) -> Vec<Effect> {
        match reply {
            Ok(overview) => {
                if let Some(query) = query {
                    self.picker = Some(ModelPicker::new(overview, query));
                } else if let Some(picker) = &mut self.picker {
                    picker.update(overview);
                }
            }
            Err(fault) => {
                if query.is_some() {
                    self.restore_submitted_draft();
                    self.post_notice(fault_label(&fault), NoticeLevel::Error);
                } else if self.picker.is_some() {
                    self.post_notice(
                        format!("model refresh failed: {}", fault_label(&fault)),
                        NoticeLevel::Error,
                    );
                }
            }
        }
        vec![self.live()]
    }

    /// Reply to a model selection (picker Enter/Ctrl+S, direct
    /// `/model`, or Ctrl+P). The draft is untouched; a failed direct
    /// command restores its submitted text so it stays editable.
    pub fn on_provider_selected(&mut self, reply: ResultOf<String>) -> Vec<Effect> {
        match reply {
            Ok(message) => {
                self.submitted_text = None;
                let message = self.model_ready(message);
                self.post_notice(message, NoticeLevel::Info);
            }
            Err(fault) => {
                self.restore_submitted_draft();
                self.post_notice(fault_label(&fault), NoticeLevel::Error);
            }
        }
        // A model switch can change the route's effort capability.
        vec![Effect::EffortRefresh, self.live()]
    }

    /// Reply to `/effort`: the text is the status line; errors stay out
    /// of the draft.
    pub fn on_effort_command(&mut self, reply: ResultOf<String>) -> Vec<Effect> {
        match reply {
            Ok(text) => self.post_notice(text, NoticeLevel::Info),
            Err(fault) => self.post_notice(fault_label(&fault), NoticeLevel::Error),
        }
        vec![Effect::EffortRefresh, self.live()]
    }

    /// Reply to a route-capability refresh. A failed refresh keeps no
    /// badge rather than showing a stale capability.
    pub fn on_effort_status(
        &mut self,
        reply: ResultOf<crate::contracts::EffortStatus>,
    ) -> Vec<Effect> {
        self.effort_route = reply.ok();
        vec![self.live()]
    }

    /// Footer effort facts for the live status (text only).
    pub fn effort_display(&self) -> crate::terminal::frontend::session_port::EffortDisplay {
        use crate::commands::{effort_badge, effort_choice_label};
        use crate::terminal::frontend::session_port::EffortDisplay;
        let Some(route) = &self.effort_route else {
            return EffortDisplay::default();
        };
        let state = &self.effort;
        let requested = effort_choice_label(state.selected);
        let effective = match route.next.effective {
            Some(level) => effort_choice_label(crate::effort::EffortChoice::Level(level)),
            None => effort_choice_label(route.next.requested),
        };
        let next = match (state.pending, &state.active) {
            (Some(pending), _) => Some(effort_choice_label(pending)),
            (None, Some(active)) if active.effective != route.next.effective => {
                Some(effort_choice_label(route.next.requested))
            }
            _ => None,
        };
        EffortDisplay {
            // A route whose support is not known shows no badge in the footer
            // (the `/effort` report still explains it).
            badge: match route.support {
                crate::effort::EffortSupport::Unknown => None,
                _ => effort_badge(state, &route.support, &route.next),
            },
            requested: Some(requested),
            effective: Some(effective),
            next,
        }
    }

    fn on_provider_action_reply(
        &mut self,
        reply: ResultOf<ProviderActionReply>,
        restore_submitted: bool,
    ) -> Vec<Effect> {
        match reply {
            Ok(ProviderActionReply::Message(message)) => {
                self.submitted_text = None;
                self.masked = None;
                self.post_notice(message, NoticeLevel::Info);
            }
            Ok(ProviderActionReply::Secret { prompt }) => {
                self.submitted_text = None;
                self.masked = Some(MaskedPrompt::new(prompt));
                self.post_notice(
                    "enter credentials (input is hidden)".to_string(),
                    NoticeLevel::Info,
                );
            }
            Ok(ProviderActionReply::Choose(choices)) => {
                self.submitted_text = None;
                self.open_login_list(choices);
            }
            Ok(ProviderActionReply::Connected {
                connection,
                message,
                model,
            }) => {
                self.submitted_text = None;
                self.masked = None;
                return self.on_connected(&connection, message, model);
            }
            Err(fault) => {
                if restore_submitted {
                    self.restore_submitted_draft();
                }
                self.post_notice(fault_label(&fault), NoticeLevel::Error);
            }
        }
        vec![self.live()]
    }

    pub fn on_provider_login(&mut self, reply: ResultOf<ProviderActionReply>) -> Vec<Effect> {
        self.on_provider_action_reply(reply, true)
    }

    pub fn on_provider_secret(&mut self, reply: ResultOf<ProviderActionReply>) -> Vec<Effect> {
        self.on_provider_action_reply(reply, false)
    }

    pub fn on_provider_cancel_secret(&mut self, reply: ResultOf<()>) -> Vec<Effect> {
        if let Err(fault) = reply {
            self.post_notice(fault_label(&fault), NoticeLevel::Error);
        }
        vec![self.live()]
    }

    pub fn on_provider_logout(&mut self, reply: ResultOf<String>) -> Vec<Effect> {
        match reply {
            Ok(message) => {
                self.submitted_text = None;
                self.post_notice(message, NoticeLevel::Info);
            }
            Err(fault) => {
                self.restore_submitted_draft();
                self.post_notice(fault_label(&fault), NoticeLevel::Error);
            }
        }
        vec![self.live()]
    }

    /// Put a rejected command back in front of whatever the user has typed
    /// since, keeping the cursor in that text. A stale reply never erases
    /// later work.
    fn restore_submitted_draft(&mut self) {
        if let Some(text) = self.submitted_text.take() {
            self.restore_before_draft(&text);
        }
    }

    fn insert_draft(&mut self, text: &str) {
        // The composer's typed-text path: replaces any selection
        // (none exists on the legacy path) and keeps typing runs
        // in one undo group.
        self.composer.insert_text(text);
    }

    fn take_draft(&mut self) -> String {
        // `Composer::take_draft` trims trailing whitespace, clears
        // the draft and closes the menu — exactly the submission
        // contract the core has always had.
        self.composer.take_draft()
    }

    fn submit_draft(&mut self, followup: bool) -> Vec<Effect> {
        if let Some(collecting) = self.collecting.take() {
            let name = collecting.name.clone();
            let text = self.take_draft();
            if text.is_empty() {
                self.post_notice(format!("/{name} needs arguments:"), NoticeLevel::Warning);
                self.collecting = Some(collecting);
                return vec![self.live()];
            }
            self.dismiss_startup();
            let mut args = collecting.args;
            args.push(text.clone());
            if let Some(definition) = self.definition(&name).cloned()
                && args.len() < definition.required_args
            {
                self.post_notice(format!("/{name} needs arguments:"), NoticeLevel::Warning);
                self.collecting = Some(Collecting { name, args });
                return vec![self.live()];
            }
            return match self.definition(&name).map(|d| d.target) {
                Some(CommandTarget::Frontend) => {
                    self.submitted_text = Some(text.clone());
                    vec![
                        Effect::UiCommand {
                            name,
                            args,
                            draft: text,
                        },
                        self.live(),
                    ]
                }
                _ => {
                    self.submitted_text = None;
                    vec![self.invoke_effect(name, args), self.live()]
                }
            };
        }
        let text = self.composer.expanded_draft().trim_end().to_string();
        if text.trim().is_empty() {
            return Vec::new();
        }
        // What the draft itself says: a large paste is never a command,
        // whatever it starts with.
        let command = command_text(self.composer.draft()).and_then(|_| text.strip_prefix('/'));
        // A command needs no model, so this comes first.
        if let Some(effects) = self.submit_shell(&text, command) {
            return effects;
        }
        // A prompt no model can take stays in the composer.
        if command.is_none()
            && self.active_turn.is_none()
            && let Some(effects) = self.hold_for_model()
        {
            return effects;
        }
        self.dismiss_startup();
        if let Some(command) = command {
            return self.submit_command(command.trim(), &text);
        }
        // Literal prompt: never treated as a command.
        let message = self.composer.message();
        let text = self.take_draft();
        self.submitted_text = Some(text.clone());
        self.record_prompt(&text);
        if followup {
            return vec![Effect::FollowUp(message), self.live()];
        }
        match self.active_turn {
            // Enter during a turn steers it (the explicit choice the
            // frontend contract requires); `/followup` and
            // Alt+Enter queue for later instead.
            Some(turn) => {
                vec![Effect::Steer(turn, message), self.live()]
            }
            None => {
                self.prompt_sent = Some(self.clock.now());
                vec![Effect::Prompt(message), self.live()]
            }
        }
    }

    fn submit_command(&mut self, command: &str, original: &str) -> Vec<Effect> {
        let mut parts = command.split_whitespace();
        let name = parts.next().unwrap_or_default().to_string();
        let args: Vec<String> = parts.map(str::to_string).collect();
        let provider_command = ProviderCommand::parse(&name);
        self.record_command(&name, original);
        // `/theme` opens the native picker without touching the active
        // turn, focus, or session. A non-builtin registration with the same
        // name below still wins through the shared registry.
        let builtin_theme = self
            .definition(&name)
            .is_none_or(|definition| definition.builtin);
        if name == "theme" && builtin_theme {
            self.take_draft();
            self.submitted_text = None;
            return vec![Effect::ThemeOpen, self.live()];
        }
        // A selected registration wins over every local shortcut of
        // the same name: route by its target, and prompt locally
        // for missing required arguments instead of a round-trip.
        if let Some(definition) = self.definition(&name).cloned() {
            if definition.builtin
                && self.shown.is_some()
                && is_for_open_session(&name, provider_command)
            {
                self.post_notice(
                    format!("/{name} belongs to the main conversation; esc goes back to it"),
                    NoticeLevel::Warning,
                );
                return vec![self.live()];
            }
            if args.len() < definition.required_args {
                self.take_draft();
                self.collecting = Some(Collecting {
                    name: name.clone(),
                    args,
                });
                self.post_notice(format!("/{name} needs arguments:"), NoticeLevel::Warning);
                return vec![self.live()];
            }
            if definition.builtin
                && let Some(command) = provider_command
            {
                return self.submit_provider_command(command, args, original);
            }
            if definition.builtin && name == COMMAND_MCP && args.is_empty() {
                self.take_draft();
                self.submitted_text = None;
                return self.open_mcp_picker();
            }
            if definition.builtin && name == "retry" {
                return self.submit_retry();
            }
            if definition.builtin && sessions::is_session_command(&name) {
                return self.submit_session_command(&name, original);
            }
            let submitted = original.trim_end().to_string();
            self.take_draft();
            self.submitted_text = Some(submitted.clone());
            return match definition.target {
                CommandTarget::Frontend => vec![
                    Effect::UiCommand {
                        name,
                        args,
                        draft: submitted,
                    },
                    self.live(),
                ],
                CommandTarget::Session => vec![self.invoke_effect(name, args), self.live()],
            };
        }
        if let Some(command) = provider_command {
            return self.submit_provider_command(command, args, original);
        }
        match name.as_str() {
            "retry" => self.submit_retry(),
            "history" => {
                self.take_draft();
                self.submit_history(&args)
            }
            "editor" => {
                // `/editor text` opens on the text after the command.
                let rest = original
                    .trim_start()
                    .trim_start_matches('/')
                    .trim_start()
                    .strip_prefix("editor")
                    .unwrap_or_default()
                    .trim_start()
                    .to_string();
                let rest = self.composer.collapse(&rest);
                self.set_draft(&rest);
                self.open_external_editor()
            }
            "steer" => {
                let rest = command_rest(original, &name).to_string();
                match self.active_turn {
                    Some(turn) if !rest.is_empty() => {
                        let message = self.composer.message().part(&rest);
                        self.take_draft();
                        self.submitted_text = Some(rest);
                        vec![Effect::Steer(turn, message), self.live()]
                    }
                    _ => {
                        let usage = if rest.is_empty() {
                            "/steer needs text"
                        } else {
                            "/steer needs an active turn"
                        };
                        self.post_notice(usage, NoticeLevel::Warning);
                        vec![self.live()]
                    }
                }
            }
            "followup" | "follow-up" => {
                let rest = command_rest(original, &name).to_string();
                if rest.is_empty() {
                    self.post_notice("/followup needs text".to_string(), NoticeLevel::Warning);
                    return vec![self.live()];
                }
                if self.active_turn.is_none()
                    && let Some(effects) = self.hold_for_model()
                {
                    return effects;
                }
                let message = self.composer.message().part(&rest);
                self.take_draft();
                self.submitted_text = Some(rest);
                vec![Effect::FollowUp(message), self.live()]
            }
            "interrupt" => match self.active_turn {
                Some(turn) => {
                    vec![Effect::Interrupt(turn), self.live()]
                }
                None => {
                    self.post_notice(
                        "no active turn to interrupt".to_string(),
                        NoticeLevel::Warning,
                    );
                    vec![self.live()]
                }
            },
            "commands" | "help" => {
                self.take_draft();
                if self.definitions.is_empty() {
                    return vec![Effect::FetchDefinitions, self.live()];
                }
                let wrap_token = |text: &str, token: &str| -> Vec<StyledLine> {
                    wrap_line(text, self.width())
                        .into_iter()
                        .map(|line| StyledLine::new(vec![Span::new(line, Token::new(token))]))
                        .collect()
                };
                let mut lines = wrap_token("commands:", tokens::ACCENT);
                for definition in &self.definitions {
                    let mut line = format!("/{} — {}", definition.name, definition.description);
                    if definition.required_args > 0 {
                        line.push_str(&format!(
                            " (needs {} argument(s))",
                            definition.required_args
                        ));
                    }
                    if definition.target == CommandTarget::Frontend {
                        line.push_str(" [ui]");
                    }
                    lines.extend(wrap_token(&line, tokens::TEXT_PRIMARY));
                }
                lines.extend(wrap_token(
                    "terminal: /editor /steer /followup /interrupt /resume-followups /remove-followup",
                    tokens::TEXT_MUTED,
                ));
                let mut out = self.notice(Notice::mote(
                    lines
                        .iter()
                        .map(StyledLine::plain_text)
                        .collect::<Vec<_>>()
                        .join("\n"),
                    NoticeLevel::Info,
                ));
                out.push(self.live());
                out
            }
            "resume-followups" => {
                self.take_draft();
                vec![Effect::ResumeFollowUps, self.live()]
            }
            "remove-followup" => match args.first().and_then(|arg| arg.parse::<usize>().ok()) {
                Some(number) if number >= 1 => {
                    // Numbers count follow-ups only, as the queue shows them.
                    let shown = self
                        .pending_input
                        .iter()
                        .filter(|item| matches!(item.kind, PendingKind::FollowUp { .. }))
                        .nth(number - 1)
                        .map(|item| item.id);
                    match shown {
                        Some(id) => {
                            self.take_draft();
                            vec![Effect::RemoveFollowUp { number, id }, self.live()]
                        }
                        None => {
                            self.post_notice(
                                format!("no follow-up {number} to remove"),
                                NoticeLevel::Warning,
                            );
                            vec![self.live()]
                        }
                    }
                }
                _ => {
                    self.post_notice(
                        "/remove-followup needs a 1-based number".to_string(),
                        NoticeLevel::Warning,
                    );
                    vec![self.live()]
                }
            },
            "" => vec![self.live()],
            _ => {
                // Command path: invoke through the registry, distinct
                // from submitting the literal text as a prompt.
                let submitted = original.trim_end().to_string();
                self.take_draft();
                self.submitted_text = Some(submitted);
                vec![self.invoke_effect(name, args), self.live()]
            }
        }
    }

    /// Reply to a prompt/steer/follow-up/interrupt control. On error
    /// the submitted text returns to the draft (nothing is accepted
    /// until the session explicitly queues it).
    pub fn on_control_reply(&mut self, reply: ResultOf<ControlReply>) -> Vec<Effect> {
        match reply {
            Ok(reply) => {
                // The submission is accepted. Its text already left the
                // composer when it was sent, so the draft is left as it is:
                // whatever the user typed while the reply was in flight, and
                // the draft kept by an interrupt, stay put. The named turn
                // becomes active so Enter steers it and Ctrl-C interrupts it.
                self.submitted_text = None;
                // Progress only: the queue rows and the activity line show it.
                match reply {
                    ControlReply::Started(turn)
                    | ControlReply::Queued(turn)
                    | ControlReply::Stopping(turn) => {
                        self.active_turn = Some(turn);
                        self.dismiss_startup();
                    }
                    ControlReply::QueuedForLater => {}
                }
                vec![self.live()]
            }
            Err(fault) => {
                self.prompt_sent = None;
                if let Some(text) = self.submitted_text.take() {
                    self.restore_before_draft(&text);
                }
                if let Fault::NoModel(reason) = &fault {
                    return self.held_for_model(reason);
                }
                self.post_notice(fault_label(&fault), NoticeLevel::Error);
                vec![self.live()]
            }
        }
    }

    /// Reply to a correction. A turn that is over or about to be takes none,
    /// and the text goes back in front of the draft.
    pub fn on_steer_reply(&mut self, reply: ResultOf<ControlReply>) -> Vec<Effect> {
        match reply {
            Err(Fault::StaleTurn) => {
                if let Some(text) = self.submitted_text.take() {
                    self.restore_before_draft(&text);
                }
                self.post_notice(TOO_LATE, NoticeLevel::Warning);
                vec![self.live()]
            }
            reply => self.on_control_reply(reply),
        }
    }

    /// Reply to an interrupt. A turn that is over, or saving its last step,
    /// has nothing left to stop, and its end is drawn when it comes.
    pub fn on_interrupt_reply(&mut self, reply: ResultOf<ControlReply>) -> Vec<Effect> {
        match reply {
            Err(Fault::StaleTurn | Fault::Busy) => vec![self.live()],
            reply => self.on_control_reply(reply),
        }
    }

    /// Reply to a follow-up queue management action.
    pub fn on_followup_reply(&mut self, reply: ResultOf<()>, action: &str) -> Vec<Effect> {
        match reply {
            Ok(()) => self.post_notice(format!("follow-ups {action}"), NoticeLevel::Info),
            Err(fault) => self.post_notice(fault_label(&fault), NoticeLevel::Error),
        }
        vec![self.live()]
    }

    /// Reply to `/remove-followup`: the notice names the message removed,
    /// shortened to one line. `index` is the 0-based follow-up index.
    pub fn on_removed_followup(
        &mut self,
        number: usize,
        reply: ResultOf<Vec<String>>,
    ) -> Vec<Effect> {
        match reply {
            Ok(texts) => {
                let text = texts.concat();
                let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
                let shown = styled::truncate_text(&one_line, 60, true);
                self.post_notice(
                    format!("removed follow-up {number}: {shown}"),
                    NoticeLevel::Info,
                );
            }
            Err(fault) => self.post_notice(fault_label(&fault), NoticeLevel::Error),
        }
        vec![self.live()]
    }

    /// Reply to a registry command invocation. `MissingArgs` puts the
    /// terminal into argument collection; the next submitted line is
    /// passed as the (single) argument and invocation is retried.
    pub fn on_invoke_reply(&mut self, name: &str, reply: ResultOf<InvokeOutcome>) -> Vec<Effect> {
        let mut reattach = false;
        match reply {
            Ok(InvokeOutcome::Handled) => {
                self.invoking = None;
                self.submitted_text = None;
                // A command that succeeds with no message of its own posts
                // nothing. /fork is shown by the session banner it switches to.
                match name {
                    "reload" => self.post_notice("reloaded", NoticeLevel::Info),
                    "compact" => self.post_notice("history compacted", NoticeLevel::Info),
                    _ => {}
                }
                reattach = matches!(name, "reload" | "fork");
            }
            Ok(InvokeOutcome::MissingArgs) => {
                self.submitted_text = None;
                // Resume collection with the arguments already given.
                let args = self
                    .invoking
                    .take()
                    .filter(|(invoked, _)| invoked == name)
                    .map(|(_, args)| args)
                    .unwrap_or_default();
                self.collecting = Some(Collecting {
                    name: name.to_string(),
                    args,
                });
                self.post_notice(format!("/{name} needs arguments:"), NoticeLevel::Warning);
            }
            Ok(InvokeOutcome::Unavailable) => {
                self.invoking = None;
                if let Some(text) = self.submitted_text.take() {
                    self.restore_before_draft(&text);
                }
                self.post_notice(format!("/{name} unavailable"), NoticeLevel::Error);
            }
            Err(fault) => {
                self.invoking = None;
                if let Some(text) = self.submitted_text.take() {
                    self.restore_before_draft(&text);
                }
                self.post_invoke_fault(fault);
            }
        }
        let mut effects = vec![self.live()];
        // `reload` re-reads session state and `fork` switches to the
        // forked session: either way the snapshot (and, after a
        // reload, the command definitions) must be re-acquired.
        // Attach produces the session boundary line on a switch.
        if reattach {
            effects.insert(0, Effect::Attach);
        }
        effects
    }

    // -- discovery, completion, UI commands ------------------------------------

    fn definition(&self, name: &str) -> Option<&CommandDefinition> {
        self.definitions.iter().find(|d| d.name == name)
    }

    fn invoke_effect(&mut self, name: String, args: Vec<String>) -> Effect {
        self.invoking = Some((name.clone(), args.clone()));
        Effect::Invoke { name, args }
    }

    /// Reply to a definitions fetch: cache the selected
    /// registrations for discovery, completion, and routing.
    pub fn on_definitions(&mut self, reply: ResultOf<Vec<CommandDefinition>>) -> Vec<Effect> {
        match reply {
            Ok(definitions) => {
                self.definitions = definitions;
                self.definitions_failed = false;
            }
            // Startup and reattach both fetch definitions; a run of failures
            // says it once.
            Err(fault) => {
                if !self.definitions_failed {
                    self.post_notice(fault_label(&fault), NoticeLevel::Error);
                }
                self.definitions_failed = true;
            }
        }
        vec![self.live()]
    }

    /// Reply to a UI-only command. `Ok(Some(draft))` replaces the
    /// composer draft; `Err` restores the submitted text.
    pub fn on_ui_reply(&mut self, _name: &str, reply: ResultOf<Option<String>>) -> Vec<Effect> {
        match reply {
            Ok(Some(draft)) => {
                self.submitted_text = None;
                self.collecting = None;
                let draft = self.composer.collapse(&draft);
                self.set_draft(&draft);
            }
            Ok(None) => {
                self.submitted_text = None;
            }
            Err(fault) => {
                if let Some(text) = self.submitted_text.take() {
                    self.restore_before_draft(&text);
                }
                self.post_notice(fault_label(&fault), NoticeLevel::Error);
            }
        }
        vec![self.live()]
    }

    /// Reply to an argument-completion request: insert the first
    /// candidate and enter the Tab cycle at the recorded token.
    pub fn on_completions(&mut self, reply: ResultOf<Vec<String>>) -> Vec<Effect> {
        let Some(pending) = self.pending_completion.take() else {
            return vec![self.live()];
        };
        match reply {
            Ok(candidates) if !candidates.is_empty() => {
                self.apply_completion(candidates, pending.token_start)
            }
            Ok(_) => {
                self.post_notice("no completions".to_string(), NoticeLevel::Warning);
                vec![self.live()]
            }
            Err(fault) => {
                self.post_notice(fault_label(&fault), NoticeLevel::Error);
                vec![self.live()]
            }
        }
    }

    fn on_tab(&mut self) -> Vec<Effect> {
        if self.completion.is_some() {
            return vec![self.cycle_completion()];
        }
        if self.pending_completion.is_some() {
            // A completion request is already in flight.
            return vec![self.live()];
        }
        if let Some(collecting) = &self.collecting {
            // Completing the argument being collected.
            let name = collecting.name.clone();
            let preceding = collecting.args.clone();
            let prefix = self.composer.draft().to_string();
            self.pending_completion = Some(PendingCompletion { token_start: 0 });
            return vec![
                Effect::CompleteArgument {
                    name,
                    prefix,
                    preceding,
                },
                self.live(),
            ];
        }
        let before_cursor: String = self
            .composer
            .draft()
            .chars()
            .take(self.composer.cursor())
            .collect();
        let Some(rest) = before_cursor.strip_prefix('/') else {
            return vec![self.live()];
        };
        if rest.contains(char::is_whitespace) {
            // Completing an argument of the named command: ask the
            // port (static list or dynamic completer).
            let ends_with_space = rest.ends_with(char::is_whitespace);
            let mut words: Vec<&str> = rest.split_whitespace().collect();
            let name = words.first().copied().unwrap_or_default().to_string();
            let prefix = if ends_with_space {
                String::new()
            } else {
                words.pop().unwrap_or_default().to_string()
            };
            let preceding: Vec<String> = words.iter().skip(1).map(|w| w.to_string()).collect();
            let token_start = self.composer.cursor() - prefix.chars().count();
            self.pending_completion = Some(PendingCompletion { token_start });
            vec![
                Effect::CompleteArgument {
                    name,
                    prefix,
                    preceding,
                },
                self.live(),
            ]
        } else {
            // Completing the command name from the cached
            // definitions, plus unshadowed local shortcuts.
            let prefix = rest.to_string();
            let mut candidates: Vec<String> = self
                .definitions
                .iter()
                .map(|d| d.name.clone())
                .filter(|n| n.starts_with(&prefix))
                .collect();
            for local in LOCAL_COMMANDS {
                if local.starts_with(&prefix)
                    && self.definition(local).is_none()
                    && !candidates.iter().any(|c| c == local)
                {
                    candidates.push(local.to_string());
                }
            }
            candidates.sort();
            candidates.dedup();
            self.apply_completion(candidates, 1)
        }
    }

    /// Insert the first candidate at `token_start` and start the
    /// cycle; an empty list only reports in the status line.
    fn apply_completion(&mut self, candidates: Vec<String>, token_start: usize) -> Vec<Effect> {
        if candidates.is_empty() {
            self.post_notice("no completions".to_string(), NoticeLevel::Warning);
            return vec![self.live()];
        }
        if candidates.len() > 1 {
            self.post_notice(
                format!("completions: {}", candidates.join(", ")),
                NoticeLevel::Warning,
            );
        }
        self.replace_token(token_start, &candidates[0]);
        self.completion = Some(Completion {
            candidates,
            index: 0,
            token_start,
        });
        vec![self.live()]
    }

    fn cycle_completion(&mut self) -> Effect {
        let Some(completion) = self.completion.as_mut() else {
            return self.live();
        };
        completion.index = (completion.index + 1) % completion.candidates.len();
        let (token_start, candidate) = (
            completion.token_start,
            completion.candidates[completion.index].clone(),
        );
        self.replace_token(token_start, &candidate);
        self.live()
    }

    /// Replace the draft chars from `token_start` up to the cursor
    /// with `text`, leaving the cursor after the inserted text.
    fn replace_token(&mut self, token_start: usize, text: &str) {
        let len = self.composer.char_len();
        let start = token_start.min(len);
        let end = self.composer.cursor().min(len).max(start);
        self.composer.replace_range(start, end, text);
        self.composer.set_cursor(start + text.chars().count());
    }

    // -- live frame -------------------------------------------------------------

    fn wrap_role(&self, text: &str, token: &str, width: usize) -> Vec<StyledLine> {
        wrap_line(text, width)
            .into_iter()
            .map(|line| StyledLine::new(vec![Span::new(line, Token::new(token))]))
            .collect()
    }

    /// The live frame built once as semantic styled rows; the plain
    /// compatibility API is its projection.
    fn styled_live_frame(&self) -> Vec<StyledLine> {
        let width = self.width();
        // Live blocks take the gap and gutter they will have in scrollback, so
        // committing them moves nothing on screen.
        let gap = self.transcript_style.gap;
        let mut newest = self.last_block;
        let mut live_blocks = Vec::new();
        if self.thinking_visible() && self.printed_source == 0 && self.retained_printed.is_none() {
            let rows = self.thinking_live.get_or_init(|| {
                let text = bounded_tail(&self.partial_thinking, LIVE_THINKING_TAIL_BYTES);
                keep_live_tail(
                    render_thinking(text, width, &self.markdown_style, &self.thinking_prefix),
                    self.height(),
                )
            });
            live_blocks.extend(place_block(
                &mut newest,
                BlockKind::Thinking,
                rows.clone(),
                self.transcript_style,
                false,
                true,
            ));
        }
        let mut reply = self.markdown_live.clone();
        // A block that has begun but has no text yet draws no empty row.
        while reply.last().is_some_and(is_unpainted_blank) {
            reply.pop();
        }
        let streaming = place_block(
            &mut newest,
            BlockKind::Prose,
            reply,
            self.transcript_style,
            self.message_prefixes.assistant.is_empty(),
            false,
        );
        let above_tools = self
            .above_composer_tool_rows
            .min(self.above_composer_styled.len());
        let (host_tools, views) = self.above_composer_styled.split_at(above_tools);
        let mut tools: Vec<StyledLine> = Vec::new();
        if !self.external_tools {
            for call in &self.calls {
                for row in render_call_rows(call) {
                    tools.extend(styled::wrap_styled_line(&row, width));
                }
            }
        }
        // A call the model is still writing holds the row it will take. Under
        // an open group it may join a row that is already there, so nothing is
        // drawn for it.
        if let Some((_, tool)) = &self.provisional_tool
            && tools.is_empty()
            && host_tools.is_empty()
        {
            tools.push(native::call_header(tool, width));
        }
        tools.extend(host_tools.iter().cloned());
        live_blocks.extend(streaming);
        live_blocks.extend(place_block(
            &mut newest,
            BlockKind::ToolGroup,
            tools,
            self.transcript_style,
            true,
            true,
        ));
        live_blocks.extend(place_block(
            &mut newest,
            BlockKind::Shell,
            self.shell_live_rows(),
            self.transcript_style,
            true,
            true,
        ));
        if !self.external_views {
            let own = self.native_views().into_iter().flat_map(|(_, rows)| rows);
            let own: Vec<StyledLine> = own.collect();
            if !own.is_empty() && newest.is_some() {
                live_blocks.extend(std::iter::repeat_n(StyledLine::default(), gap));
            }
            live_blocks.extend(own);
        }
        let height = (self.height as usize)
            .saturating_sub(self.footer_height)
            .max(1);
        // Focused input owns the height budget; upper live rows are the
        // first to be dropped when the terminal is crowded.
        let input_budget = height.max(1);
        let legacy_prompt = |lines: Vec<String>| -> Vec<StyledLine> {
            lines
                .into_iter()
                .map(|line| {
                    StyledLine::new(vec![Span::new(line, Token::new(tokens::COMPOSER_PROMPT))])
                })
                .collect()
        };
        let legacy_menu = |lines: Vec<String>, theme_picker: bool| -> Vec<StyledLine> {
            lines
                .into_iter()
                .map(|line| {
                    if theme_picker {
                        if let Some(name) = line.strip_prefix("› ") {
                            StyledLine::new(vec![
                                Span::new("› ", Token::new(tokens::ACCENT)),
                                Span::new(name, Token::new(tokens::TEXT_PRIMARY)),
                            ])
                        } else if line.starts_with("  ") || line.starts_with(" (no ") {
                            StyledLine::new(vec![Span::new(
                                line,
                                Token::new(tokens::TEXT_SECONDARY),
                            )])
                        } else {
                            StyledLine::new(vec![Span::new(
                                line,
                                Token::new(tokens::COMPOSER_PLACEHOLDER),
                            )])
                        }
                    } else {
                        StyledLine::new(vec![Span::new(
                            line,
                            Token::new(tokens::COMPOSER_PLACEHOLDER),
                        )])
                    }
                })
                .collect()
        };
        let mut running_gap = 0usize;
        let mut composer_gap = 0usize;
        let mut input_styled: Vec<StyledLine> = if let Some(masked) = &self.masked {
            match &self.picker_style {
                Some(PickerStyle::Structured(_)) => {
                    masked_prompt_frame(masked, width, input_budget).lines
                }
                _ => {
                    let prompt_lines = wrap_line(&format!("{}_", masked.rendered()), width);
                    let budget = input_budget.saturating_sub(prompt_lines.len());
                    let hint = wrap_line("input hidden — Enter submit · Esc cancel", width);
                    let mut lines = legacy_prompt(prompt_lines);
                    styled::mark_trailing_caret(&mut lines);
                    lines.extend(legacy_menu(hint.into_iter().take(budget).collect(), false));
                    lines
                }
            }
        } else if let Some(picker) = &self.theme_picker {
            let prompt_lines = wrap_line(&format!("theme> {}_", picker.query()), width);
            let hint = wrap_line("↑↓ preview · Enter save · Esc cancel", width);
            let menu_budget = input_budget
                .saturating_sub(prompt_lines.len())
                .saturating_sub(hint.len());
            let mut menu_lines: Vec<String> = if picker.visible().is_empty() {
                vec!["(no matching themes)".to_string()]
            } else {
                picker
                    .visible_window(menu_budget)
                    .into_iter()
                    .map(|(name, selected)| format!("{} {name}", if selected { "›" } else { " " }))
                    .collect()
            };
            menu_lines.extend(hint);
            let mut lines = legacy_prompt(prompt_lines);
            styled::mark_trailing_caret(&mut lines);
            lines.extend(legacy_menu(menu_lines, true));
            lines
        } else if let Some(list) = (self.session_picker.as_ref().map(|picker| &picker.list))
            .or(self.prompt_search())
            .or(self.login_picker.as_ref().map(|picker| &picker.list))
            .or(self.mcp_picker.as_ref().map(mcp::McpPicker::list))
            .or(self.plugin_picker.as_ref().map(|picker| &picker.list))
        {
            let default_look = PickerPresentation::default();
            let look = match &self.picker_style {
                Some(PickerStyle::Structured(look)) => look,
                _ => &default_look,
            };
            let own = self
                .plugin_picker
                .as_ref()
                .and_then(|picker| picker.style());
            let restyled = own.and_then(|style| look.clone().restyled(style).ok());
            list.styled_frame(width, input_budget, restyled.as_ref().unwrap_or(look))
        } else if let Some(picker) = &self.picker {
            match &self.picker_style {
                Some(PickerStyle::Structured(presentation)) => picker
                    .styled_frame(width, input_budget, presentation)
                    .lines(),
                Some(PickerStyle::Legacy(lines)) if !lines.is_empty() => lines.clone(),
                _ => {
                    let prompt_lines = wrap_line(&format!("models> {}_", picker.query()), width);
                    let hint = wrap_line(
                        "Enter/Ctrl+S save default · Ctrl+P cycle · Esc close",
                        width,
                    );
                    let menu_budget = input_budget
                        .saturating_sub(prompt_lines.len())
                        .saturating_sub(hint.len());
                    let mut menu_lines = picker.lines(width, menu_budget);
                    menu_lines.extend(hint);
                    let mut lines = legacy_prompt(prompt_lines);
                    styled::mark_trailing_caret(&mut lines);
                    lines.extend(legacy_menu(menu_lines, false));
                    lines
                }
            }
        } else {
            // The default composer is structured too, so it takes the same gap
            // above the transcript as a plugin composer.
            let default_presentation = native::default_composer_presentation(width);
            let structured = match &self.composer_style {
                Some(ComposerStyle::Structured(presentation)) => Some(presentation),
                _ if self.replacement.is_some() => Some(&default_presentation),
                Some(ComposerStyle::Legacy(lines)) if !lines.is_empty() => None,
                _ if self.collecting.is_none() => Some(&default_presentation),
                _ => None,
            };
            // Another session on screen has a composer of its own colour.
            let theirs = (structured.zip(self.shown.as_ref()))
                .map(|(look, shown)| look.for_another_session(shown));
            // "Again to exit" takes the placeholder's place, so nothing moves.
            let quitting = self.quit_hint().and_then(|hint| {
                let look = theirs.as_ref().or(structured)?;
                Some(ComposerPresentation {
                    placeholder: hint.to_string(),
                    ..look.clone()
                })
            });
            match quitting.as_ref().or(theirs.as_ref()).or(structured) {
                Some(presentation) => {
                    let transcript_gap = self.transcript_style.gap;
                    let replacement = self.replacement.as_ref();
                    let configured_gap =
                        if presentation.gap_above_from_transcript || replacement.is_some() {
                            transcript_gap
                        } else {
                            presentation.gap_above
                        }
                        .min(input_budget.saturating_sub(1));
                    let mut gap = 0usize;
                    if !self.has_visible_transcript() {
                        // Nothing to separate the composer from.
                    } else if views.is_empty() {
                        // Blank rows the live content already ends with (a
                        // prose stage's paragraph spacing) count toward the gap.
                        let trailing = live_blocks
                            .iter()
                            .rev()
                            .take_while(|line| is_unpainted_blank(line))
                            .count();
                        gap = configured_gap.saturating_sub(trailing);
                    } else {
                        // An idle activity widget draws one blank row, and that
                        // row is the gap. A running one draws its line in the
                        // same row, directly under the agent's newest output, so
                        // a turn ends without moving the composer. Only a prompt
                        // with no output yet keeps a gap above the line.
                        let leading = views
                            .iter()
                            .take_while(|line| is_unpainted_blank(line))
                            .count();
                        let missing = configured_gap.saturating_sub(leading);
                        if self.active_turn.is_none() {
                            gap = missing;
                        } else {
                            let awaiting_output = match newest {
                                Some(kind) => kind == BlockKind::User,
                                None => self.printed_here() > 0,
                            };
                            if awaiting_output {
                                running_gap = missing;
                            }
                        }
                    }
                    composer_gap = gap;
                    let mut lines = vec![StyledLine::default(); gap];
                    let room = input_budget.saturating_sub(gap);
                    let editor = |look: &ComposerPresentation, taken: usize| {
                        let room = room.saturating_sub(taken).max(1);
                        self.composer.styled_frame(width, room, look).lines()
                    };
                    match replacement {
                        None => lines.extend(editor(presentation, 0)),
                        Some((rows, input)) => {
                            let after = input.as_ref().map_or(0, |input| input.after);
                            let (before, rest) = rows.split_at(after.min(rows.len()));
                            lines.extend(before.iter().cloned());
                            if let Some(input) = input {
                                lines.extend(editor(&input.look, rows.len()));
                            }
                            lines.extend(rest.iter().cloned());
                            lines.extend(self.quit_hint_rows());
                        }
                    }
                    lines
                }
                None => match &self.composer_style {
                    Some(ComposerStyle::Legacy(lines)) if !lines.is_empty() => {
                        let mut lines = lines.clone();
                        lines.extend(self.quit_hint_rows());
                        lines
                    }
                    _ => {
                        let look = self.argument_look();
                        let room = input_budget.max(1);
                        let frame = self.composer.styled_frame(width, room, &look);
                        let mut lines = frame.lines();
                        let menu_budget = input_budget.saturating_sub(lines.len());
                        let menu_lines = self.menu_lines(width, menu_budget);
                        lines.extend(legacy_menu(menu_lines, false));
                        lines
                    }
                },
            }
        };
        if self.masked.is_none()
            && self.theme_picker.is_none()
            && self.session_picker.is_none()
            && self.mcp_picker.is_none()
            && self.plugin_picker.is_none()
            && self.prompt_search.is_none()
            && self.picker.is_none()
            && self.replacement.is_none()
        {
            input_styled.extend(self.shell_hint_rows());
        }
        let mut lower: Vec<StyledLine> = Vec::new();
        lower.extend(live_blocks);
        lower.extend(std::iter::repeat_n(StyledLine::default(), running_gap));
        // Pointer rows count open tool rows first, then the views.
        let above_start = lower.len().saturating_sub(above_tools);
        lower.extend(views.iter().cloned());
        self.last_composer_rows
            .set(input_styled.len().saturating_sub(composer_gap));
        self.last_gap_rows.set(running_gap + composer_gap);
        lower.extend(input_styled);
        let mut dropped = 0;
        if lower.len() > height {
            let excess = lower.len() - height;
            dropped = excess.min(lower.len().saturating_sub(1));
            lower.drain(0..dropped);
        }
        self.last_above_start.set(
            (above_start >= dropped && !self.above_composer_styled.is_empty())
                .then(|| above_start - dropped),
        );
        lower
    }

    /// Structured live frame recomputed from the current core state.
    pub fn live_frame_styled(&self) -> Vec<StyledLine> {
        self.styled_live_frame()
    }

    pub fn live_frame(&self) -> Vec<String> {
        to_plain_lines(&self.styled_live_frame())
    }

    /// Suggestion rows under the prompt while the composer menu
    /// is open; the selected row carries the cursor marker.
    /// At most `budget` wrapped lines are returned, windowed so
    /// the selected suggestion (its marker line included) is
    /// always visible.
    fn menu_lines(&self, width: usize, budget: usize) -> Vec<String> {
        let menu = self.composer.menu();
        if !menu.is_open() || budget == 0 {
            return Vec::new();
        }
        let mut groups: Vec<Vec<String>> = Vec::new();
        for (index, suggestion) in menu.suggestions.iter().enumerate() {
            let marker = if menu.selected == Some(index) {
                "▌"
            } else {
                " "
            };
            let mut text = format!("{marker} {}", suggestion.label);
            if let Some(detail) = &suggestion.detail {
                text.push_str(&format!(" — {detail}"));
            }
            groups.push(wrap_line(&text, width));
        }
        let total: usize = groups.iter().map(Vec::len).sum();
        if total <= budget {
            return groups.into_iter().flatten().collect();
        }
        let selected = menu
            .selected
            .unwrap_or(0)
            .min(groups.len().saturating_sub(1));
        let sel_start: usize = groups[..selected].iter().map(Vec::len).sum();
        let sel_len = groups[selected].len();
        let mut start = sel_start.min(total - budget);
        if sel_len <= budget && sel_start + sel_len > start + budget {
            start = sel_start + sel_len - budget;
        }
        groups
            .into_iter()
            .flatten()
            .skip(start)
            .take(budget)
            .collect()
    }

    /// The composer that asks for the argument of a command when the look
    /// has no composer of its own: the command's name, then what is typed.
    fn argument_look(&self) -> ComposerPresentation {
        let name = self.collecting.as_ref().map(|collecting| &collecting.name);
        ComposerPresentation {
            prompt: name.map(|name| format!("/{name}›")).unwrap_or_default(),
            placeholder: String::new(),
            border: false,
            menu_rows: 0,
            tokens: ComposerTokens {
                prompt: SemanticToken::ComposerPrompt,
                text: SemanticToken::ComposerPrompt,
                continuation: SemanticToken::ComposerPrompt,
                ..ComposerTokens::default()
            },
            ..ComposerPresentation::default()
        }
    }
}

/// Builtin commands that act on the open session, so they are refused while
/// another one is shown. The others only change the screen.
fn is_for_open_session(name: &str, provider_command: Option<ProviderCommand>) -> bool {
    provider_command.is_some()
        || matches!(
            name,
            "fork" | "compact" | "reload" | "resume" | "new" | "name" | "session"
        )
}

/// The free text after the command word, as typed: the separator
/// whitespace is dropped, while inner spacing and newlines are kept.
/// `original` is the submitted line with its leading `/`.
fn command_rest<'a>(original: &'a str, name: &str) -> &'a str {
    let body = original
        .trim_start()
        .strip_prefix('/')
        .unwrap_or_default()
        .trim_start();
    body.get(name.len()..).unwrap_or_default().trim_start()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::Preview;
    use crate::contracts::{
        Call, CallActivity, CallState, ChildCallRecord, Entry, Fault, Outcome, Reply, Status,
    };
    use crate::terminal::frontend::clock::ManualClock;

    fn user(pos: Pos, text: &str) -> Record {
        Record {
            pos,
            entry: Entry::User(text.into()),
        }
    }

    fn assistant(pos: Pos, text: &str) -> Record {
        Record {
            pos,
            entry: Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,

                usage: None,
                metadata: None,
                text: text.to_string(),
                calls: Vec::new(),
            }),
        }
    }

    fn tool_record(pos: Pos) -> Record {
        let mut outcome = Outcome::new("c1", Status::Succeeded, "review complete");
        outcome.children = vec![
            ChildCallRecord::new("r1", "read", "c1", Status::Rejected),
            ChildCallRecord::new("r2", "edit", "c1", Status::Succeeded),
        ];
        Record {
            pos,
            entry: Entry::Tool(outcome),
        }
    }

    const TOOL_CHILD_LINES: [&str; 2] = ["   × read  denied", "   • edit"];

    fn idle_snapshot(through: Pos) -> Snapshot {
        Snapshot {
            ended_undelivered: None,
            session: Some("s1".to_string()),
            turn: None,
            phase: Phase::Idle,
            step: 0,
            attempt: 0,
            through,
            confirmed_through: through,
            pending_input: Vec::new(),
            partial_reply: String::new(),
            partial_thinking: String::new(),
            provisional_tool: None,
            calls: Vec::new(),
            effort: Default::default(),
        }
    }

    #[test]
    fn notify_text_keeps_the_level_the_caller_gives_and_notices_stay_bounded() {
        let mut core = TerminalCore::new(60, 12);
        // The wording never changes the level: "no name" is still information.
        let _ = core.notify_text(NoticeLevel::Info, "theme saved: no name");
        let _ = core.notify_text(NoticeLevel::Error, "saved as default");
        let levels: Vec<NoticeLevel> = core
            .replay_notices
            .iter()
            .map(|notice| notice.level)
            .collect();
        assert_eq!(levels, vec![NoticeLevel::Info, NoticeLevel::Error]);

        let noisy = format!("bell\u{7}\n{}", "x".repeat(NOTICE_MAX_CHARS + 50));
        let cleaned = clean_notice_text(&noisy);
        assert!(
            !cleaned.contains('\u{7}'),
            "control characters are replaced"
        );
        assert!(cleaned.starts_with("bell\n"), "{cleaned:?}");
        assert!(cleaned.chars().count() <= NOTICE_MAX_CHARS + 1, "bounded");
        assert!(cleaned.ends_with('…'), "truncation is visible");
    }

    /// The gutter is added to wrapped rows, so they must leave room for it:
    /// a long address has to survive whole.
    #[test]
    fn a_long_notice_keeps_every_character_beside_the_gutter() {
        let mut core = TerminalCore::new(40, 12);
        let address = "x".repeat(200);
        let rows = commits(&core.notify_text(NoticeLevel::Info, &address));
        assert!(rows.iter().all(|row| row.chars().count() <= 40), "{rows:?}");
        assert_eq!(rows.concat().matches('x').count(), 200, "{rows:?}");
    }

    /// A burst larger than the in-memory bounds is still saved and drawn:
    /// trimming waits for both.
    #[test]
    fn a_notice_burst_past_the_bounds_is_saved_and_drawn_before_it_is_trimmed() {
        for (count, chars) in [(REPLAY_NOTICE_LIMIT + 88, 10), (40, NOTICE_MAX_CHARS)] {
            let mut core = TerminalCore::new(60, 12);
            core.set_notifier_active(true);
            let mut drawn = Vec::new();
            for i in 0..count {
                for effect in core.notice(Notice {
                    text: format!("{i:04}{}", "x".repeat(chars - 4)),
                    level: NoticeLevel::Info,
                    owner: Some("test.burst".to_string()),
                    persist: true,
                }) {
                    match effect {
                        Effect::Notice(order) => drawn.push(order),
                        other => panic!("a notifier is active: {other:?}"),
                    }
                }
            }
            let saves = core.take_persist_queue();
            assert_eq!(saves.len(), count);
            for order in saves {
                assert!(core.saved_notice_payload(order).is_some(), "{order} lost");
                core.notice_saved(order);
            }
            for order in drawn {
                assert!(!core.commit_notice(order, None).is_empty(), "{order} lost");
            }
            assert!(core.replay_notices.len() <= REPLAY_NOTICE_LIMIT);
            assert!(!core.replay_truncated, "the session still has all of them");
        }
    }

    /// A persisted notice whose save fails stays for this run, and its owner
    /// gets a diagnostic. A saved one leaves the in-memory replay list.
    #[test]
    fn persisted_notice_save_failure_keeps_it_for_this_run_with_a_diagnostic() {
        let mut core = TerminalCore::new(60, 12);
        let effects = core.notice(Notice {
            text: "saved note".to_string(),
            level: NoticeLevel::Info,
            owner: Some("test.notes".to_string()),
            persist: true,
        });
        assert_eq!(commits(&effects).len(), 1, "shown at once");
        let orders = core.take_persist_queue();
        assert_eq!(orders.len(), 1);
        let payload = core.saved_notice_payload(orders[0]).expect("payload");
        assert_eq!(payload["text"], "saved note");
        assert_eq!(payload["owner"], "test.notes");
        core.notice_not_saved(orders[0], "no session is open");
        let diagnostics = commits(&core.take_notice_effects());
        assert!(
            diagnostics
                .iter()
                .any(|line| line.contains("test.notes: notice not saved, shown for this run only")),
            "{diagnostics:?}"
        );
        core.notice_saved(orders[0]);
        // Saved: it is marked, so replay does not draw it twice.
        assert!(
            core.recorded_notice(orders[0])
                .is_some_and(|record| record.saved)
        );
    }

    fn commits(effects: &[Effect]) -> Vec<String> {
        effects
            .iter()
            .flat_map(|effect| match effect {
                Effect::Commit(lines) => lines.clone(),
                _ => Vec::new(),
            })
            .collect()
    }

    fn pages(effects: &[Effect]) -> Vec<PageToken> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Page(token) => Some(token.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn keys_that_stop_or_quit_go_back_from_a_shown_session() {
        let shown = |turn| {
            let mut core = TerminalCore::new(60, 12);
            let _ = core.on_attached(idle_snapshot(0));
            core.show(Some(ShownAs {
                title: "helper".into(),
                ..ShownAs::default()
            }));
            let mut snapshot = idle_snapshot(0);
            snapshot.session = Some("other".into());
            snapshot.turn = turn;
            let _ = core.on_attached(snapshot);
            core
        };
        let ctrl_d = InputEvent::Key(KeyStroke::named("ctrl+d", None));
        for key in [InputEvent::Escape, InputEvent::InterruptKey, ctrl_d] {
            let mut core = shown(None);
            assert_eq!(core.on_input(key), [Effect::ShowMain]);
            assert!(!core.is_quit());
        }
        let mut core = shown(Some(3));
        assert_eq!(core.on_input(InputEvent::Escape), [Effect::ShowMain]);
        let stopped = core.on_input(InputEvent::InterruptKey);
        assert!(stopped.contains(&Effect::Interrupt(3)), "{stopped:?}");
    }

    #[test]
    fn notices_and_drafts_stay_with_their_session_while_another_is_shown() {
        let other = || Snapshot {
            session: Some("other".into()),
            ..idle_snapshot(0)
        };
        let of = |core: &TerminalCore, session: &Option<SessionId>| {
            let mine = |notice: &&ReplayNotice| &notice.session == session;
            core.replay_notices.iter().filter(mine).count()
        };
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let main = core.session.clone();
        let _ = core.notify_text(NoticeLevel::Info, "kept");
        let _ = core.on_input(InputEvent::Char('m'));
        core.show(Some(ShownAs {
            title: "helper".into(),
            ..ShownAs::default()
        }));
        let _ = core.on_attached(other());
        assert_eq!((core.draft(), of(&core, &main)), ("", 1));
        let _ = core.on_input(InputEvent::Char('h'));
        core.show(None);
        let _ = core.on_attached(idle_snapshot(0));
        assert_eq!((core.draft(), core.shown()), ("m", None));
        // Changing the open session keeps the draft and drops the notices.
        let _ = core.on_attached(other());
        assert_eq!((core.draft(), of(&core, &main)), ("m", 0));
    }

    #[test]
    fn attach_requests_initial_page_then_prints_once() {
        let mut core = TerminalCore::new(40, 10);
        let effects = core.on_attached(idle_snapshot(2));
        let requested = pages(&effects);
        assert_eq!(requested.len(), 1);
        assert_eq!(requested[0].cursor, 1);
        assert_eq!(requested[0].through, 2);
        let token = requested.into_iter().next().unwrap();
        let effects = core.on_page(
            token,
            Ok(Page {
                records: vec![user(1, "hello"), assistant(2, "hi there")],
                next: None,
            }),
        );
        assert_eq!(commits(&effects), vec!["", " hello", "", "", " hi there"]);
        assert_eq!(core.printed_through(&Some("s1".to_string())), 2);
    }

    #[test]
    fn live_accepted_during_initial_page_is_buffered_and_printed_once() {
        let mut core = TerminalCore::new(40, 10);
        let _ = core.on_attached(idle_snapshot(2));
        // Live record 3 arrives before the page for 1..=2 returns.
        let effects = core.on_live(LiveEvent::Accepted {
            turn: 1,
            record: user(3, "third"),
        });
        assert!(commits(&effects).is_empty());
        let token = PageToken {
            purpose: PagePurpose::CatchUp,
            session: Some("s1".to_string()),
            through: 2,
            cursor: 1,
        };
        let effects = core.on_page(
            token,
            Ok(Page {
                records: vec![user(1, "one"), user(2, "two")],
                next: None,
            }),
        );
        assert_eq!(
            commits(&effects),
            vec!["", " one", "", "", "", " two", "", "", "", " third", ""]
        );
        // A duplicate delivery of 3 (page/subscription overlap) is dropped.
        let effects = core.on_live(LiveEvent::Accepted {
            turn: 1,
            record: user(3, "third"),
        });
        assert!(commits(&effects).is_empty());
    }

    #[test]
    fn buffered_live_record_keeps_tracker_ownership_from_arrival() {
        let mut core = TerminalCore::new(40, 10);
        let effects = core.on_attached(idle_snapshot(1));
        let token = pages(&effects).into_iter().next().unwrap();
        core.set_tracker_active(true);
        let _ = core.on_live(LiveEvent::Accepted {
            turn: 1,
            record: Record {
                pos: 2,
                entry: Entry::Assistant(Reply {
                    thinking: String::new(),
                    sources: Vec::new(),
                    effort: None,
                    replay: None,
                    usage: None,
                    metadata: None,
                    text: "reply text".to_string(),
                    calls: vec![Call {
                        id: "c1".into(),
                        name: "read".into(),
                        args: "{}".into(),
                    }],
                }),
            },
        });

        // The tracker stops owning new events while the older page is still
        // in flight. The buffered record must retain its arrival ownership.
        core.set_tracker_active(false);
        let effects = core.on_page(
            token,
            Ok(Page {
                records: vec![user(1, "prompt")],
                next: None,
            }),
        );
        let output = commits(&effects).join("\n");
        assert!(output.contains("reply text"), "{output}");
        assert!(!output.contains("· read"), "{output}");
    }

    #[test]
    fn stable_blocks_commit_once_and_acceptance_finishes_once() {
        let mut core = TerminalCore::new(40, 12);
        let _ = core.on_attached(idle_snapshot(1));
        let token = PageToken {
            purpose: PagePurpose::CatchUp,
            session: Some("s1".to_string()),
            through: 1,
            cursor: 1,
        };
        let _ = core.on_page(
            token,
            Ok(Page {
                records: vec![user(1, "q")],
                next: None,
            }),
        );
        let preview = |text: &str| LiveEvent::Preview {
            turn: 7,
            step: 1,
            attempt: 1,
            preview: Preview::Text(text.to_string()).into(),
        };
        let e1 = core.on_live(preview("First block.\n\nSecond block is ope"));
        assert_eq!(commits(&e1), vec!["", " First block."]);
        let e2 = core.on_live(preview("First block.\n\nSecond block is open"));
        assert!(commits(&e2).is_empty(), "stable block must not reprint");
        let e3 = core.on_live(LiveEvent::Accepted {
            turn: 7,
            record: Record {
                pos: 2,
                entry: Entry::Assistant(Reply {
                    thinking: String::new(),
                    sources: Vec::new(),
                    effort: None,
                    replay: None,

                    usage: None,
                    metadata: None,
                    text: "First block.\n\nSecond block is open".to_string(),
                    calls: vec![Call {
                        id: "c1".into(),
                        name: "read".into(),
                        args: "{}".into(),
                    }],
                }),
            },
        });
        assert_eq!(
            commits(&e3),
            vec!["", " Second block is open", "", " · read"]
        );
        let e4 = core.on_live(LiveEvent::Completed {
            turn: 7,
            through: 2,
        });
        assert!(commits(&e4).is_empty(), "completion must not double-print");
        assert!(
            commits(&core.take_notice_effects()).is_empty(),
            "routine completion posts no notice"
        );
        assert!(
            !core.live_frame().iter().any(|line| line.trim() == "done"),
            "routine completion must not render a done marker"
        );
    }

    #[test]
    fn retry_marks_printed_output_but_live_indicator_only_before_printing() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        // Retry before anything printed: live indicator only.
        let effects = core.on_live(LiveEvent::Retrying {
            turn: 3,
            step: 1,
            attempt: 2,
            wait: None,
        });
        assert!(commits(&effects).is_empty());
        assert!(
            !core.live_frame().iter().any(|l| l.contains("retrying")),
            "the native look shows no retry progress row"
        );
        // Print a stable block, then retry: marker below it, fresh preview.
        let preview = |text: &str| LiveEvent::Preview {
            turn: 3,
            step: 1,
            attempt: 2,
            preview: Preview::Text(text.to_string()).into(),
        };
        let _ = core.on_live(preview("kept block\n\nopen tail"));
        let effects = core.on_live(LiveEvent::Retrying {
            turn: 3,
            step: 1,
            attempt: 3,
            wait: None,
        });
        // Gap row, then the notice.
        assert_eq!(commits(&effects).len(), 2);
        assert!(commits(&effects)[1].contains("discarded"));
        assert!(!core.live_frame().iter().any(|l| l.contains("open tail")));
    }

    #[test]
    fn failed_turn_discards_unprinted_preview_and_marks_printed() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_live(LiveEvent::Preview {
            turn: 4,
            step: 1,
            attempt: 1,
            preview: Preview::Text("printed\n\nunfinished tail".to_string()).into(),
        });
        let effects = core.on_live(LiveEvent::Failed {
            turn: 4,
            fault: Fault::Cancelled,
            undelivered: None,
        });
        let committed = commits(&effects);
        // The discarded-preview marker, then the turn-end notice.
        assert_eq!(committed.len(), 3, "{committed:?}");
        assert!(committed[1].contains("interrupted"));
        assert!(committed[2].contains("interrupted"));
        assert!(!core.live_frame().iter().any(|l| l.contains("unfinished")));
        // No working or activity tick remains.
        assert!(!core.wants_tick());
        // Interrupted handler (Phase 3B event) behaves the same way.
        let _ = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text("more\n\ntail".to_string()).into(),
        });
        let effects = core.on_interrupted(5, 9, None);
        assert!(
            commits(&effects)
                .iter()
                .any(|line| line.contains("interrupted"))
        );
        assert!(
            !core.live_frame().iter().any(|l| l.contains("interrupted")),
            "the interrupt is a committed notice, not a live row"
        );
    }

    #[test]
    fn resize_rewraps_only_live_and_keeps_source_tracking() {
        let mut core = TerminalCore::new(80, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let preview = |text: &str| LiveEvent::Preview {
            turn: 9,
            step: 1,
            attempt: 1,
            preview: Preview::Text(text.to_string()).into(),
        };
        let e = core.on_live(preview("stable\n\none two three four five six seven"));
        assert_eq!(commits(&e), vec![" stable"]);
        let effects = core.on_input(InputEvent::Resize {
            width: 12,
            height: 12,
        });
        assert!(commits(&effects).is_empty(), "resize never recommits");
        let frame = core.live_frame();
        assert!(
            frame
                .iter()
                .all(|l| l.chars().count() <= 12 || l.contains('▌'))
        );
        // The accepted suffix still prints exactly once after resize.
        let effects = core.on_live(LiveEvent::Accepted {
            turn: 9,
            record: assistant(1, "stable\n\none two three four five six seven"),
        });
        let committed = commits(&effects);
        assert!(!committed.is_empty());
        assert!(committed.iter().all(|l| !l.contains("stable")));
        assert!(committed.join(" ").contains("one two"));
    }

    #[test]
    fn start_and_completion_do_not_flash_routine_status() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        for c in "hello".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let effects = core.on_input(InputEvent::Enter);
        assert!(effects.contains(&Effect::Prompt("hello".into())));
        assert!(
            commits(&core.take_notice_effects()).is_empty(),
            "submission must not set a sending status"
        );
        assert!(
            !core
                .live_frame()
                .iter()
                .any(|line| line.contains("sending")),
            "submission must not flash a sending row"
        );
        let effects = core.on_control_reply(Ok(ControlReply::Started(7)));
        assert_eq!(core.active_turn, Some(7));
        assert!(
            commits(&core.take_notice_effects()).is_empty(),
            "turn start must not set a routine status"
        );
        assert!(
            !core
                .live_frame()
                .iter()
                .any(|line| line.contains("started")),
            "turn start must not render a started row"
        );
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::Live(_)))
        );
        let _ = core.on_live(LiveEvent::Preview {
            turn: 7,
            step: 1,
            attempt: 1,
            preview: Preview::Text("answer".to_string()).into(),
        });
        let effects = core.on_live(LiveEvent::Completed {
            turn: 7,
            through: 1,
        });
        assert!(
            commits(&core.take_notice_effects()).is_empty(),
            "completion must clear routine status"
        );
        assert!(
            !core.live_frame().iter().any(|line| line.trim() == "done"),
            "completion must not render a done marker"
        );
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::Live(_)))
        );
    }

    #[test]
    fn pending_input_and_calls_render_live_only() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let effects = core.on_pending_input(vec![PendingInput {
            id: 1,
            kind: PendingKind::FollowUp { held: false },
            text: "run the tests".to_string(),
            chips: Vec::new(),
        }]);
        assert!(commits(&effects).is_empty());
        assert!(
            core.live_frame()
                .iter()
                .any(|l| l.contains("1. run the tests"))
        );
        let effects = core.on_live(LiveEvent::Preview {
            turn: 2,
            step: 1,
            attempt: 1,
            preview: Preview::Tool(ToolPreview::new(
                "deploy",
                r#"{"path":"src/main.rs","password":"hunter2","token":"abc"#,
            ))
            .into(),
        });
        assert!(commits(&effects).is_empty());
        let live = core.live_frame().join("\n");
        assert!(
            live.contains(r#"deploy path="src/main.rs" password="hunter2""#),
            "{live}"
        );
        // The argument still arriving is left out.
        assert!(!live.contains("abc"), "{live}");
    }

    #[test]
    fn escape_stops_active_turn_and_keeps_draft() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        for c in "fix it".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let _ = core.on_input(InputEvent::Enter);
        let _ = core.on_control_reply(Ok(ControlReply::Started(7)));
        for c in "keep me".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let effects = core.on_input(InputEvent::Escape);
        assert!(effects.contains(&Effect::Interrupt(7)));
        assert!(!effects.contains(&Effect::Quit));
        assert_eq!(core.draft(), "keep me", "a stopped turn keeps the draft");
        core.on_control_reply(Ok(ControlReply::Stopping(7)));
        assert_eq!(
            core.draft(),
            "keep me",
            "and still does once it is confirmed"
        );
        assert!(!core.is_quit());
    }

    #[test]
    fn escape_closes_collecting_prompt_before_stopping_the_turn() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_input(InputEvent::Enter);
        let _ = core.on_control_reply(Ok(ControlReply::Started(8)));
        core.collecting = Some(Collecting {
            name: "name".to_string(),
            args: Vec::new(),
        });
        let effects = core.on_input(InputEvent::Escape);
        assert!(core.collecting.is_none());
        assert!(
            !effects.iter().any(|e| matches!(e, Effect::Interrupt(_))),
            "the first Escape only closes the prompt; the turn keeps running"
        );
        core.open_theme_picker(vec!["default".to_string()], "default");
        let effects = core.on_input(InputEvent::Escape);
        assert!(core.theme_picker.is_none());
        assert!(
            !effects.iter().any(|e| matches!(e, Effect::Interrupt(_))),
            "closing a picker does not stop the turn"
        );
        let effects = core.on_input(InputEvent::Escape);
        assert!(effects.contains(&Effect::Interrupt(8)));
    }

    #[test]
    fn escape_when_idle_clears_the_draft_and_never_quits() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        for c in "scrap".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let effects = core.on_input(InputEvent::Escape);
        assert_eq!(core.draft(), "");
        assert!(!effects.contains(&Effect::Quit));
        assert!(!effects.iter().any(|e| matches!(e, Effect::Interrupt(_))));
        let effects = core.on_input(InputEvent::Escape);
        assert!(effects.is_empty());
        assert!(!core.is_quit());
    }

    fn queued(kind: PendingKind, text: &str) -> PendingInput {
        PendingInput {
            id: 1,
            kind,
            text: text.to_string(),
            chips: Vec::new(),
        }
    }

    /// Steering the turn never delivered goes back into the composer ahead
    /// of what the user has typed since, and the cursor keeps its place.
    #[test]
    fn undelivered_steering_goes_before_the_draft_and_keeps_the_cursor() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_control_reply(Ok(ControlReply::Started(3)));
        core.composer.load_draft("keep it", 4);
        let effects = core.on_live(LiveEvent::Interrupted {
            turn: 3,
            through: 1,
            undelivered: Some(Undelivered::new(vec![
                "first".to_string(),
                "second\n  line".to_string(),
            ])),
        });
        assert_eq!(core.draft(), "first\nsecond\n  line\nkeep it");
        assert_eq!(
            core.composer.cursor(),
            4 + "first\nsecond\n  line".chars().count() + 1
        );
        assert!(effects.iter().any(|e| matches!(e, Effect::Live(_))));
    }

    /// A steering message the session refuses goes back in front of the text
    /// typed while the reply was in flight, and the cursor keeps its place.
    #[test]
    fn refused_submission_goes_before_text_typed_since() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_control_reply(Ok(ControlReply::Started(7)));
        for c in "fix this".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let effects = core.on_input(InputEvent::Enter);
        assert!(effects.contains(&Effect::Steer(7, "fix this".into())));
        for c in "next".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let _ = core.on_steer_reply(Err(Fault::StaleTurn));
        let notices = format!("{:?}", core.pending_notices);
        assert!(notices.contains(TOO_LATE), "{notices}");
        assert_eq!(core.draft(), "fix this\nnext");
        assert_eq!(core.composer.cursor(), "fix this\n".chars().count() + 4);
    }

    /// Ctrl+C can come just as the turn ends. That is no error, and what the
    /// user has sent or typed stays where it is.
    #[test]
    fn interrupting_a_turn_that_is_over_says_nothing() {
        for fault in [Fault::StaleTurn, Fault::Busy] {
            let mut core = TerminalCore::new(60, 12);
            let _ = core.on_attached(idle_snapshot(0));
            let _ = core.on_control_reply(Ok(ControlReply::Started(7)));
            for c in "next".chars() {
                let _ = core.on_input(InputEvent::Char(c));
            }
            let effects = core.on_input(InputEvent::InterruptKey);
            assert!(effects.contains(&Effect::Interrupt(7)));
            let effects = core.on_interrupt_reply(Err(fault));
            assert!(matches!(effects[..], [Effect::Live(_)]), "{effects:?}");
            assert!(core.take_notice_effects().is_empty());
            assert_eq!(core.draft(), "next");
        }
    }

    /// A save fault ends the session, so the unsent steering goes to the
    /// transcript (one block, line breaks kept) and not into the composer.
    #[test]
    fn save_fault_writes_unsent_steering_to_the_transcript_not_the_composer() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_control_reply(Ok(ControlReply::Started(8)));
        core.composer.load_draft("typed", 5);
        let effects = core.on_live(LiveEvent::Failed {
            turn: 8,
            fault: Fault::Save("disk full".to_string()),
            undelivered: Some(Undelivered::new(vec![
                "first".to_string(),
                "second\n  line".to_string(),
            ])),
        });
        assert_eq!(core.draft(), "typed");
        assert!(matches!(
            effects.last(),
            Some(Effect::Fatal(Fault::Save(_)))
        ));
        let block = effects
            .iter()
            .find_map(|effect| match effect {
                Effect::Commit(lines) if lines.iter().any(|l| l.contains("first")) => {
                    Some(lines.clone())
                }
                _ => None,
            })
            .expect("the unsent text is committed to the transcript");
        assert!(block[0].contains("Not sent:"), "{block:?}");
        // Each row keeps its text exactly: the transcript gutter is the only
        // addition, and the indentation of the second line survives.
        let body: Vec<&str> = block[1..]
            .iter()
            .map(|l| l.strip_prefix(' ').unwrap_or(l))
            .collect();
        assert_eq!(body, ["first", "second", "  line"]);
    }

    /// An attach snapshot restores the last ended turn's undelivered steering
    /// once: a reattach, or a late live event for the same turn, adds nothing.
    /// A different session is restored separately, and returning to the first
    /// session does not restore it again.
    #[test]
    fn attach_restores_undelivered_once_per_session_and_turn() {
        let mut core = TerminalCore::new(60, 12);
        let batch = Undelivered::new(vec!["first".to_string(), "second".to_string()]);
        let mut snapshot = idle_snapshot(0);
        snapshot.ended_undelivered = Some(batch.clone());
        let _ = core.on_attached(snapshot.clone());
        assert_eq!(core.draft(), "first\nsecond");
        let _ = core.on_attached(snapshot.clone());
        let _ = core.on_live(LiveEvent::Interrupted {
            turn: 5,
            through: 1,
            undelivered: Some(batch),
        });
        assert_eq!(core.draft(), "first\nsecond");

        let mut other = idle_snapshot(0);
        other.session = Some("s2".to_string());
        other.ended_undelivered = Some(Undelivered::new(vec!["other".to_string()]));
        let _ = core.on_attached(other);
        assert_eq!(core.draft(), "other\nfirst\nsecond");
        let _ = core.on_attached(snapshot);
        assert_eq!(core.draft(), "other\nfirst\nsecond");
    }

    /// Two different batches that end the same turn number of the same session
    /// (a reopened session counts from 1 again) are both restored. One batch
    /// seen twice, live and then in a snapshot, is restored once.
    #[test]
    fn distinct_batches_with_the_same_turn_are_each_restored_once() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_live(LiveEvent::Interrupted {
            turn: 1,
            through: 1,
            undelivered: Some(Undelivered::new(vec!["first".to_string()])),
        });
        assert_eq!(core.draft(), "first");
        let second = Undelivered::new(vec!["second".to_string()]);
        let _ = core.on_live(LiveEvent::Interrupted {
            turn: 1,
            through: 1,
            undelivered: Some(second.clone()),
        });
        assert_eq!(core.draft(), "second\nfirst");

        let mut snapshot = idle_snapshot(0);
        snapshot.ended_undelivered = Some(second);
        let _ = core.on_attached(snapshot);
        assert_eq!(core.draft(), "second\nfirst");
    }

    /// A failed turn restores its undelivered steering into an empty composer
    /// and the queue no longer shows it.
    #[test]
    fn failed_turn_restores_undelivered_steering_into_an_empty_composer() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_control_reply(Ok(ControlReply::Started(4)));
        let _ = core.on_live(LiveEvent::PendingInput {
            pending_input: vec![
                queued(PendingKind::Steering, "lost"),
                queued(PendingKind::FollowUp { held: true }, "held"),
            ],
        });
        let _ = core.on_live(LiveEvent::PendingInput {
            pending_input: vec![queued(PendingKind::FollowUp { held: true }, "held")],
        });
        let _ = core.on_live(LiveEvent::Failed {
            turn: 4,
            fault: Fault::Invalid("boom".to_string()),
            undelivered: Some(Undelivered::new(vec!["lost".to_string()])),
        });
        assert_eq!(core.draft(), "lost");
        assert_eq!(
            core.pending_input(),
            &[queued(PendingKind::FollowUp { held: true }, "held")]
        );
    }

    /// A log long enough to collapse into one placeholder.
    /// Paste `text` as a paste handler that collapses it would.
    fn collapse_paste(core: &mut TerminalCore, text: &str) {
        let lines = text.lines().count();
        let answer =
            serde_json::json!({ "label": "Pasted text", "detail": format!("{lines} lines") });
        core.composer_mut().paste_answered(text, &answer);
    }

    #[test]
    fn a_queued_command_keeps_the_chips_of_its_text() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        for c in "/followup see ".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let chip = serde_json::json!({ "label": "Image", "text": "/a.png", "keep_chip": true });
        core.composer_mut().paste_answered("path", &chip);
        let effects = core.on_input(InputEvent::Enter);
        let Some(Effect::FollowUp(message)) = effects.first() else {
            panic!("{effects:?}");
        };
        assert_eq!(message.text, "see /a.png");
        assert_eq!(message.shown(), "see [Image #1]");
    }

    fn pasted_log() -> String {
        (1..=500).map(|line| format!("log line {line}\n")).collect()
    }

    #[test]
    fn a_large_paste_stays_small_on_screen_and_is_sent_in_full() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        for c in "why? ".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        collapse_paste(&mut core, &pasted_log());
        let rows = core.live_frame();
        assert!(
            rows.iter()
                .any(|row| row.contains("why? [Pasted text #1, 500 lines]")),
            "{rows:?}"
        );
        assert!(!rows.iter().any(|row| row.contains("log line")), "{rows:?}");
        let effects = core.on_input(InputEvent::Enter);
        assert!(effects.contains(&Effect::Prompt(format!("why? {}", pasted_log()).into())));
        assert_eq!(core.draft(), "");
    }

    #[test]
    fn a_refused_prompt_comes_back_with_its_paste_collapsed() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        collapse_paste(&mut core, &pasted_log());
        let collapsed = core.draft().to_string();
        let _ = core.on_input(InputEvent::Enter);
        let _ = core.on_control_reply(Err(Fault::extension("test", "refused")));
        assert_eq!(core.draft(), collapsed);
        assert_eq!(core.composer().expanded_draft(), pasted_log());
    }

    #[test]
    fn a_shell_command_inside_a_large_paste_never_runs() {
        let pasted = format!("!echo hidden\n{}", pasted_log());
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        collapse_paste(&mut core, &pasted.clone());
        let effects = core.on_input(InputEvent::Enter);
        assert!(
            effects.contains(&Effect::Prompt(pasted.into())),
            "{effects:?}"
        );

        // With a `!` that is on screen, the paste is part of the command.
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_input(InputEvent::Char('!'));
        collapse_paste(&mut core, &pasted_log());
        let effects = core.on_input(InputEvent::Enter);
        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                Effect::RunShell(shell) if shell.command.contains("log line 500")
            )),
            "{effects:?}"
        );
    }

    #[test]
    fn a_paste_is_never_a_command_but_can_be_its_argument() {
        let command = format!("/help\n{}", pasted_log());
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        collapse_paste(&mut core, &command.clone());
        let effects = core.on_input(InputEvent::Enter);
        assert!(
            effects.contains(&Effect::Prompt(command.clone().into())),
            "{effects:?}"
        );

        for c in "/followup ".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        collapse_paste(&mut core, &pasted_log());
        let effects = core.on_input(InputEvent::Enter);
        // A command's text is trimmed, as when typed.
        let argument = pasted_log().trim_end().to_string();
        assert!(
            effects.contains(&Effect::FollowUp(argument.into())),
            "{effects:?}"
        );
    }

    /// `/remove-followup N` counts follow-ups only, as the queue numbers
    /// them, and the notice names the message removed.
    #[test]
    fn remove_followup_numbers_follow_ups_only_and_names_the_message() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_pending_input(vec![
            queued(PendingKind::Steering, "next step"),
            queued(PendingKind::FollowUp { held: false }, "first"),
            PendingInput {
                id: 13,
                ..queued(
                    PendingKind::FollowUp { held: false },
                    "second\n  with a long tail",
                )
            },
        ]);
        let rows = core.live_frame();
        assert!(rows.iter().any(|l| l.contains("↳ next step")), "{rows:?}");
        assert!(rows.iter().any(|l| l.contains("↳ 1. first")), "{rows:?}");
        assert!(rows.iter().any(|l| l.contains("↳ 2. second")), "{rows:?}");
        for c in "/remove-followup 2".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let effects = core.on_input(InputEvent::Enter);
        assert!(effects.contains(&Effect::RemoveFollowUp { number: 2, id: 13 }));
        let _ = core.on_removed_followup(2, Ok(vec!["second\n  with a long tail".to_string()]));
        let posted: Vec<String> = core.pending_notices.drain(..).map(|n| n.text).collect();
        assert_eq!(
            posted,
            vec!["removed follow-up 2: second with a long tail".to_string()]
        );
    }

    #[test]
    fn remove_followup_without_that_follow_up_warns_and_sends_nothing() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_pending_input(vec![queued(PendingKind::Steering, "only steering")]);
        for c in "/remove-followup 1".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let effects = core.on_input(InputEvent::Enter);
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::RemoveFollowUp { .. })),
            "steering is not a follow-up: {effects:?}"
        );
        let posted: Vec<String> = core.pending_notices.drain(..).map(|n| n.text).collect();
        assert_eq!(posted, vec!["no follow-up 1 to remove".to_string()]);
    }

    /// `/steer` and `/followup` send the text as typed after the command word.
    #[test]
    fn steer_and_followup_keep_inner_spacing_and_newlines() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_control_reply(Ok(ControlReply::Started(9)));
        core.composer.load_draft("/steer alpha  beta\n  gamma  ", 0);
        let effects = core.on_input(InputEvent::Enter);
        assert!(
            effects.contains(&Effect::Steer(9, "alpha  beta\n  gamma".into())),
            "{effects:?}"
        );
        core.composer
            .load_draft("/followup  first  line\n\tsecond ", 0);
        let effects = core.on_input(InputEvent::Enter);
        assert!(
            effects.contains(&Effect::FollowUp("first  line\n\tsecond".into())),
            "{effects:?}"
        );
    }

    #[test]
    fn composer_routes_prompt_steer_followup_interrupt_and_quit() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        for c in "fix it".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let effects = core.on_input(InputEvent::Enter);
        assert!(effects.contains(&Effect::Prompt("fix it".into())));
        assert_eq!(core.draft(), "");
        // Session rejects the turn: draft is retained.
        let effects = core.on_control_reply(Err(Fault::Busy));
        assert_eq!(core.draft(), "fix it");
        assert!(effects.iter().any(|e| matches!(e, Effect::Live(_))));
        // Resubmit the restored text and accept it; now Enter steers,
        // Alt+Enter follows up, Ctrl-C stops.
        let effects = core.on_input(InputEvent::Enter);
        assert!(effects.contains(&Effect::Prompt("fix it".into())));
        assert_eq!(core.draft(), "");
        let _ = core.on_control_reply(Ok(ControlReply::Started(11)));
        for c in "also this".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let effects = core.on_input(InputEvent::Enter);
        assert!(effects.contains(&Effect::Steer(11, "also this".into())));
        let _ = core.on_control_reply(Ok(ControlReply::Queued(11)));
        for c in "later".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let effects = core.on_input(InputEvent::FollowUpSubmit);
        assert!(effects.contains(&Effect::FollowUp("later".into())));
        let effects = core.on_input(InputEvent::InterruptKey);
        assert!(effects.contains(&Effect::Interrupt(11)));
        // Idle + empty draft: Ctrl-C quits on the second press; Escape does
        // nothing and never quits.
        let _ = core.on_live(LiveEvent::Completed {
            turn: 11,
            through: 3,
        });
        let effects = core.on_input(InputEvent::Escape);
        assert!(!effects.contains(&Effect::Quit));
        assert!(effects.is_empty());
        let effects = core.on_input(InputEvent::InterruptKey);
        assert!(!effects.contains(&Effect::Quit));
        let effects = core.on_input(InputEvent::InterruptKey);
        assert!(effects.contains(&Effect::Quit));
        assert!(core.is_quit());
    }

    #[test]
    fn commands_invoke_and_missing_args_collect_before_retry() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        for c in "/goal".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let effects = core.on_input(InputEvent::Enter);
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::Invoke { name, args } if name == "goal" && args.is_empty()
        )));
        assert!(
            !effects.iter().any(|e| matches!(e, Effect::Prompt(_))),
            "command path must not submit a prompt"
        );
        let _ = core.on_invoke_reply("goal", Ok(InvokeOutcome::MissingArgs));
        assert!(core.live_frame().iter().any(|l| l.contains("/goal›")));
        for c in "fix tests".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let effects = core.on_input(InputEvent::Enter);
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::Invoke { name, args } if name == "goal" && args == &vec!["fix tests".to_string()]
        )));
        // Follow-up queue management builtins.
        let _ = core.on_pending_input(vec![
            PendingInput {
                id: 1,
                kind: PendingKind::Steering,
                text: "steer".to_string(),
                chips: Vec::new(),
            },
            PendingInput {
                id: 1,
                kind: PendingKind::FollowUp { held: false },
                text: "first".to_string(),
                chips: Vec::new(),
            },
            PendingInput {
                id: 1,
                kind: PendingKind::FollowUp { held: false },
                text: "second".to_string(),
                chips: Vec::new(),
            },
        ]);
        for c in "/remove-followup 2".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let effects = core.on_input(InputEvent::Enter);
        assert!(effects.contains(&Effect::RemoveFollowUp { number: 2, id: 1 }));
    }

    #[test]
    fn provider_commands_dispatch_empty_and_nonempty_arguments() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));

        let effects = type_text(&mut core, "/models local query");
        assert!(effects.contains(&Effect::ProviderOverview {
            query: Some("local query".to_string()),
        }));
        let effects = type_text(&mut core, "/model");
        assert!(effects.contains(&Effect::ProviderOverview {
            query: Some(String::new()),
        }));
        let effects = type_text(&mut core, "/model openai:gpt-test");
        assert!(effects.contains(&Effect::ProviderModel {
            arguments: vec!["openai:gpt-test".to_string()],
        }));
        let effects = type_text(&mut core, "/login openai");
        assert!(effects.contains(&Effect::ProviderLogin {
            arguments: vec!["openai".to_string()],
        }));
        let effects = type_text(&mut core, "/logout openai");
        assert!(effects.contains(&Effect::ProviderLogout {
            arguments: vec!["openai".to_string()],
        }));
        let effects = type_text(&mut core, "/effort high");
        assert!(effects.contains(&Effect::Effort {
            arguments: vec!["high".to_string()],
        }));
    }

    #[test]
    fn provider_command_plugin_override_and_shown_session_restriction() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_definitions(Ok(vec![definition("model", CommandTarget::Session, 0)]));
        let effects = type_text(&mut core, "/model openai:gpt-test");
        assert!(effects.contains(&Effect::ProviderModel {
            arguments: vec!["openai:gpt-test".to_string()],
        }));

        let mut plugin_override = definition("model", CommandTarget::Session, 0);
        plugin_override.builtin = false;
        plugin_override.owner = "model-plugin".to_string();
        let _ = core.on_definitions(Ok(vec![plugin_override]));
        let effects = type_text(&mut core, "/model plugin-route");
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::Invoke { name, args }
                if name == "model" && args == &["plugin-route".to_string()]
        )));
        assert!(!effects.iter().any(|effect| matches!(
            effect,
            Effect::ProviderModel { .. } | Effect::ProviderOverview { .. }
        )));

        let _ = core.on_definitions(Ok(vec![definition("model", CommandTarget::Session, 0)]));
        core.show(Some(ShownAs {
            title: "helper".into(),
            ..ShownAs::default()
        }));
        let effects = type_text(&mut core, "/model");
        assert!(!effects.iter().any(|effect| matches!(
            effect,
            Effect::ProviderModel { .. } | Effect::ProviderOverview { .. }
        )));
        assert_eq!(core.draft(), "/model");
        let _ = core.take_draft();
        let effects = type_text(&mut core, "/model openai:gpt-test");
        assert!(!effects.iter().any(|effect| matches!(
            effect,
            Effect::ProviderModel { .. } | Effect::ProviderOverview { .. } | Effect::Invoke { .. }
        )));
        assert_eq!(core.draft(), "/model openai:gpt-test");
    }

    #[test]
    fn unknown_command_stays_on_the_registry_path() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let effects = type_text(&mut core, "/unknown arg");
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::Invoke { name, args }
                if name == "unknown" && args == &["arg".to_string()]
        )));
        assert!(!effects.iter().any(|effect| matches!(
            effect,
            Effect::ProviderModel { .. }
                | Effect::ProviderOverview { .. }
                | Effect::ProviderLogin { .. }
                | Effect::ProviderLogout { .. }
                | Effect::Effort { .. }
        )));
    }

    #[test]
    fn overflow_reattaches_and_session_switch_prints_boundary() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(1));
        let token = PageToken {
            purpose: PagePurpose::CatchUp,
            session: Some("s1".to_string()),
            through: 1,
            cursor: 1,
        };
        let _ = core.on_page(
            token,
            Ok(Page {
                records: vec![user(1, "in s1")],
                next: None,
            }),
        );
        let effects = core.on_live(LiveEvent::Overflow);
        assert_eq!(effects, vec![Effect::Attach]);
        // Re-attach same session: resume after last printed (1).
        let mut snap = idle_snapshot(3);
        snap.session = Some("s1".to_string());
        let effects = core.on_attached(snap);
        let requested = pages(&effects);
        assert_eq!(requested[0].cursor, 2);
        assert!(commits(&effects).is_empty());
        // Switch sessions: boundary committed, resume per-session.
        let mut snap2 = idle_snapshot(5);
        snap2.session = Some("s2".to_string());
        let effects = core.on_attached(snap2);
        assert!(
            commits(&effects)
                .iter()
                .any(|line| line.contains("session s2"))
        );
        let requested = pages(&effects);
        assert_eq!(requested[0].cursor, 1);
        assert_eq!(requested[0].session, Some("s2".to_string()));
        // Back to s1: resumes after its own last printed position.
        let effects = core.on_attached(idle_snapshot(1));
        let requested = pages(&effects);
        assert!(requested.is_empty(), "s1 already printed through bound");
    }

    #[test]
    fn resume_catchup_page_renders_persisted_children() {
        // After resume, history arrives through catch-up paging;
        // the commit must include the parent outcome's compact
        // child records (Decision 0038), not just its content.
        let mut core = TerminalCore::new(120, 12);
        let _ = core.on_attached(idle_snapshot(1));
        let token = PageToken {
            purpose: PagePurpose::CatchUp,
            session: Some("s1".to_string()),
            through: 1,
            cursor: 1,
        };
        let effects = core.on_page(
            token,
            Ok(Page {
                records: vec![tool_record(1)],
                next: None,
            }),
        );
        assert_eq!(
            commits(&effects),
            vec![
                " • tool",
                TOOL_CHILD_LINES[0],
                TOOL_CHILD_LINES[1],
                "   review complete",
            ]
        );
    }

    #[test]
    fn no_plugin_running_turn_shows_activity_and_queue_rows() {
        let mut core = TerminalCore::new(80, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_live(LiveEvent::Call {
            turn: 1,
            step: 1,
            attempt: 1,
            call: CallActivity {
                id: "c1".to_string(),
                name: "shell".to_string(),
                parent: None,
                state: CallState::Accepted,
                preview: None,
            },
        });
        let _ = core.on_live(LiveEvent::PendingInput {
            pending_input: vec![PendingInput {
                id: 1,
                kind: PendingKind::FollowUp { held: false },
                text: "after this".to_string(),
                chips: Vec::new(),
            }],
        });
        let frame = core.live_frame();
        assert!(
            frame.iter().any(|line| line.starts_with(" · ")),
            "activity row above the composer: {frame:?}"
        );
        assert!(
            frame.iter().any(|line| line == " ↳ 1. after this"),
            "queued message row: {frame:?}"
        );
        assert!(
            styled::plain_with_caret(&core.live_frame_styled())
                .iter()
                .any(|line| line.contains("‸Write a message")),
            "native composer placeholder: {frame:?}"
        );
    }

    #[test]
    fn live_parent_outcome_renders_child_records_in_frame() {
        let mut core = TerminalCore::new(120, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let mut outcome = Outcome::new("c1", Status::Succeeded, "review complete");
        outcome.children = vec![
            ChildCallRecord::new("r1", "read", "c1", Status::Rejected),
            ChildCallRecord::new("r2", "edit", "c1", Status::Succeeded),
        ];
        let effects = core.on_live(LiveEvent::Call {
            turn: 1,
            step: 1,
            attempt: 1,
            call: CallActivity {
                id: "c1".to_string(),
                name: "review".to_string(),
                parent: None,
                state: CallState::Settled(outcome),
                preview: None,
            },
        });
        assert!(commits(&effects).is_empty(), "live calls never commit");
        let frame = core.live_frame();
        assert!(
            frame.iter().any(|line| line == " • review")
                && frame.iter().any(|line| line == "   × read  denied")
                && frame.iter().any(|line| line == "   • edit"),
            "{frame:?}"
        );
    }

    fn definition(name: &str, target: CommandTarget, required_args: usize) -> CommandDefinition {
        CommandDefinition {
            name: name.to_string(),
            description: format!("{name} description"),
            target,
            owner: "test".to_string(),
            required_args,
            completions: Vec::new(),
            builtin: true,
        }
    }

    fn type_text(core: &mut TerminalCore, text: &str) -> Vec<Effect> {
        for c in text.chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        core.on_input(InputEvent::Enter)
    }

    #[test]
    fn credentials_never_reach_prompt_history() {
        let mut core = TerminalCore::new(60, 20);
        let _ = core.on_attached(idle_snapshot(0));
        type_text(&mut core, "a prompt");
        type_text(&mut core, "/logout openai");
        type_text(&mut core, "/login openai typed-after-the-command");
        let _ = core.on_provider_login(Ok(ProviderActionReply::Secret {
            prompt: "API key".to_string(),
        }));
        type_text(&mut core, "sk-masked-secret");
        assert!(core.masked_prompt().is_none(), "the secret was submitted");

        let _ = core.open_prompt_search();
        let frame = core.live_frame().join("\n");
        assert!(frame.contains("a prompt"), "{frame}");
        assert!(
            !frame.contains("secret") && !frame.contains("log"),
            "{frame}"
        );
        let _ = core.on_input(InputEvent::Escape);
        for _ in 0..3 {
            let _ = core.on_input(InputEvent::Up);
            assert_eq!(core.draft(), "a prompt");
        }
    }

    #[test]
    fn definitions_route_by_target_and_shadow_local_shortcuts() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let effects = core.on_definitions(Ok(vec![
            definition("view", CommandTarget::Frontend, 0),
            definition("goal", CommandTarget::Session, 1),
            definition("editor", CommandTarget::Session, 0),
        ]));
        assert!(effects.iter().any(|e| matches!(e, Effect::Live(_))));
        // Frontend target: UiCommand with the submitted draft.
        let effects = type_text(&mut core, "/view");
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::UiCommand { name, draft, .. } if name == "view" && draft == "/view"
        )));
        // Session target with a missing required argument collects
        // locally instead of invoking.
        let effects = type_text(&mut core, "/goal");
        assert!(!effects.iter().any(|e| matches!(e, Effect::Invoke { .. })));
        assert!(core.live_frame().iter().any(|l| l.contains("/goal›")));
        let effects = type_text(&mut core, "fix tests");
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::Invoke { name, args } if name == "goal" && args == &["fix tests".to_string()]
        )));
        // A registered "editor" shadows the local /editor shortcut.
        let effects = type_text(&mut core, "/editor");
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::Invoke { name, .. } if name == "editor"
        )));
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::OpenExternalEditor))
        );
        // /commands lists the selected registrations.
        let effects = type_text(&mut core, "/commands");
        let listed = commits(&effects).join("\n");
        assert!(listed.contains("/goal"), "listing: {listed}");
        assert!(listed.contains("/view"));
    }

    #[test]
    fn ui_reply_replaces_draft_on_success_and_restores_on_error() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_definitions(Ok(vec![definition("view", CommandTarget::Frontend, 0)]));
        let _ = type_text(&mut core, "/view");
        let _ = core.on_ui_reply("view", Ok(Some("replacement".to_string())));
        assert_eq!(core.draft(), "replacement");
        let _ = type_text(&mut core, "");
        // Error path: the submitted text comes back.
        let _ = core.on_input(InputEvent::Paste("/view".to_string()));
        let _ = core.on_input(InputEvent::Enter);
        let _ = core.on_ui_reply("view", Err(Fault::Invalid("nope".to_string())));
        assert_eq!(core.draft(), "/view");
    }

    #[test]
    fn tab_completes_command_names_then_cycles() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_definitions(Ok(vec![
            definition("goal", CommandTarget::Session, 1),
            definition("greet", CommandTarget::Session, 0),
        ]));
        let _ = core.on_input(InputEvent::Paste("/g".to_string()));
        let _ = core.on_input(InputEvent::Tab);
        assert_eq!(core.draft(), "/goal");
        let _ = core.on_input(InputEvent::Tab);
        assert_eq!(core.draft(), "/greet");
        // An edit ends the cycle but completion still works from scratch.
        let _ = core.on_input(InputEvent::Char('x'));
        let _ = core.on_input(InputEvent::Tab);
        assert_eq!(core.draft(), "/greetx");
    }

    #[test]
    fn tab_after_command_name_requests_argument_completions() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_definitions(Ok(vec![definition("goal", CommandTarget::Session, 1)]));
        let _ = core.on_input(InputEvent::Paste("/goal fi".to_string()));
        let effects = core.on_input(InputEvent::Tab);
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::CompleteArgument { name, prefix, preceding }
                if name == "goal" && prefix == "fi" && preceding.is_empty()
        )));
        let _ = core.on_completions(Ok(vec!["fix".to_string(), "file".to_string()]));
        assert_eq!(core.draft(), "/goal fix");
        let _ = core.on_input(InputEvent::Tab);
        assert_eq!(core.draft(), "/goal file");
    }

    #[test]
    fn stale_argument_completion_does_not_replace_the_current_draft() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_definitions(Ok(vec![definition("goal", CommandTarget::Session, 1)]));
        let _ = core.on_input(InputEvent::Paste("/goal fi".to_string()));
        let _ = core.on_input(InputEvent::Tab);
        let _ = core.submit_composer(false);
        let _ = core.on_input(InputEvent::Paste("new draft".to_string()));

        let _ = core.on_completions(Ok(vec!["fix".to_string()]));

        assert_eq!(core.draft(), "new draft");
    }

    #[test]
    fn reattach_keeps_a_newer_same_attempt_preview_than_the_snapshot() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text("first\n\nnewer tail".to_string()).into(),
        });

        let mut snapshot = idle_snapshot(0);
        snapshot.turn = Some(5);
        snapshot.phase = Phase::Executing;
        snapshot.step = 1;
        snapshot.attempt = 1;
        snapshot.partial_reply = "first\n\nold".to_string();
        let _ = core.on_attached(snapshot);

        assert_eq!(core.partial, "first\n\nnewer tail");
    }

    #[test]
    fn missing_args_resume_keeps_arguments_already_given() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = type_text(&mut core, "/goal one");
        let _ = core.on_invoke_reply("goal", Ok(InvokeOutcome::MissingArgs));
        let effects = type_text(&mut core, "two");
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::Invoke { name, args }
                if name == "goal" && args == &["one".to_string(), "two".to_string()]
        )));
    }

    #[test]
    fn pending_input_and_interrupted_live_events_update_core() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text("kept\n\nopen tail".to_string()).into(),
        });
        let effects = core.on_live(LiveEvent::PendingInput {
            pending_input: vec![
                PendingInput {
                    id: 1,
                    kind: PendingKind::Steering,
                    text: "steer this".to_string(),
                    chips: Vec::new(),
                },
                PendingInput {
                    id: 1,
                    kind: PendingKind::FollowUp { held: true },
                    text: "later".to_string(),
                    chips: Vec::new(),
                },
            ],
        });
        assert!(core.live_frame().iter().any(|l| l.contains("steer this")));
        assert!(effects.iter().any(|e| matches!(e, Effect::Live(_))));
        let effects = core.on_live(LiveEvent::Interrupted {
            turn: 5,
            through: 1,
            undelivered: None,
        });
        // Printed stable block is marked; the open tail is discarded.
        assert!(commits(&effects).iter().any(|l| l.contains("interrupted")));
        assert!(!core.live_frame().iter().any(|l| l.contains("open tail")));
        assert!(core.live_frame().iter().any(|l| l.contains("later")));
    }

    #[test]
    fn short_preview_accepted_prints_once_and_completion_is_silent() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let effects = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text("short".to_string()).into(),
        });
        assert!(commits(&effects).is_empty(), "no stable block yet");
        let effects = core.on_live(LiveEvent::Accepted {
            turn: 5,
            record: assistant(1, "short"),
        });
        assert_eq!(
            commits(&effects),
            vec![" short"],
            "accepted reply prints in full exactly once"
        );
        let effects = core.on_live(LiveEvent::Completed {
            turn: 5,
            through: 1,
        });
        assert!(
            commits(&effects).is_empty(),
            "completion must not reprint the tail"
        );
        assert!(!core.live_frame().iter().any(|l| l.contains("short")));
    }

    #[test]
    fn stale_preview_key_does_not_truncate_next_reply_in_same_turn() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text("first block\n\nopen".to_string()).into(),
        });
        let effects = core.on_live(LiveEvent::Accepted {
            turn: 5,
            record: assistant(1, "first block\n\nopen"),
        });
        assert_eq!(
            commits(&effects),
            vec!["", " open"],
            "only the unprinted suffix"
        );
        // A fresh preview in the same turn starts a new attempt.
        let _ = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 2,
            attempt: 1,
            preview: Preview::Text("second reply".to_string()).into(),
        });
        let effects = core.on_live(LiveEvent::Accepted {
            turn: 5,
            record: assistant(2, "second reply"),
        });
        assert_eq!(
            commits(&effects),
            vec![" second reply"],
            "second reply is not sliced by the first attempt's offset"
        );
    }

    #[test]
    fn held_catchup_preview_waits_and_completed_does_not_invalidate_page() {
        let mut core = TerminalCore::new(60, 12);
        let effects = core.on_attached(idle_snapshot(2));
        let token = pages(&effects).into_iter().next().unwrap();
        let mut printed = Vec::new();
        let effects = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text("block one\n\nblock two\n\n".to_string()).into(),
        });
        printed.extend(commits(&effects));
        assert!(
            printed.is_empty(),
            "preview must not commit ahead of history"
        );
        let effects = core.on_live(LiveEvent::Completed {
            turn: 5,
            through: 3,
        });
        printed.extend(commits(&effects));
        assert!(printed.is_empty());
        // The in-flight page (through = 2) is still valid even though
        // the live bound advanced to 3.
        let effects = core.on_page(
            token,
            Ok(Page {
                records: vec![user(1, "q"), assistant(2, "hist")],
                next: None,
            }),
        );
        printed.extend(commits(&effects));
        assert_eq!(printed, vec!["", " q", "", "", " hist"]);
        let effects = core.on_live(LiveEvent::Accepted {
            turn: 5,
            record: assistant(3, "block one\n\nblock two\n\n"),
        });
        printed.extend(commits(&effects));
        assert_eq!(
            printed
                .iter()
                .filter(|line| line.trim() == "block one")
                .count(),
            1,
            "accepted preview text prints once, after history: {printed:?}"
        );
        assert!(printed.iter().any(|line| line.trim() == "block two"));
    }

    #[test]
    fn a_started_turn_can_be_interrupted_and_keeps_the_sent_prompt_held() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        for ch in "go".chars() {
            let _ = core.on_input(InputEvent::Char(ch));
        }
        let _ = core.on_input(InputEvent::Enter);
        let effects = core.on_live(LiveEvent::Started {
            turn: 4,
            cause: crate::contracts::TurnCause::Prompt,
        });
        // The prompt is not printed yet, so this draws nothing.
        assert!(effects.is_empty(), "{effects:?}");
        assert!(core.prompt_in_flight());
        assert_eq!(core.active_turn(), Some(4));
    }

    #[test]
    fn idle_extension_accepted_turn_zero_does_not_stick_active() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let effects = core.on_live(LiveEvent::Accepted {
            turn: 0,
            record: Record {
                pos: 1,
                entry: Entry::Extension(crate::contracts::ExtensionEntry {
                    owner: "ext".to_string(),
                    kind: "note".to_string(),
                    payload: serde_json::Value::Null,
                }),
            },
        });
        assert!(
            commits(&effects).is_empty(),
            "extension entry prints no row"
        );
        // Idle Ctrl-C quits on the second press; an active turn would emit
        // Interrupt instead.
        let _ = core.on_input(InputEvent::InterruptKey);
        let effects = core.on_input(InputEvent::InterruptKey);
        assert!(
            effects.iter().any(|e| matches!(e, Effect::Quit)),
            "turn 0 must not mark the core active: {effects:?}"
        );
        assert!(!effects.iter().any(|e| matches!(e, Effect::Interrupt(_))));
    }

    #[test]
    fn save_failure_is_fatal_effect() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text("partial".to_string()).into(),
        });
        let effects = core.on_live(LiveEvent::Failed {
            turn: 5,
            fault: Fault::Save("disk full".to_string()),
            undelivered: None,
        });
        assert!(effects.iter().any(|e| matches!(e, Effect::Live(_))));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::Fatal(Fault::Save(_)))),
            "a save failure must exit the terminal erroring: {effects:?}"
        );
    }

    #[test]
    fn builtin_commands_post_only_the_notice_they_own() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let posted = |core: &mut TerminalCore| -> Vec<String> {
            core.pending_notices.drain(..).map(|n| n.text).collect()
        };
        // Succeeding without a message of their own: nothing.
        let _ = core.on_invoke_reply("fork", Ok(InvokeOutcome::Handled));
        let _ = core.on_ui_reply("theme", Ok(None));
        let _ = core.on_ui_reply("editor", Ok(Some("draft".to_string())));
        assert!(posted(&mut core).is_empty());
        // Built-ins whose success is otherwise silent say so once.
        let _ = core.on_invoke_reply("reload", Ok(InvokeOutcome::Handled));
        let _ = core.on_invoke_reply("compact", Ok(InvokeOutcome::Handled));
        assert_eq!(posted(&mut core), vec!["reloaded", "history compacted"]);
        // Errors still post.
        let _ = core.on_ui_reply("theme", Err(Fault::Invalid("nope".to_string())));
        assert_eq!(posted(&mut core).len(), 1);
    }

    #[test]
    fn a_message_that_starts_with_a_path_is_sent() {
        for (draft, sent) in [
            ("/Users/me/my\\ shot.png what is this", true),
            ("/tmp/a.png", true),
            ("/nonsense and more", false),
        ] {
            let mut core = TerminalCore::new(60, 12);
            let _ = core.on_attached(idle_snapshot(0));
            core.set_draft(draft);
            let effects = core.on_input(InputEvent::Enter);
            let prompt = effects
                .iter()
                .any(|effect| matches!(effect, Effect::Prompt(text) if text == draft));
            assert_eq!(prompt, sent, "{draft}: {effects:?}");
        }
    }

    #[test]
    fn reload_and_fork_handled_reattach_but_unavailable_does_not() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let effects = core.on_invoke_reply("reload", Ok(InvokeOutcome::Handled));
        assert!(
            matches!(effects.first(), Some(Effect::Attach)),
            "handled reload reattaches first: {effects:?}"
        );
        let effects = core.on_invoke_reply("fork", Ok(InvokeOutcome::Unavailable));
        assert!(
            !effects.iter().any(|e| matches!(e, Effect::Attach)),
            "unavailable fork keeps the current attachment: {effects:?}"
        );
    }

    #[test]
    fn streamed_table_split_header_delimiter_widens_and_matches_accepted() {
        use crate::terminal::frontend::render::markdown::{MarkdownStyle, render};
        let mut core = TerminalCore::new(40, 14);
        let _ = core.on_attached(idle_snapshot(0));
        let mut committed: Vec<String> = Vec::new();
        // Header arrives; delimiter only partially. Prose commits,
        // the would-be table stays live as prose.
        let effects = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text("Result:\n\n| Name | Done |\n| ---".to_string()).into(),
        });
        committed.extend(commits(&effects));
        assert_eq!(committed, vec![" Result:"]);
        // Delimiter completes and rows widen both columns.
        let full = "Result:\n\n| Name | Done |\n|---|---|\n| a | yes |\n| longername | no longer |\n\nDone.\n\nopen";
        let effects = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text(
                "Result:\n\n| Name | Done |\n|---|---|\n| a | yes |\n| longername | no longer |"
                    .to_string(),
            )
            .into(),
        });
        committed.extend(commits(&effects));
        assert_eq!(committed, vec![" Result:"], "open table stays live");
        let frame = core.live_frame();
        assert!(frame.iter().any(|l| l.contains("longername")));
        assert!(frame.iter().any(|l| l.contains("no longer")));
        // Closing the table (blank line) commits it aligned, once.
        let effects = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text(full.to_string()).into(),
        });
        committed.extend(commits(&effects));
        let effects = core.on_live(LiveEvent::Accepted {
            turn: 5,
            record: assistant(1, full),
        });
        committed.extend(commits(&effects));
        let expected: Vec<String> = crate::terminal::frontend::styled::to_plain_lines(&render(
            full,
            40,
            &MarkdownStyle::default(),
        ))
        .into_iter()
        .map(|line| {
            if line.is_empty() {
                line
            } else {
                format!(" {line}")
            }
        })
        .collect();
        assert_eq!(
            committed, expected,
            "streamed commits match the accepted Markdown layout exactly once"
        );
        assert_eq!(
            committed.iter().filter(|l| l.trim() == "Result:").count(),
            1
        );
    }

    #[test]
    fn table_resize_before_close_rewraps_live_and_accepted_matches() {
        use crate::terminal::frontend::render::display_width;
        use crate::terminal::frontend::render::markdown::{MarkdownStyle, render};
        let mut core = TerminalCore::new(40, 14);
        let _ = core.on_attached(idle_snapshot(0));
        let mut committed: Vec<String> = Vec::new();
        let effects = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text("Intro\n\n| Name | Done |\n|---|---|\n| a | yes |".to_string())
                .into(),
        });
        committed.extend(commits(&effects));
        assert_eq!(committed, vec![" Intro"]);
        // Resize narrower before the table closes: no recommit,
        // live table rewraps to the new width.
        let effects = core.on_input(InputEvent::Resize {
            width: 20,
            height: 14,
        });
        assert!(commits(&effects).is_empty());
        let full = "Intro\n\n| Name | Done |\n|---|---|\n| a | yes |\n| longername | no |";
        let _ = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text(full.to_string()).into(),
        });
        let frame = core.live_frame();
        assert!(frame.iter().all(|l| display_width(l) <= 20));
        assert!(
            frame.iter().any(|l| l.contains("longernam")),
            "widened cell wraps inside its shrunk column: {frame:?}"
        );
        let effects = core.on_live(LiveEvent::Accepted {
            turn: 5,
            record: assistant(1, full),
        });
        committed.extend(commits(&effects));
        // Rust-drawn prose carries the default one-column gutter.
        let expected: Vec<String> = crate::terminal::frontend::styled::to_plain_lines(&render(
            full,
            20,
            &MarkdownStyle::default(),
        ))
        .into_iter()
        .map(|line| {
            if line.is_empty() {
                line
            } else {
                format!(" {line}")
            }
        })
        .collect();
        assert_eq!(committed, expected);
    }

    #[test]
    fn overflow_reattach_same_preview_after_stable_prefix_does_not_duplicate() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let mut committed: Vec<String> = Vec::new();
        let effects = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text("block one\n\nopen tail".to_string()).into(),
        });
        committed.extend(commits(&effects));
        assert_eq!(committed, vec![" block one"]);
        let effects = core.on_live(LiveEvent::Overflow);
        assert_eq!(effects, vec![Effect::Attach]);
        // Fresh snapshot mid-attempt with the actual 1-based
        // step/attempt key: same preview identity, so the stable
        // prefix already printed must not commit again.
        let mut snap = idle_snapshot(0);
        snap.turn = Some(5);
        snap.phase = Phase::Executing;
        snap.step = 1;
        snap.attempt = 1;
        snap.partial_reply = "block one\n\nopen tail".to_string();
        let effects = core.on_attached(snap);
        committed.extend(commits(&effects));
        assert_eq!(committed, vec![" block one"]);
        assert!(core.live_frame().iter().any(|l| l.contains("open tail")));
        // The attempt continues; only the new suffix ever commits.
        let effects = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text("block one\n\nopen tail more".to_string()).into(),
        });
        committed.extend(commits(&effects));
        let effects = core.on_live(LiveEvent::Accepted {
            turn: 5,
            record: assistant(1, "block one\n\nopen tail more"),
        });
        committed.extend(commits(&effects));
        assert_eq!(committed, vec![" block one", "", " open tail more"]);
    }

    #[test]
    fn overflow_reattach_after_retry_with_actual_key_does_not_duplicate() {
        // A failed attempt commits its stable block, a retry repeats
        // the text, and an overflow snapshot carrying the retry's
        // actual (turn, step, attempt) key preserves exactly the
        // retry's printed offset — identity is the key, so the
        // repeated text commits once per attempt, never twice for
        // the same attempt.
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let mut committed: Vec<String> = Vec::new();
        let effects = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text("hello\n\nworld".to_string()).into(),
        });
        committed.extend(commits(&effects));
        let effects = core.on_live(LiveEvent::Retrying {
            turn: 5,
            step: 1,
            attempt: 2,
            wait: None,
        });
        committed.extend(commits(&effects));
        let effects = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 2,
            preview: Preview::Text("hello\n\nworld again".to_string()).into(),
        });
        committed.extend(commits(&effects));
        assert_eq!(
            commits(&core.on_live(LiveEvent::Overflow)),
            Vec::<String>::new()
        );
        let mut snap = idle_snapshot(0);
        snap.turn = Some(5);
        snap.phase = Phase::Executing;
        snap.step = 1;
        snap.attempt = 2;
        snap.partial_reply = "hello\n\nworld again".to_string();
        let effects = core.on_attached(snap);
        committed.extend(commits(&effects));
        let effects = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 2,
            preview: Preview::Text("hello\n\nworld again more".to_string()).into(),
        });
        committed.extend(commits(&effects));
        let effects = core.on_live(LiveEvent::Accepted {
            turn: 5,
            record: assistant(1, "hello\n\nworld again more"),
        });
        committed.extend(commits(&effects));
        assert_eq!(
            committed,
            vec![
                " hello",
                "",
                " ⟳ attempt 1 discarded below this line; retrying",
                "",
                " hello",
                "",
                " world again more"
            ]
        );
    }

    #[test]
    fn overflow_reattach_with_stale_attempt_key_is_not_same_preview() {
        // Prefix compatibility is not identity: a snapshot still
        // reporting attempt 1 (empty-step/attempt style stubs and
        // repeated retry text both match any prefix) must not
        // preserve the tracked attempt-2 preview offset. Source
        // tracking restarts from the snapshot key.
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let mut committed: Vec<String> = Vec::new();
        let effects = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 2,
            preview: Preview::Text("same text\n\ntail two".to_string()).into(),
        });
        committed.extend(commits(&effects));
        assert_eq!(committed, vec![" same text"]);
        let mut snap = idle_snapshot(0);
        snap.turn = Some(5);
        snap.phase = Phase::Executing;
        snap.step = 1;
        snap.attempt = 1;
        snap.partial_reply = "same text\n\ntail".to_string();
        let effects = core.on_attached(snap);
        committed.extend(commits(&effects));
        // The attempt-2 preview arriving again restarts tracking
        // under its own key: its stable block commits for the new
        // tracked preview instead of being suppressed by the stale
        // attempt-1 snapshot.
        let effects = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 2,
            preview: Preview::Text("same text\n\ntail two".to_string()).into(),
        });
        committed.extend(commits(&effects));
        assert_eq!(committed, vec![" same text", " same text", " same text"]);
    }

    #[test]
    fn overflow_after_final_accepted_idle_snapshot_catchup_prints_only_suffix() {
        // Overflow lands after the final Accepted entered history
        // but before the consumer read it: the reattach snapshot is
        // idle, and catch-up history contains the accepted reply.
        // The already-printed stable prefix must not repeat; the
        // unrelated user record in between prints in full.
        let mut core = TerminalCore::new(60, 12);
        let effects = core.on_attached(idle_snapshot(1));
        let token = match &effects[0] {
            Effect::Page(token) => token.clone(),
            other => panic!("expected catch-up page, got {other:?}"),
        };
        let effects = core.on_page(
            token,
            Ok(Page {
                records: vec![user(1, "question")],
                next: None,
            }),
        );
        let mut committed = commits(&effects);
        assert_eq!(committed, vec!["", " question", ""]);
        let effects = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text("final answer\n\nopen tail".to_string()).into(),
        });
        committed.extend(commits(&effects));
        assert_eq!(committed, vec!["", " question", "", "", " final answer"]);
        // Accepted entered history at pos 3 (an unrelated user
        // record at pos 2 came first) but was never read live.
        assert_eq!(
            commits(&core.on_live(LiveEvent::Overflow)),
            Vec::<String>::new()
        );
        let effects = core.on_attached(idle_snapshot(3));
        assert!(
            commits(&effects).is_empty(),
            "no duplicate on reattach: {effects:?}"
        );
        let token = match effects.iter().find_map(|effect| match effect {
            Effect::Page(token) => Some(token.clone()),
            _ => None,
        }) {
            Some(token) => token,
            None => panic!("expected catch-up page after idle reattach"),
        };
        let effects = core.on_page(
            token,
            Ok(Page {
                records: vec![
                    user(2, "another"),
                    assistant(3, "final answer\n\nopen tail"),
                ],
                next: None,
            }),
        );
        committed.extend(commits(&effects));
        assert_eq!(
            committed,
            vec![
                "",
                " question",
                "",
                "",
                " final answer",
                "",
                "",
                " another",
                "",
                "",
                " open tail"
            ]
        );
        // The retained prefix is spent: a later identical reply
        // prints in full.
        let effects = core.on_live(LiveEvent::Accepted {
            turn: 6,
            record: assistant(4, "final answer\n\nopen tail"),
        });
        committed.extend(commits(&effects));
        assert_eq!(
            committed,
            vec![
                "",
                " question",
                "",
                "",
                " final answer",
                "",
                "",
                " another",
                "",
                "",
                " open tail",
                " final answer",
                "",
                " open tail"
            ]
        );
    }

    #[test]
    fn retained_prefix_with_summary_rows_prints_only_streaming_suffix() {
        let mut core = TerminalCore::new(60, 12);
        let effects = core.on_attached(idle_snapshot(1));
        let token = match &effects[0] {
            Effect::Page(token) => token.clone(),
            other => panic!("expected catch-up page, got {other:?}"),
        };
        let effects = core.on_page(
            token,
            Ok(Page {
                records: vec![user(1, "question")],
                next: None,
            }),
        );
        let mut committed = commits(&effects);
        let effects = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text("final answer\n\nopen tail".to_string()).into(),
        });
        committed.extend(commits(&effects));
        assert_eq!(committed, vec!["", " question", "", "", " final answer"]);
        assert_eq!(
            commits(&core.on_live(LiveEvent::Overflow)),
            Vec::<String>::new()
        );
        let effects = core.on_attached(idle_snapshot(2));
        assert!(
            commits(&effects).is_empty(),
            "no duplicate on reattach: {effects:?}"
        );
        let token = pages(&effects)
            .into_iter()
            .next()
            .expect("catch-up page requested");
        let record = Record {
            pos: 2,
            entry: Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,

                usage: None,
                metadata: None,
                text: "final answer\n\nopen tail".to_string(),
                calls: vec![Call {
                    id: "c1".to_string(),
                    name: "read".to_string(),
                    args: "a.rs".to_string(),
                }],
            }),
        };
        let full_summary = styled::from_plain_lines(&[
            "final answer".to_string(),
            String::new(),
            "open tail".to_string(),
        ]);
        let effects = core.on_page_styled(
            token,
            Ok(Page {
                records: vec![record],
                next: None,
            }),
            Some(vec![(2, full_summary)]),
            None,
        );
        let committed = commits(&effects);
        assert_eq!(committed, vec!["", " open tail"]);
        assert!(
            !committed
                .iter()
                .any(|line| line.contains("→") || line.contains("read")),
            "summary-owned calls are not repeated by the streaming suffix: {committed:?}"
        );
    }

    #[test]
    fn overflow_idle_snapshot_clears_stale_status() {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_live(LiveEvent::Retrying {
            turn: 5,
            step: 1,
            attempt: 2,
            wait: None,
        });
        let _ = core.on_live(LiveEvent::Overflow);
        let effects = core.on_attached(idle_snapshot(0));
        let live = effects.iter().rev().find_map(|effect| match effect {
            Effect::Live(lines) => Some(lines.clone()),
            _ => None,
        });
        let frame = live.unwrap_or_else(|| core.live_frame());
        assert!(
            !frame.iter().any(|line| line.contains("retrying")),
            "stale retrying status cleared on idle reattach: {frame:?}"
        );
    }

    #[test]
    fn retained_prefix_survives_snapshot_with_newer_live_preview() {
        // Overflow after turn 5's Accepted (unread); by reattach a
        // new turn 6 is streaming. Catch-up must suffix-print turn
        // 5's accepted reply via the retained prefix, print older
        // history in full, and keep turn 6's snapshot preview as
        // the live preview.
        let mut core = TerminalCore::new(60, 12);
        let effects = core.on_attached(idle_snapshot(1));
        let token = match &effects[0] {
            Effect::Page(token) => token.clone(),
            other => panic!("expected catch-up page, got {other:?}"),
        };
        let effects = core.on_page(
            token,
            Ok(Page {
                records: vec![user(1, "question")],
                next: None,
            }),
        );
        let mut committed = commits(&effects);
        let effects = core.on_live(LiveEvent::Preview {
            turn: 5,
            step: 1,
            attempt: 1,
            preview: Preview::Text("turn five\n\nopen tail".to_string()).into(),
        });
        committed.extend(commits(&effects));
        assert_eq!(committed, vec!["", " question", "", "", " turn five"]);
        let _ = core.on_live(LiveEvent::Overflow);
        let mut snap = idle_snapshot(3);
        snap.turn = Some(6);
        snap.phase = Phase::Executing;
        snap.step = 1;
        snap.attempt = 1;
        snap.partial_reply = "next preview".to_string();
        let effects = core.on_attached(snap);
        assert!(
            commits(&effects).is_empty(),
            "no duplicate on reattach: {effects:?}"
        );
        assert!(
            core.live_frame()
                .iter()
                .any(|line| line.contains("next preview")),
            "snapshot live preview adopted: {:?}",
            core.live_frame()
        );
        let token = match effects.iter().find_map(|effect| match effect {
            Effect::Page(token) => Some(token.clone()),
            _ => None,
        }) {
            Some(token) => token,
            None => panic!("expected catch-up page"),
        };
        let effects = core.on_page(
            token,
            Ok(Page {
                records: vec![assistant(2, "turn five\n\nopen tail"), user(3, "follow-up")],
                next: None,
            }),
        );
        committed.extend(commits(&effects));
        assert_eq!(
            committed,
            vec![
                "",
                " question",
                "",
                "",
                " turn five",
                "",
                " open tail",
                "",
                "",
                " follow-up",
                ""
            ]
        );
        assert!(
            core.live_frame()
                .iter()
                .any(|line| line.contains("next preview")),
            "turn 6 preview survives older history: {:?}",
            core.live_frame()
        );
        // Turn 6 completes against its own tracked preview, in full.
        let effects = core.on_live(LiveEvent::Accepted {
            turn: 6,
            record: assistant(4, "next preview done"),
        });
        committed.extend(commits(&effects));
        assert_eq!(
            committed.last().map(String::as_str),
            Some(" next preview done")
        );
    }

    #[test]
    fn large_menu_is_bounded_and_keeps_prompt_and_selection_visible() {
        use crate::terminal::frontend::composer::Suggestion;
        // Height 4: prompt + at most 3 menu rows can be visible.
        let mut core = TerminalCore::new(40, 4);
        core.composer_mut().load_draft("/", 1);
        let suggestions: Vec<Suggestion> = (0..20)
            .map(|index| Suggestion::new(format!("cmd{index}"), "test"))
            .collect();
        core.composer_mut().set_suggestions(suggestions, true);
        // Move the selection deep into the list.
        for _ in 0..15 {
            core.composer_mut().menu_next();
        }
        let frame = core.live_frame();
        assert!(frame.len() <= 4, "frame fits the height: {frame:?}");
        assert!(
            styled::plain_with_caret(&core.live_frame_styled())
                .iter()
                .any(|line| line == "/‸ "),
            "draft and cursor stay visible under a large menu: {frame:?}"
        );
        assert!(
            frame.iter().any(|line| line.starts_with("▌ cmd15")),
            "selected suggestion stays visible: {frame:?}"
        );
    }

    #[test]
    fn picker_escape_consumes_submitted_provider_command_and_preserves_unrelated_draft() {
        let overview = || ProviderOverview {
            typed: Vec::new(),
            entries: Vec::new(),
            default_model: None,
            preferred: Vec::new(),
            current_model: None,
        };
        // Dismissing a picker opened by `/models` consumes the submitted
        // command instead of restoring it into the composer.
        let mut core = TerminalCore::new(80, 24);
        let _ = core.on_attached(idle_snapshot(0));
        for c in "/models".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let effects = core.on_input(InputEvent::Enter);
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::ProviderOverview { query: Some(query) } if query.is_empty()
        )));
        let _ = core.on_provider_overview(Ok(overview()), Some(String::new()));
        assert!(core.provider_picker().is_some());
        let effects = core.on_input(InputEvent::Escape);
        assert!(core.provider_picker().is_none());
        assert!(core.draft().is_empty(), "submitted /models is not restored");
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::Live(_)))
        );

        // The same dismissal leaves an unrelated draft typed while the
        // overview request was in flight untouched.
        let mut core = TerminalCore::new(80, 24);
        let _ = core.on_attached(idle_snapshot(0));
        for c in "/model".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let effects = core.on_input(InputEvent::Enter);
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::ProviderOverview { query: Some(query) } if query.is_empty()
        )));
        for c in "keep this draft".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        assert_eq!(core.draft(), "keep this draft");
        let _ = core.on_provider_overview(Ok(overview()), Some(String::new()));
        assert!(core.provider_picker().is_some());
        let _ = core.on_input(InputEvent::Escape);
        assert!(core.provider_picker().is_none());
        assert_eq!(core.draft(), "keep this draft");
        // The submitted `/model` was consumed; a later provider error
        // must not restore it over or after the unrelated draft.
        for _ in 0..core.draft().chars().count() {
            let _ = core.on_input(InputEvent::Backspace);
        }
        assert!(core.draft().is_empty());
        let _ = core.on_provider_overview(
            Err(Fault::Invalid("offline".to_string())),
            Some(String::new()),
        );
        assert!(core.draft().is_empty(), "dismissed command is not restored");
    }

    #[test]
    fn transcript_boundary_tracks_preview_source_and_reattach() {
        let mut core = TerminalCore::new(80, 24);
        let effects = core.on_attached(idle_snapshot(0));
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::Live(_)))
        );
        let first = core.transcript_boundary();
        assert_eq!(first.session.as_deref(), Some("s1"));
        assert_eq!(first.through, 0);
        assert_eq!(first.preview, None);
        assert_eq!(first.committed_source_offset, 0);

        let _ = core.on_live(LiveEvent::Preview {
            turn: 11,
            step: 1,
            attempt: 1,
            preview: Preview::Text("ab".to_string()).into(),
        });
        let before = core.transcript_boundary();
        assert_eq!(before.preview, Some((11, 1, 1)));
        let _ = core.on_live(LiveEvent::Preview {
            turn: 11,
            step: 1,
            attempt: 1,
            preview: Preview::Text("cd".to_string()).into(),
        });
        let corrected = core.transcript_boundary();
        assert_eq!(corrected.preview, before.preview);
        assert_eq!(
            corrected.source_revision, before.source_revision,
            "tail-only preview edits do not invalidate a replacement"
        );
        let _ = core.on_live(LiveEvent::Preview {
            turn: 11,
            step: 1,
            attempt: 1,
            preview: Preview::Text("one\n\ntwo".to_string()).into(),
        });
        let committed = core.transcript_boundary();
        assert!(committed.committed_source_offset > 0);
        let _ = core.on_live(LiveEvent::Preview {
            turn: 11,
            step: 1,
            attempt: 1,
            preview: Preview::Text("ONE\n\ntwo".to_string()).into(),
        });
        let corrected_prefix = core.transcript_boundary();
        assert_eq!(
            corrected_prefix.committed_source_offset,
            committed.committed_source_offset
        );
        assert_ne!(
            corrected_prefix.source_revision, committed.source_revision,
            "same-length committed prefix corrections invalidate a replacement"
        );

        let accepted = Record {
            pos: 1,
            entry: Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,

                usage: None,
                metadata: None,
                text: "cd".to_string(),
                calls: Vec::new(),
            }),
        };
        let _ = core.on_live(LiveEvent::Accepted {
            turn: 11,
            record: accepted,
        });
        let printed = core.transcript_boundary();
        assert!(printed.through >= 1);
        let _ = core.on_attached(idle_snapshot(1));
        assert!(core.transcript_boundary().source_revision > printed.source_revision);
    }

    #[test]
    fn a_retry_wait_is_one_row_that_counts_down_and_goes() {
        let clock = Arc::new(ManualClock::new());
        let mut core = TerminalCore::new(80, 12);
        core.set_clock(clock.clone());
        core.on_attached(idle_snapshot(0));
        core.on_control_reply(Ok(ControlReply::Started(1)));
        let error = crate::contracts::ModelError {
            http_status: Some(529),
            ..crate::contracts::ModelError::new(crate::contracts::Stop::Transient)
                .with_provider("openai")
        };
        core.on_live(LiveEvent::Retrying {
            turn: 1,
            step: 1,
            attempt: 2,
            wait: Some(crate::contracts::RetryWait {
                attempt: 2,
                max_attempts: 5,
                delay: Duration::from_secs(8),
                error,
            }),
        });
        let row = |core: &TerminalCore| {
            core.live_frame()
                .into_iter()
                .filter(|line| line.contains("retrying in"))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            row(&core),
            [" openai overloaded · retrying in 8s · attempt 2 of 5 · Esc to stop"]
        );
        clock.advance(Duration::from_millis(6500));
        assert!(row(&core)[0].contains("retrying in 2s"), "{:?}", row(&core));
        clock.advance(Duration::from_millis(1500));
        assert!(row(&core).is_empty());
    }

    fn caret_rows(core: &TerminalCore) -> Vec<String> {
        styled::plain_with_caret(&core.live_frame_styled())
    }

    /// A look without a composer of its own asks for the argument in Mote's.
    #[test]
    fn the_argument_of_a_command_is_typed_after_its_name_with_the_cursor_there() {
        for style in [None, Some(ComposerStyle::Legacy(Vec::new()))] {
            let mut core = TerminalCore::new(40, 10);
            let _ = core.on_attached(idle_snapshot(0));
            let _ = core.on_definitions(Ok(vec![definition("goal", CommandTarget::Session, 1)]));
            core.set_composer_style(style);
            type_text(&mut core, "/goal");
            let rows = caret_rows(&core);
            assert!(rows.contains(&"/goal› ‸ ".to_string()), "{rows:?}");
            let _ = core.on_input(InputEvent::Char('a'));
            let _ = core.on_input(InputEvent::Char('b'));
            let _ = core.on_input(InputEvent::Left);
            let rows = caret_rows(&core);
            assert!(rows.contains(&"/goal› a‸b".to_string()), "{rows:?}");
        }
    }

    #[test]
    fn a_masked_prompt_has_the_cursor_after_its_dots() {
        let mut core = TerminalCore::new(60, 20);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_provider_login(Ok(ProviderActionReply::Secret {
            prompt: "API key".to_string(),
        }));
        let rows = caret_rows(&core);
        assert!(rows.contains(&"API key: ‸ ".to_string()), "{rows:?}");
        let _ = core.on_input(InputEvent::Char('k'));
        let rows = caret_rows(&core);
        assert!(rows.contains(&"API key: •‸ ".to_string()), "{rows:?}");
    }

    #[test]
    fn a_text_picker_has_the_cursor_after_its_query() {
        let mut core = TerminalCore::new(40, 10);
        core.open_theme_picker(vec!["default".to_string()], "default");
        assert!(
            caret_rows(&core).contains(&"theme> ‸ ".to_string()),
            "{:?}",
            caret_rows(&core)
        );
        let _ = core.on_input(InputEvent::Char('d'));
        assert!(
            caret_rows(&core).contains(&"theme> d‸ ".to_string()),
            "{:?}",
            caret_rows(&core)
        );
    }

    #[test]
    fn no_composer_asks_for_idle_ticks_and_a_legacy_one_has_no_cursor() {
        let clock = Arc::new(ManualClock::new());
        let mut core = TerminalCore::new(40, 10);
        core.set_clock(clock.clone());
        assert!(!core.wants_tick());
        assert!(
            caret_rows(&core)
                .iter()
                .any(|line| line.contains("‸Write a message…"))
        );

        core.set_composer_style(Some(ComposerStyle::Legacy(vec![StyledLine::new(vec![
            Span::new("legacy composer", Token::new(tokens::TEXT_PRIMARY)),
        ])])));
        clock.advance(Duration::from_millis(2_000));
        assert!(!core.wants_tick());
        assert!(core.on_input(InputEvent::Tick).is_empty());
        let rows = caret_rows(&core);
        assert!(rows.iter().any(|line| line.contains("legacy composer")));
        assert!(!rows.iter().any(|line| line.contains('‸')), "{rows:?}");
    }

    #[test]
    fn thinking_toggles_live_and_retries_without_changing_draft_queue_or_effort() {
        let mut core = TerminalCore::new(80, 20);
        core.on_attached(idle_snapshot(0));
        core.composer_mut().replace_edited("draft stays");
        core.composer_mut().set_cursor(3);
        let queue = vec![PendingInput {
            id: 1,
            kind: PendingKind::FollowUp { held: false },
            text: "later".into(),
            chips: Vec::new(),
        }];
        core.on_live(LiveEvent::PendingInput {
            pending_input: queue.clone(),
        });
        let effort = core.effort.clone();
        let preview = |thinking: &str, attempt| LiveEvent::Preview {
            turn: 1,
            step: 1,
            attempt,
            preview: PreviewState {
                text: "answer prefix\n\nanswer tail".into(),
                thinking: thinking.into(),
                tool: Some(ToolPreview::new("read", "{}")),
            },
        };
        assert!(
            commits(&core.on_live(preview("first thought", 1)))
                .iter()
                .any(|row| row.contains("answer prefix"))
        );
        assert!(
            core.on_live(preview("first thought updated", 1)).is_empty(),
            "a hidden update needs no frame"
        );
        let effects = core.on_input(InputEvent::Key(KeyStroke::named("ctrl+t", None)));
        assert!(matches!(effects[0], Effect::ReplayView));
        assert!(core.thinking_visible());
        assert!(!core.expanded());
        assert_eq!(core.composer().draft(), "draft stays");
        assert_eq!(core.composer().cursor(), 3);
        assert_eq!(core.pending_input(), queue);
        assert_eq!(core.effort, effort);
        core.on_transcript_replaced(None);
        let frame = core.live_frame().join("\n");
        assert!(
            frame.find("first thought updated").unwrap() < frame.find("answer prefix").unwrap(),
            "{frame}"
        );
        assert!(frame.contains("read"), "{frame}");
        core.on_input(InputEvent::Resize {
            width: 41,
            height: 20,
        });
        assert!(
            core.live_frame()
                .join("\n")
                .contains("first thought updated")
        );
        core.on_live(LiveEvent::Retrying {
            turn: 1,
            step: 1,
            attempt: 2,
            wait: None,
        });
        assert!(!core.live_frame().join("\n").contains("first thought"));
        core.on_live(preview("second thought", 2));
        core.on_live(LiveEvent::Interrupted {
            turn: 1,
            through: 0,
            undelivered: None,
        });
        assert!(!core.live_frame().join("\n").contains("second thought"));
        let mut shown = idle_snapshot(0);
        shown.session = Some("another session".into());
        shown.turn = Some(2);
        shown.step = 1;
        shown.attempt = 1;
        shown.partial_thinking = "shown-session thought".into();
        core.on_attached(shown);
        assert!(
            core.live_frame()
                .join("\n")
                .contains("shown-session thought")
        );
        core.toggle_thinking();
        assert!(
            !core
                .live_frame()
                .join("\n")
                .contains("shown-session thought")
        );
    }

    #[test]
    fn accepted_history_cannot_consume_the_thinking_preview_from_an_attach() {
        let mut core = TerminalCore::new(80, 20);
        core.toggle_thinking();
        let mut snapshot = idle_snapshot(2);
        snapshot.turn = Some(1);
        snapshot.step = 2;
        snapshot.attempt = 1;
        snapshot.partial_thinking = "working on the next step".into();
        let token = pages(&core.on_attached(snapshot)).pop().unwrap();
        let effects = core.on_page(
            token,
            Ok(Page {
                records: vec![user(1, "prompt"), assistant(2, "previous answer")],
                next: None,
            }),
        );
        assert!(
            commits(&effects)
                .iter()
                .any(|row| row.contains("previous answer"))
        );
        assert!(
            core.live_frame()
                .join("\n")
                .contains("working on the next step")
        );
    }

    #[test]
    fn shown_thinking_bounds_live_answer_but_late_summary_precedes_the_whole_accepted_answer() {
        let mut core = TerminalCore::new(80, 20);
        core.on_attached(idle_snapshot(0));
        core.toggle_thinking();
        let text = format!(
            "answer start\n\n{}answer end",
            "paragraph with a é\n\n".repeat(6000)
        );
        let effects = core.on_live(LiveEvent::Preview {
            turn: 1,
            step: 1,
            attempt: 1,
            preview: Preview::Text(text.clone()).into(),
        });
        assert!(commits(&effects).is_empty());
        assert!(core.markdown_live.len() <= core.height());
        assert!(core.live_frame().join("\n").contains("answer end"));
        let mut record = assistant(1, &text);
        let Entry::Assistant(reply) = &mut record.entry else {
            unreachable!()
        };
        reply.thinking = "late summary".into();
        let joined = commits(&core.on_live(LiveEvent::Accepted { turn: 1, record })).join("\n");
        assert!(joined.find("late summary").unwrap() < joined.find("answer start").unwrap());
        assert!(joined.contains("answer end"));
        assert_eq!(joined.matches("paragraph with a é").count(), 6000);
    }
}

#[cfg(test)]
mod effort_surface_tests {
    use super::*;

    /// Plain text of every committed row in `effects`.
    fn commit_text(effects: &[Effect]) -> Vec<String> {
        effects
            .iter()
            .flat_map(|effect| match effect {
                Effect::Commit(lines) => lines.clone(),
                _ => Vec::new(),
            })
            .collect()
    }
    use crate::contracts::{EffortState, EffortStatus, Phase, Snapshot};
    use crate::effort::{EffortChoice, EffortLevel, EffortSupport, ResolvedEffort};

    fn snapshot(effort: EffortState) -> Snapshot {
        Snapshot {
            ended_undelivered: None,
            session: Some("s1".to_string()),
            turn: None,
            phase: Phase::Idle,
            step: 0,
            attempt: 0,
            through: 0,
            confirmed_through: 0,
            pending_input: Vec::new(),
            partial_reply: String::new(),
            partial_thinking: String::new(),
            provisional_tool: None,
            calls: Vec::new(),
            effort,
        }
    }

    fn level(value: EffortLevel) -> EffortChoice {
        EffortChoice::Level(value)
    }

    fn resolved(value: EffortLevel) -> ResolvedEffort {
        ResolvedEffort {
            requested: level(value),
            effective: Some(value),
            native: crate::effort::NativeEffort::Level(value),
            output_reserve: 0,
            adjustment: None,
        }
    }

    #[test]
    fn effort_command_submits_without_restoring_draft_on_error() {
        let mut core = TerminalCore::new(80, 24);
        let _ = core.on_attached(snapshot(EffortState::default()));
        for c in "/effort xhigh".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let effects = core.on_input(InputEvent::Enter);
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::Effort { arguments } if arguments == &vec!["xhigh".to_string()]
        )));
        assert!(core.draft().is_empty(), "the command leaves the composer");
        let effects = core.on_effort_command(Err(Fault::Invalid(
            "effort xhigh is not available on this route; available: low, high".to_string(),
        )));
        assert!(core.draft().is_empty(), "errors never restore the draft");
        assert!(
            commit_text(&effects)
                .iter()
                .chain(commit_text(&core.take_notice_effects()).iter())
                .any(|t| t.contains("not available on this route")),
            "{effects:?}"
        );
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::EffortRefresh))
        );
    }

    #[test]
    fn ctrl_o_toggles_expansion_twice_back_to_start_and_keeps_draft_and_cursor() {
        let mut core = TerminalCore::new(80, 24);
        let _ = core.on_attached(snapshot(EffortState::default()));
        for c in "half typed".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let _ = core.on_input(InputEvent::Left);
        let cursor = core.composer.cursor();
        assert!(!core.expanded());

        let effects = core.on_input(InputEvent::Key(KeyStroke::named("ctrl+o", None)));
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::ReplayView))
        );
        assert!(core.expanded());
        assert_eq!(core.draft(), "half typed");
        assert_eq!(core.composer.cursor(), cursor);

        let effects = core.on_input(InputEvent::Key(KeyStroke::named("ctrl+o", None)));
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::ReplayView))
        );
        assert!(!core.expanded());
        assert_eq!(core.replay_view(), ReplayView::default());
        assert_eq!(core.draft(), "half typed");
        assert_eq!(core.composer.cursor(), cursor);
    }

    #[test]
    fn expanded_replay_uses_larger_row_and_byte_budgets_and_collapsed_keeps_today() {
        let collapsed = ReplayView::default().budget();
        assert_eq!(collapsed.rows, TRANSCRIPT_ROW_BUDGET);
        assert_eq!(collapsed.source_bytes, TRANSCRIPT_SOURCE_BYTE_BUDGET);
        let expanded = ReplayView {
            expanded: true,
            ..ReplayView::default()
        }
        .budget();
        assert_eq!(expanded.rows, EXPANDED_ROW_BUDGET);
        assert_eq!(expanded.source_bytes, EXPANDED_SOURCE_BYTE_BUDGET);
        assert_eq!(expanded.records, usize::MAX);
        let all = ReplayView {
            history: HistoryDepth::All,
            ..ReplayView::default()
        }
        .budget();
        assert_eq!(all.rows, usize::MAX);
        assert_eq!(all.source_bytes, usize::MAX);
        assert_eq!(all.records, usize::MAX);
    }

    #[test]
    fn history_command_sets_depth_and_rejects_bad_arguments_without_replay() {
        let mut core = TerminalCore::new(80, 24);
        let _ = core.on_attached(snapshot(EffortState::default()));
        let effects = core.submit_history(&["12".to_string()]);
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::ReplayView))
        );
        assert_eq!(core.replay_view().history, HistoryDepth::Records(12));
        let effects = core.submit_history(&["all".to_string()]);
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::ReplayView))
        );
        assert_eq!(core.replay_view().history, HistoryDepth::All);
        for bad in [
            vec![],
            vec!["0".to_string()],
            vec!["x".to_string()],
            vec!["all".to_string(), "x".to_string()],
        ] {
            let effects = core.submit_history(&bad);
            assert!(
                !effects
                    .iter()
                    .any(|effect| matches!(effect, Effect::ReplayView))
            );
            assert_eq!(
                core.replay_view().history,
                HistoryDepth::All,
                "bad argument keeps the depth"
            );
            assert!(
                commit_text(&effects)
                    .iter()
                    .any(|t| t.contains("usage: /history")),
                "{effects:?}"
            );
        }
        let effects = core.submit_history(&["999999".to_string()]);
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::ReplayView))
        );
        assert_eq!(core.replay_view().history, HistoryDepth::Records(999999));
    }

    #[test]
    fn badge_is_absent_until_route_capability_is_known() {
        let mut core = TerminalCore::new(80, 24);
        let _ = core.on_attached(snapshot(EffortState {
            selected: level(EffortLevel::Medium),
            pending: None,
            active: None,
        }));
        assert_eq!(core.effort_display(), Default::default());
        let _ = core.on_effort_status(Ok(EffortStatus {
            state: EffortState::default(),
            support: EffortSupport::validated(vec![
                EffortLevel::Low,
                EffortLevel::Medium,
                EffortLevel::High,
            ])
            .unwrap(),
            next: resolved(EffortLevel::Medium),
        }));
        let display = core.effort_display();
        assert_eq!(display.badge.as_deref(), Some("medium"));
        assert_eq!(display.requested.as_deref(), Some("medium"));
        assert_eq!(display.effective.as_deref(), Some("medium"));
        assert_eq!(display.next, None);
    }

    #[test]
    fn unknown_route_support_shows_no_badge_text() {
        let mut core = TerminalCore::new(80, 24);
        let _ = core.on_attached(snapshot(EffortState {
            selected: level(EffortLevel::Medium),
            pending: None,
            active: None,
        }));
        let _ = core.on_effort_status(Ok(EffortStatus {
            state: EffortState::default(),
            support: EffortSupport::Unknown,
            next: resolved(EffortLevel::Medium),
        }));
        let display = core.effort_display();
        assert_eq!(
            display.badge, None,
            "no 'unknown' words in the default footer"
        );
        assert_eq!(display.requested.as_deref(), Some("medium"));
    }

    #[test]
    fn pending_save_and_active_request_show_next_level_in_text() {
        let mut core = TerminalCore::new(80, 24);
        let _ = core.on_attached(snapshot(EffortState {
            selected: level(EffortLevel::Medium),
            pending: Some(level(EffortLevel::High)),
            active: Some(resolved(EffortLevel::Medium)),
        }));
        let _ = core.on_effort_status(Ok(EffortStatus {
            state: EffortState::default(),
            support: EffortSupport::validated(vec![
                EffortLevel::Low,
                EffortLevel::Medium,
                EffortLevel::High,
            ])
            .unwrap(),
            next: resolved(EffortLevel::Medium),
        }));
        let display = core.effort_display();
        assert_eq!(display.badge.as_deref(), Some("medium · next high"));
        assert_eq!(display.next.as_deref(), Some("high"));
    }

    #[test]
    fn live_effort_event_updates_state_and_requests_refresh_without_transcript_rows() {
        let mut core = TerminalCore::new(80, 24);
        let _ = core.on_attached(snapshot(EffortState::default()));
        let effects = core.on_live(LiveEvent::Effort(EffortState {
            selected: level(EffortLevel::High),
            pending: None,
            active: None,
        }));
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::EffortRefresh))
        );
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::Commit(_))),
            "effort changes never commit scrollback rows"
        );
    }
}
