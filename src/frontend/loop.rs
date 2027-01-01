//! Event loop connecting a [`SessionPort`], an [`InputSource`], a
//! [`Clock`], and an [`OutputSink`] through the [`TerminalCore`].
//!
//! - Attach (including overflow re-attach) is awaited inline: the
//!   session registers the receiver atomically before replying, so
//!   events arriving meanwhile buffer in the bounded channel.
//! - History pages run concurrently as futures tagged with their
//!   [`PageToken`]; replies are fed back to the core, which scopes
//!   page replies and buffers live records behind catch-up pages.
//! - Control and invoke calls are awaited inline (they are
//!   acknowledgements, not turn execution); an error reply restores
//!   the draft in the core.
//! - Spinner ticks come from one interval sleep pinned for the
//!   whole run (reset only when it fires, never on input): an active
//!   turn or shell command synthesizes a `Tick` per interval. Idle,
//!   the tick branch is disabled in `select!`. The injected clock is
//!   available to the sink/tests for timestamps.

use std::collections::HashSet;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use futures_util::stream::{FuturesUnordered, StreamExt};

use crate::commands::{COMMAND_COMPACT, COMMAND_HELP, COMMAND_RELOAD, HelpFocus, help_report};
use crate::contracts::NoticeLevel;
use crate::contracts::{
    Call, CallActivity, CancelToken, Entry, Fault, InvokeOutcome, LiveEvent, Pending, QueueChange,
    Record, ResultOf, WaitKind,
};
use crate::extensions::host::{Loaded, UiComponent, UiSurface};
use crate::prompt_history::SavedPrompt;
use crate::terminal::frontend::clock::{
    Clock, TRANSCRIPT_REFLOW_DEBOUNCE, TranscriptGeometry, TranscriptReflowState,
};
use crate::terminal::frontend::composer::{ComposerStyle, parse_composer_style};
use crate::terminal::frontend::core::{
    Effect, PagePurpose, PageToken, ReplayView, TerminalCore, TranscriptBoundary, TranscriptReplay,
    is_provider_global_shortcut,
};
use crate::terminal::frontend::external_editor::ExternalEditor;
use crate::terminal::frontend::input::{InputEvent, InputSource};
use crate::terminal::frontend::picker::{
    PickerStyle, ProviderActionReply, ProviderOverview, parse_picker_style,
};
use crate::terminal::frontend::program_status::{ProgramStatus, StatusTracker};
use crate::terminal::frontend::recall::Load;
use crate::terminal::frontend::render::MessagePrefixes;
use crate::terminal::frontend::render::markdown::{self, MarkdownStyle};
use crate::terminal::frontend::session_port::{Attached, SessionPort};
use crate::terminal::frontend::shown::Stage;
use crate::terminal::frontend::spacing::{BlockKind, TranscriptStyle, parse_transcript_style};
use crate::terminal::frontend::styled::{DefaultPalette, StyledLine};
use crate::terminal::frontend::theme::{
    ColorCapability, ThemeSession, load_preference, save_preference,
};
use crate::terminal::frontend::tool_presentation::{self, ToolHistorySummaryState};
use crate::terminal::frontend::ui::UiBridge;
use crate::terminal::frontend::views::parse_ui_lines;
use crate::terminal::frontend::writer::OutputSink;
use crate::tools::mcp::hub::Overview as McpOverview;
use crate::user_shell::ShellDone;

pub const TICK_INTERVAL: Duration = Duration::from_millis(120);
/// The shortest wait for a timer of a plugin, so that none can keep the loop busy.
const SHORTEST_TIMER: Duration = Duration::from_millis(10);
pub const PAGE_LIMIT: usize = crate::contracts::MAX_PAGE_ENTRIES;

type PageReply = Pending<'static, (PageToken, ResultOf<crate::contracts::Page>)>;
type EditorJob = Pending<'static, anyhow::Result<String>>;
type OverviewReply = Pending<'static, ResultOf<ProviderOverview>>;

enum ProviderJobReply {
    Login(ResultOf<ProviderActionReply>),
    Secret(ResultOf<ProviderActionReply>),
    Cancel(ResultOf<()>),
    Logout(ResultOf<String>),
}

type ProviderJob = Pending<'static, ProviderJobReply>;
type McpJob = Pending<'static, (u64, ResultOf<()>, ResultOf<McpOverview>)>;
type McpWatch = Pending<'static, (u64, ResultOf<McpOverview>)>;

/// Watch for the next change while the picker shows a server connecting.
/// Only the latest watch is kept.
fn watch_mcp<P: SessionPort + 'static>(
    core: &TerminalCore,
    port: &Arc<P>,
    watch: &mut FuturesUnordered<McpWatch>,
) {
    let Some((id, seen)) = core.mcp_picker_connecting() else {
        return;
    };
    let port = Arc::clone(port);
    watch.clear();
    watch.push(Box::pin(async move {
        (id, port.mcp_overview_after(seen).await)
    }));
}

type ShellJob = Pending<'static, ResultOf<ShellDone>>;
/// A read of saved prompts, which must not hold up typing.
type PromptJob = Pending<'static, (Load, ResultOf<Vec<SavedPrompt>>)>;

type ReplayFuture = Pin<Box<dyn Future<Output = ResultOf<TranscriptReplay>> + Send + 'static>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReplayKind {
    Initial,
    Replace,
}

struct ReplayCapture {
    kind: ReplayKind,
    boundary: TranscriptBoundary,
    host: Option<Weak<Loaded>>,
    theme: String,
    geometry: TranscriptGeometry,
    replace_existing: bool,
    view: ReplayView,
}

struct ReplayCheck {
    host_ok: bool,
    boundary_ok: bool,
    theme_ok: bool,
    geometry_ok: bool,
    blocked: bool,
    mode_ok: bool,
    result_ok: bool,
    same_session: bool,
    view_ok: bool,
}

impl ReplayCheck {
    fn fresh(&self) -> bool {
        self.host_ok
            && self.boundary_ok
            && self.theme_ok
            && self.geometry_ok
            && !self.blocked
            && self.mode_ok
            && self.result_ok
            && self.view_ok
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StaleRetry {
    Initial,
    Replace,
}

fn replay_check(
    capture: &ReplayCapture,
    core: &TerminalCore,
    current_host: &Option<Arc<Loaded>>,
    active_theme: &str,
    geometry: TranscriptGeometry,
    initial_resume_pending: bool,
    initial_resume_error: bool,
    result: Option<&ResultOf<TranscriptReplay>>,
) -> ReplayCheck {
    let current_boundary = core.transcript_boundary();
    let boundary_ok = match capture.kind {
        ReplayKind::Replace => {
            // Replacement rows contain committed source only. Tail-only
            // preview edits leave the accepted boundary (session, through,
            // committed bytes and committed-source revision) unchanged and
            // must not churn an in-flight replacement.
            current_boundary.session == capture.boundary.session
                && current_boundary.through == capture.boundary.through
                && current_boundary.committed_source_offset
                    == capture.boundary.committed_source_offset
                && current_boundary.source_revision == capture.boundary.source_revision
        }
        ReplayKind::Initial => {
            // Accepted records may land beyond the paged boundary while the
            // read is held. Keep the replay valid for those buffered records:
            // adopting the boundary flushes them once after the replayed rows.
            // Source revisions only advance for committed-source changes; an
            // uncommitted preview tail does not invalidate history.
            current_boundary.session == capture.boundary.session
                && current_boundary.committed_source_offset
                    == capture.boundary.committed_source_offset
                && current_boundary.source_revision == capture.boundary.source_revision
                && current_boundary.through >= capture.boundary.through
        }
    };
    ReplayCheck {
        host_ok: host_identity_matches(&capture.host, current_host),
        boundary_ok,
        theme_ok: active_theme == capture.theme,
        geometry_ok: geometry == capture.geometry,
        blocked: core.provider_modal_active(),
        mode_ok: match capture.kind {
            ReplayKind::Initial => initial_resume_pending && !initial_resume_error,
            ReplayKind::Replace => !initial_resume_pending && core.paging_done(),
        },
        result_ok: result.is_none_or(|result| match result {
            Ok(replay) => replay.boundary == capture.boundary,
            Err(_) => true,
        }),
        same_session: current_boundary.session == capture.boundary.session,
        view_ok: core.replay_view() == capture.view,
    }
}

fn schedule_stale_retry(
    capture: &ReplayCapture,
    check: &ReplayCheck,
    now: Instant,
    initial_resume_pending: bool,
    initial_resume_error: bool,
    theme_rebuild_pending: bool,
    initial_reflow_until: &mut Option<Instant>,
    replace_retry_immediate: &mut bool,
) {
    let retry = match capture.kind {
        ReplayKind::Initial
            if initial_resume_pending && !initial_resume_error && check.same_session =>
        {
            Some(StaleRetry::Initial)
        }
        ReplayKind::Replace if !initial_resume_pending => {
            let requires_rebuild = check.blocked
                || !check.host_ok
                || !check.boundary_ok
                || !check.result_ok
                || (theme_rebuild_pending && !check.theme_ok);
            (check.same_session && check.geometry_ok && requires_rebuild)
                .then_some(StaleRetry::Replace)
        }
        _ => None,
    };
    match retry {
        Some(StaleRetry::Initial) => {
            let delay = if check.geometry_ok {
                Duration::ZERO
            } else {
                TRANSCRIPT_REFLOW_DEBOUNCE
            };
            let deadline = now + delay;
            *initial_reflow_until = Some(match *initial_reflow_until {
                Some(existing) => existing.min(deadline),
                None => deadline,
            });
        }
        Some(StaleRetry::Replace) => *replace_retry_immediate = true,
        None => {}
    }
}

/// Show an accepted record to the tool tracker before the core prints it.
/// Returns the rows of a tool group that the record closes, which come first,
/// and whether the tracker draws the calls of the record.
async fn track_record(
    bridge: &mut UiBridge,
    loaded: &Arc<Loaded>,
    record: &Record,
    thinking_visible: bool,
) -> (Vec<StyledLine>, bool) {
    let closing = match &record.entry {
        Entry::Assistant(reply) => {
            close_group_for_reply(
                bridge,
                loaded,
                &reply.text,
                &reply.thinking,
                thinking_visible,
            )
            .await
        }
        // A message goes below the calls made before it, as in a redraw. The
        // session accepts one only between steps, so none of them still runs.
        Entry::User(_) | Entry::Message(_) => bridge.on_turn_end_styled_loaded(loaded).await,
        _ => Vec::new(),
    };
    (closing, bridge.feed_tool_record(record))
}

/// Put `notices` after everything the batch already draws: a diagnostic about
/// a failed save goes below its notice. An attach that follows stays after
/// them, so they belong to the session they are about.
fn after_drawn(effects: &mut Vec<Effect>, notices: Vec<Effect>) {
    let drawn = effects
        .iter()
        .rposition(|effect| matches!(effect, Effect::Commit(_) | Effect::Notice(_)))
        .map_or(0, |at| at + 1);
    effects.splice(drawn..drawn, notices);
}

/// Draw a plugin's message with the look, before the core prints its record.
async fn draw_agent_message(core: &mut TerminalCore, loaded: &Loaded, record: &Record) {
    let Entry::Message(message) = &record.entry else {
        return;
    };
    let prefixes = core.message_prefixes().clone();
    let rows = tool_presentation::render_agent_message(
        loaded,
        message,
        core.width(),
        core.expanded(),
        &prefixes,
    )
    .await;
    core.set_buffered_rendered(vec![(record.pos, rows)]);
}

async fn close_group_for_reply(
    bridge: &mut UiBridge,
    loaded: &Loaded,
    text: &str,
    thinking: &str,
    thinking_visible: bool,
) -> Vec<StyledLine> {
    let boundary = if thinking_visible && !thinking.trim().is_empty() {
        thinking
    } else {
        text
    };
    bridge
        .on_assistant_text_styled_loaded(loaded, boundary)
        .await
}

/// Split the running calls into those the tracker can have at once and those
/// of a reply that is still held. The latter wait until the reply is fed to the
/// tracker: its text closes the group before it, which would print them early.
fn split_held_calls(
    calls: Vec<CallActivity>,
    held: &[Record],
) -> (Vec<CallActivity>, Vec<CallActivity>) {
    let named: HashSet<&str> = held
        .iter()
        .filter_map(|record| match &record.entry {
            Entry::Assistant(reply) => Some(&reply.calls),
            _ => None,
        })
        .flatten()
        .map(|call| call.id.as_str())
        .collect();
    // A nested call goes where its parent goes.
    calls
        .into_iter()
        .partition(|call| !named.contains(call.parent.as_ref().unwrap_or(&call.id).as_str()))
}

/// Calls from history that still run, as the record the tracker pairs their
/// results with.
fn calls_record(calls: Vec<Call>) -> Record {
    Record {
        pos: 0,
        entry: Entry::Assistant(crate::contracts::Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: String::new(),
            calls,
            usage: None,
            metadata: None,
        }),
    }
}

fn capture_geometry(core: &TerminalCore) -> TranscriptGeometry {
    TranscriptGeometry::new(core.width() as u16, core.height() as u16)
}

fn host_identity_matches(host: &Option<Weak<Loaded>>, current: &Option<Arc<Loaded>>) -> bool {
    match (host, current) {
        (Some(host), Some(current)) => host
            .upgrade()
            .is_some_and(|host| Arc::ptr_eq(&host, current)),
        (None, None) => true,
        _ => false,
    }
}

pub struct LoopConfig {
    pub width: u16,
    pub height: u16,
    pub tick_interval: Duration,
}

impl Default for LoopConfig {
    fn default() -> LoopConfig {
        LoopConfig {
            width: 80,
            height: 24,
            tick_interval: TICK_INTERVAL,
        }
    }
}

/// Resolve a theme session from a loaded host snapshot, returning whether
/// the host registered any theme definitions and diagnostics from this load.
fn resolve_theme(
    host: Option<&crate::extensions::host::Loaded>,
    confirmed: Option<String>,
    capability: ColorCapability,
) -> (ThemeSession, bool, Vec<String>) {
    let definitions = host
        .map(|host| host.theme_definitions())
        .unwrap_or_default();
    let has_themes = !definitions.is_empty();
    let init_selection = host.and_then(|host| host.selected_theme());
    let mut session = ThemeSession::load(definitions, confirmed, init_selection, capability);
    let diagnostics = if has_themes {
        session.take_diagnostics()
    } else {
        let _ = session.take_diagnostics();
        Vec::new()
    };
    (session, has_themes, diagnostics)
}

async fn invoke_ui_callback(
    host: &Loaded,
    surface: UiSurface,
    component: &UiComponent,
    args: Vec<serde_json::Value>,
) -> Result<serde_json::Value, UiHookFailure> {
    let owner = component.owner().map(str::to_string);
    host.invoke_ui_component(component, args, None)
        .await
        .map_err(|fault| UiHookFailure {
            owner,
            message: format!("ui.{} callback failed: {fault:?}", surface.as_str()),
        })
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
struct UiHookFailure {
    owner: Option<String>,
    message: String,
}

fn invalid_ui_output(
    surface: UiSurface,
    owner: Option<&str>,
    error: anyhow::Error,
) -> UiHookFailure {
    UiHookFailure {
        owner: owner.map(str::to_string),
        message: format!(
            "ui.{} callback returned invalid data: {error:#}",
            surface.as_str()
        ),
    }
}

fn apply_ui_load<T>(
    host: &Loaded,
    result: Result<Option<T>, UiHookFailure>,
    fallback: T,
    warnings: &mut Vec<String>,
) -> T {
    match result {
        Ok(Some(value)) => value,
        Ok(None) => fallback,
        Err(failure) => {
            host.report_diagnostic(failure.owner.as_deref(), failure.message.clone());
            warnings.push(failure.message);
            fallback
        }
    }
}

fn apply_ui_option<T>(
    host: &Loaded,
    result: Result<Option<T>, UiHookFailure>,
    warnings: &mut Vec<String>,
) -> Option<T> {
    match result {
        Ok(value) => value,
        Err(failure) => {
            host.report_diagnostic(failure.owner.as_deref(), failure.message.clone());
            warnings.push(failure.message);
            None
        }
    }
}

async fn load_ui_markdown_style(host: &Loaded) -> Result<Option<MarkdownStyle>, UiHookFailure> {
    let surface = UiSurface::Markdown;
    let Some(component) = host.ui_component(surface) else {
        return Ok(None);
    };
    let owner = component.owner().map(str::to_string);
    let value = invoke_ui_callback(
        host,
        surface,
        &component,
        vec![serde_json::json!({ "surface": surface.as_str() })],
    )
    .await?;
    markdown::parse_style_choices(&value)
        .map(Some)
        .map_err(|error| invalid_ui_output(surface, owner.as_deref(), error))
}

async fn load_ui_transcript_style(host: &Loaded) -> Result<Option<TranscriptStyle>, UiHookFailure> {
    let surface = UiSurface::Transcript;
    let Some(component) = host.ui_component(surface) else {
        return Ok(None);
    };
    let owner = component.owner().map(str::to_string);
    let value = invoke_ui_callback(
        host,
        surface,
        &component,
        vec![serde_json::json!({ "surface": surface.as_str() })],
    )
    .await?;
    parse_transcript_style(&value)
        .map(Some)
        .map_err(|error| invalid_ui_output(surface, owner.as_deref(), error))
}

async fn load_ui_message_prefixes(host: &Loaded) -> Result<Option<MessagePrefixes>, UiHookFailure> {
    let surface = UiSurface::Messages;
    let Some(component) = host.ui_component(surface) else {
        return Ok(None);
    };
    let owner = component.owner().map(str::to_string);
    let mut prefix = Vec::new();
    for role in ["user", "assistant", "message"] {
        let value = invoke_ui_callback(
            host,
            surface,
            &component,
            vec![serde_json::json!({ "role": role })],
        )
        .await?;
        let lines = parse_ui_lines(&value)
            .map_err(|error| invalid_ui_output(surface, owner.as_deref(), error))?;
        prefix.push(lines);
    }
    // A look may not know this role, and an unmarked message would pass for
    // an answer.
    let message = prefix
        .pop()
        .filter(|lines| !lines.is_empty())
        .unwrap_or_else(super::render::agent_message_prefix);
    let assistant = prefix.pop().unwrap_or_default();
    let user = prefix.pop().unwrap_or_default();
    Ok(Some(MessagePrefixes {
        user,
        assistant,
        message,
    }))
}

async fn load_ui_thinking_prefix(host: &Loaded) -> Result<Option<Vec<StyledLine>>, UiHookFailure> {
    let surface = UiSurface::Messages;
    let Some(component) = host.ui_component(surface) else {
        return Ok(None);
    };
    let owner = component.owner().map(str::to_string);
    let value = invoke_ui_callback(
        host,
        surface,
        &component,
        vec![serde_json::json!({ "role": "thinking" })],
    )
    .await?;
    if value.is_null() {
        return Ok(None);
    }
    let lines = parse_ui_lines(&value)
        .map_err(|error| invalid_ui_output(surface, owner.as_deref(), error))?;
    Ok((!lines.is_empty()).then_some(lines))
}

async fn load_ui_composer_style(host: &Loaded) -> Result<Option<ComposerStyle>, UiHookFailure> {
    let surface = UiSurface::Composer;
    let Some(component) = host.ui_component(surface) else {
        return Ok(None);
    };
    let owner = component.owner().map(str::to_string);
    let value = invoke_ui_callback(
        host,
        surface,
        &component,
        vec![serde_json::json!({ "surface": surface.as_str() })],
    )
    .await?;
    parse_composer_style(&value)
        .map(Some)
        .map_err(|error| invalid_ui_output(surface, owner.as_deref(), error))
}

async fn load_ui_picker_style(host: &Loaded) -> Result<Option<PickerStyle>, UiHookFailure> {
    let surface = UiSurface::Picker;
    let Some(component) = host.ui_component(surface) else {
        return Ok(None);
    };
    let owner = component.owner().map(str::to_string);
    let value = invoke_ui_callback(
        host,
        surface,
        &component,
        vec![serde_json::json!({ "surface": surface.as_str() })],
    )
    .await?;
    parse_picker_style(&value)
        .map(Some)
        .map_err(|error| invalid_ui_output(surface, owner.as_deref(), error))
}

fn apply_theme_palette(sink: &mut impl OutputSink, theme: &ThemeSession, has_themes: bool) {
    if has_themes {
        let _ = sink.set_palette(Box::new(theme.palette().clone()));
    } else {
        let _ = sink.set_palette(Box::new(DefaultPalette));
    }
}

async fn resolve_live_frame<S: OutputSink>(
    bridge: &mut UiBridge,
    core: &mut TerminalCore,
    sink: &mut S,
    pointer_capture: &mut bool,
) -> Result<Vec<StyledLine>, Fault> {
    if bridge.has_host() {
        // Refresh only when dirty (or, inside `refresh`, when a turn
        // drives the spinner); then render the core frame with bridge
        // rows folded in. While idle and clean this is a recompute of
        // the same frame — no Lua callbacks, no spinner work.
        bridge.refresh(core).await;
        // A captured mouse takes the wheel from the terminal, so capture it
        // only while a view has the keys. A registered view is not enough:
        // it may show nothing, and stays registered for the whole run.
        let focused = bridge.views().focused_view().is_some();
        if focused != *pointer_capture {
            sink.set_pointer_capture(focused)
                .map_err(|error| Fault::Read(error.to_string()))?;
            *pointer_capture = focused;
        }
        let _ = core.take_styled_live();
        Ok(bridge.compose_live_frame(core))
    } else {
        if *pointer_capture {
            sink.set_pointer_capture(false)
                .map_err(|error| Fault::Read(error.to_string()))?;
            *pointer_capture = false;
        }
        let _ = core.take_styled_live();
        Ok(core.live_frame_styled())
    }
}

/// What a plugin of the open session waits for, unless another session is shown:
/// its question is not drawn over that one, and its keys do not work there. The
/// wait is taken all the same, so that the loop wakes once for each change.
fn wait_on_screen(host: Option<&Arc<Loaded>>, shown: bool) -> Option<WaitKind> {
    host.and_then(|host| host.take_wait()).filter(|_| !shown)
}

/// Await a call of the loop's that runs a plugin's code, and tell the terminal
/// what that code waits for. Nothing else changes while the loop is in the call,
/// so `rest` is where things stand without a wait.
async fn telling_waits<T>(
    call: impl Future<Output = T>,
    host: Option<Arc<Loaded>>,
    rest: ProgramStatus,
    shown: bool,
    sink: &mut impl OutputSink,
) -> T {
    let Some(host) = host else {
        return call.await;
    };
    let mut call = std::pin::pin!(call);
    // Off once the host retires, which is the last change its waits have.
    let mut watching = true;
    loop {
        tokio::select! {
            biased;
            reply = &mut call => return reply,
            changed = host.wait_changed(), if watching => {
                watching = changed;
                let status = match wait_on_screen(Some(&host), shown) {
                    // A secret prompt of Mote's comes first.
                    Some(kind) if rest != ProgramStatus::Blocked(WaitKind::Auth) => {
                        ProgramStatus::Blocked(kind)
                    }
                    _ => rest,
                };
                let _ = sink.report_status(status);
            }
        }
    }
}

/// Tell the terminal where things stand, when that changed.
fn report_status(
    status: &mut StatusTracker,
    core: &TerminalCore,
    bridge: &UiBridge,
    sink: &mut impl OutputSink,
) {
    let wait = wait_on_screen(bridge.host(), core.shown().is_some());
    // Not worth ending the session over. A terminal that is gone fails the
    // next frame.
    let _ = sink.report_status(status.status(core, wait));
}

/// Draw a fresh live frame, writing `commits` above it in the same write.
/// Every live frame and every commit goes through here, so the composer
/// hold sees exactly what moved (see [`TerminalCore::hold_composer`]).
async fn draw_live<S: OutputSink>(
    bridge: &mut UiBridge,
    core: &mut TerminalCore,
    sink: &mut S,
    pointer_capture: &mut bool,
    commits: &mut Vec<Vec<StyledLine>>,
) -> Result<(), Fault> {
    let mut frame = resolve_live_frame(bridge, core, sink, pointer_capture).await?;
    // A view that ended with nothing else to print.
    commits.extend(core.take_startup());
    let committed = commits.iter().map(Vec::len).sum();
    core.hold_composer(committed, bridge.footer_rows().len(), &mut frame);
    if commits.is_empty() {
        sink.live_styled(&frame)
    } else {
        sink.commit_styled_with_live(commits, &frame)
    }
    .map_err(|error| Fault::Read(error.to_string()))?;
    commits.clear();
    // Record the geometry the sink actually drew (its area, clipping start,
    // drawn rows) for pointer routing — never guessed from frame lengths.
    bridge.note_drawn(sink.last_live_area());
    Ok(())
}

/// Run the terminal until input ends, the session closes, or the
/// core requests quit (idle Ctrl-C with an empty draft).
pub async fn run_terminal<P, I, S>(
    port: Arc<P>,
    input: I,
    sink: S,
    clock: Arc<dyn Clock>,
    config: LoopConfig,
) -> ResultOf<()>
where
    P: SessionPort + 'static,
    I: InputSource,
    S: OutputSink,
{
    // Tests and embedders using this entry point never read or write
    // ambient preferences: resolution starts from the loaded host's
    // definitions and init.lua selection only.
    run_terminal_with_theme(
        port,
        input,
        sink,
        clock,
        config,
        None,
        ColorCapability::Ansi256,
    )
    .await
}

/// [`run_terminal`] with an explicit settings root for `/theme`
/// persistence and an explicit terminal color capability. Production
/// supplies both at the real terminal boundary; tests can pass a
/// temporary root and choose truecolor/256/basic/no-color directly.
pub async fn run_terminal_with_theme<P, I, S>(
    port: Arc<P>,
    input: I,
    sink: S,
    clock: Arc<dyn Clock>,
    config: LoopConfig,
    settings_root: Option<PathBuf>,
    capability: ColorCapability,
) -> ResultOf<()>
where
    P: SessionPort + 'static,
    I: InputSource,
    S: OutputSink,
{
    run_terminal_with_editor(
        port,
        input,
        sink,
        clock,
        config,
        settings_root,
        capability,
        ExternalEditor::from_env(),
    )
    .await
}

/// Leaving the loop while the editor still runs would put two programs on
/// one terminal: wait for it, then take the terminal back.
async fn finish_editor(editor_job: &mut Option<EditorJob>, sink: &mut impl OutputSink) {
    if let Some(job) = editor_job.take() {
        let _ = job.await;
        let _ = sink.resume();
    }
}

/// [`run_terminal_with_theme`] with an explicit external editor, so tests
/// can run a scripted one without changing the environment.
pub async fn run_terminal_with_editor<P, I, S>(
    port: Arc<P>,
    mut input: I,
    mut sink: S,
    clock: Arc<dyn Clock>,
    config: LoopConfig,
    settings_root: Option<PathBuf>,
    capability: ColorCapability,
    editor: ExternalEditor,
) -> ResultOf<()>
where
    P: SessionPort + 'static,
    I: InputSource,
    S: OutputSink,
{
    let port = Arc::new(Stage::new(port));
    // Why a shown session is gone, to say once the open one is back.
    let mut lost: Option<String> = None;
    let mut core = TerminalCore::new(config.width, config.height);
    core.set_clock(clock.clone());
    sink.set_color_capability(capability);
    // Phase 6B UI bridge: inert while the port reports no host
    // (`ui_host() == None` keeps the legacy terminal exactly).
    let mut bridge = UiBridge::new();
    bridge.set_clock(clock.clone());
    let mut status = StatusTracker::default();
    bridge.set_image_cell(sink.image_cell());
    let (saved_theme, preference_diagnostic) = match &settings_root {
        Some(root) => load_preference(root),
        None => (None, None),
    };
    // Latest confirmed selection in process memory (updated even when no
    // settings root was supplied) so a host reload keeps the user's choice.
    let mut confirmed_theme = saved_theme;
    let mut startup_theme_diagnostics: Vec<String>;
    let (mut theme, mut host_has_themes, mut theme_host) = {
        // Scoped so the initial host Arc is not held across the event loop
        // (a retired VM must be able to drop). Track it weakly so a new
        // generation reusing an allocator address is still a different host.
        let initial_host = port.ui_host();
        if let Some(host) = &initial_host {
            host.set_image_cell(sink.image_cell());
        }
        let theme_host = initial_host.as_ref().map(Arc::downgrade);
        let (theme, has_themes, diagnostics) =
            resolve_theme(initial_host.as_deref(), confirmed_theme.clone(), capability);
        startup_theme_diagnostics = Vec::new();
        if has_themes {
            startup_theme_diagnostics.extend(preference_diagnostic);
            startup_theme_diagnostics.extend(diagnostics);
        }
        (theme, has_themes, theme_host)
    };
    if host_has_themes {
        apply_theme_palette(&mut sink, &theme, host_has_themes);
        bridge.set_theme(theme.active());
    }
    // Theme active when the picker opened; cancel restores exactly this
    // choice even after several live previews.
    let mut theme_before_picker: Option<String> = None;
    let _ = &mut input;
    // Mouse capture is enabled only while a view, not the
    // composer, has focus; off by default so native
    // scrollback/selection keeps working. Tracked
    // here so enable/disable is issued only on change, and so
    // every exit path can turn it back off.
    let mut pointer_capture = false;
    // Session identity of the last attach, to reset view/tool
    // state on a switch (the first attach is `None` here).
    let mut attached_session: Option<Option<crate::contracts::SessionId>> = None;
    let mut ui_hooks_loaded = false;
    let mut thinking_prefix_loaded = false;
    let mut ui_hooks_key: Option<u64> = None;
    let mut look_seen = port.ui_host().map(|loaded| loaded.look_revision());
    let mut history_summary = ToolHistorySummaryState::new().with_gap(core.transcript_style().gap);
    let mut history_catchup_active = false;

    let mut source: Option<Box<dyn crate::terminal::frontend::session_port::LiveSource>> = None;
    let mut pages = FuturesUnordered::new();
    let mut overview_jobs: FuturesUnordered<OverviewReply> = FuturesUnordered::new();
    let mut provider_jobs: FuturesUnordered<ProviderJob> = FuturesUnordered::new();
    let mut mcp_jobs: FuturesUnordered<McpJob> = FuturesUnordered::new();
    let mut mcp_watch: FuturesUnordered<McpWatch> = FuturesUnordered::new();
    // Dropping a job kills its command, so none outlives the terminal.
    let mut shell_jobs: FuturesUnordered<ShellJob> = FuturesUnordered::new();
    let mut shell_cancel = CancelToken::new();
    let mut prompt_jobs: FuturesUnordered<PromptJob> = FuturesUnordered::new();
    let mut pending_effects: Vec<Effect> = vec![Effect::Attach];
    let mut pending_closing_commits: Vec<Vec<StyledLine>> = Vec::new();
    // Inline transcript rebuild scheduling. Resize waits for 75 ms of
    // geometry quiet; reload and a saved theme change schedule immediate
    // work. All request deadlines use the injected clock so manual
    // ticks can drive the scheduler without sleeping.
    let mut reflow = TranscriptReflowState::default();
    reflow.note_geometry(config.width, config.height);
    let mut replay_future: Option<ReplayFuture> = None;
    let mut replay_capture: Option<ReplayCapture> = None;
    let mut initial_resume_pending = false;
    let mut initial_resume_error = false;
    let mut initial_resume_replace = false;
    let mut initial_reflow_until: Option<Instant> = None;
    let mut reload_attach_pending = false;
    let mut theme_rebuild_pending = false;
    // Ctrl+O or `/history` asked for a redraw in the current view.
    let mut view_replay_pending = false;
    let mut replace_retry_immediate = false;
    // One pinned sleep for the whole run: input and live events do
    // not restart the spinner cadence; only a fired tick rearms it.
    // When the first timer of a plugin is due, and when to wake for it.
    let mut plugin_wake: Option<(std::time::Instant, tokio::time::Instant)> = None;
    let mut tick_sleep = Box::pin(tokio::time::sleep(config.tick_interval));
    // EOF bookkeeping: a branch that ends is disabled. EOF from
    // either side (real stdin closing while the session receiver
    // stays live, or the session ending while input stays open)
    // starts a drain: already-queued page replies, live events and
    // input events are still processed, but nothing new is waited
    // for. A zero-timeout branch in the select detects quiescence
    // and the loop exits (or a fatal effect such as a failed save
    // propagates its error instead of being drained away). This
    // keeps live events from being starved by a burst of queued
    // input and never hangs on one side staying open.
    let mut input_done = false;
    let mut source_done = false;
    let mut eof_drain = false;
    // While the external editor runs, the sink keeps output and input is
    // not read. Everything else goes on: live events are applied as they
    // arrive, so a long edit cannot overflow the receiver.
    let mut editor_job: Option<EditorJob> = None;
    let mut editor_result: Option<anyhow::Result<String>> = None;

    loop {
        if let Some(result) = editor_result.take() {
            let size = sink
                .resume()
                .map_err(|error| Fault::Read(error.to_string()))?;
            input.resume();
            bridge.mark_dirty();
            if let Some((width, height)) = size
                && (width as usize, height as usize) != (core.width(), core.height())
            {
                pending_effects.extend(core.on_input(InputEvent::Resize { width, height }));
            }
            pending_effects.extend(core.on_external_editor(result));
        }
        // Adopt a retired/replaced host promptly: a fresh `Arc`
        // identity invalidates cached views and the open menu
        // (the draft survives). Cheap pointer comparison when
        // unchanged.
        let current_host = port.ui_host();
        let host_changed = match (&theme_host, &current_host) {
            (Some(previous), Some(current)) => !Weak::ptr_eq(previous, &Arc::downgrade(current)),
            (None, None) => false,
            _ => true,
        };
        bridge.sync_host(current_host.clone(), &mut core);
        // `mote.session` asked for another session on screen, or for the open
        // one again. A new host shows the open one.
        let wanted = current_host.as_ref().and_then(|host| host.shown());
        if port.show(wanted.clone()) {
            core.show(wanted.map(|shown| shown.label.clone()));
            if !pending_effects.contains(&Effect::Attach) {
                pending_effects.push(Effect::Attach);
            }
        }
        let mut appearance = port.session_appearance();
        appearance.effort = core.effort_display();
        bridge.set_appearance(appearance);
        if host_changed {
            ui_hooks_loaded = false;
            ui_hooks_key = None;
            theme_host = current_host.as_ref().map(Arc::downgrade);
            let (next_theme, has_themes, diagnostics) =
                resolve_theme(current_host.as_deref(), confirmed_theme.clone(), capability);
            theme = next_theme;
            host_has_themes = has_themes;
            apply_theme_palette(&mut sink, &theme, host_has_themes);
            if host_has_themes {
                bridge.set_theme(theme.active());
            } else {
                bridge.set_theme("");
            }
            bridge.mark_dirty();
            if !diagnostics.is_empty() {
                pending_effects.extend(core.notify_text(
                    NoticeLevel::Warning,
                    format!("theme: {}", diagnostics.join("; ")),
                ));
            }
        }
        // `mote.ui.set_look` swapped the look: redraw as Ctrl+O does, after
        // the hooks below are read again. A new host replays on its own.
        let look = current_host.as_ref().map(|loaded| loaded.look_revision());
        if look_seen != look {
            look_seen = look;
            if !host_changed {
                bridge.on_look_changed(&mut core);
                replay_future = None;
                replay_capture = None;
                if initial_resume_pending {
                    initial_reflow_until = Some(clock.now());
                } else {
                    view_replay_pending = true;
                    reflow.clear_pending_reflow();
                }
                pending_effects.push(core.render_live());
            }
        }
        let current_ui_key = current_host.as_ref().map(|loaded| loaded.ui_revision());
        if !ui_hooks_loaded || ui_hooks_key != current_ui_key {
            thinking_prefix_loaded = false;
            let (style, prefixes, composer_style, picker_style, transcript_style, warnings) =
                if let Some(loaded) = current_host.as_deref() {
                    let mut warnings = Vec::new();
                    let transcript_style = apply_ui_load(
                        loaded,
                        load_ui_transcript_style(loaded).await,
                        TranscriptStyle::default(),
                        &mut warnings,
                    );
                    let style = apply_ui_load(
                        loaded,
                        load_ui_markdown_style(loaded).await,
                        MarkdownStyle::default(),
                        &mut warnings,
                    );
                    let prefixes = apply_ui_load(
                        loaded,
                        load_ui_message_prefixes(loaded).await,
                        MessagePrefixes::default(),
                        &mut warnings,
                    );
                    let composer_style = apply_ui_option(
                        loaded,
                        load_ui_composer_style(loaded).await,
                        &mut warnings,
                    );
                    let picker_style =
                        apply_ui_option(loaded, load_ui_picker_style(loaded).await, &mut warnings);
                    (
                        style,
                        prefixes,
                        composer_style,
                        picker_style,
                        transcript_style,
                        warnings,
                    )
                } else {
                    (
                        MarkdownStyle::default(),
                        MessagePrefixes::default(),
                        None,
                        None,
                        TranscriptStyle::default(),
                        Vec::new(),
                    )
                };
            ui_hooks_loaded = true;
            ui_hooks_key = current_ui_key;
            let style_changed = core.set_markdown_style(style);
            let prefix_changed = core.set_message_prefixes(prefixes);
            let composer_changed = core.set_composer_style(composer_style);
            let picker_changed = core.set_picker_style(picker_style);
            let transcript_changed = core.set_transcript_style(transcript_style);
            history_summary.set_gap(transcript_style.gap);
            if style_changed
                || prefix_changed
                || composer_changed
                || picker_changed
                || transcript_changed
            {
                pending_effects.push(core.render_live());
            }
            if !warnings.is_empty() {
                pending_effects.extend(
                    core.notify_text(NoticeLevel::Warning, format!("ui: {}", warnings.join("; "))),
                );
            }
        }
        if core.thinking_visible() && !thinking_prefix_loaded {
            thinking_prefix_loaded = true;
            let mut warnings = Vec::new();
            let prefix = match current_host.as_deref() {
                Some(loaded) => apply_ui_load(
                    loaded,
                    load_ui_thinking_prefix(loaded).await,
                    super::render::thinking_prefix(),
                    &mut warnings,
                ),
                None => super::render::thinking_prefix(),
            };
            core.set_thinking_prefix(prefix);
            if !warnings.is_empty() {
                pending_effects.extend(
                    core.notify_text(NoticeLevel::Warning, format!("ui: {}", warnings.join("; "))),
                );
            }
        }
        // Right after a switch the port can be a step ahead of the core.
        if port
            .session_id()
            .is_none_or(|id| core.session_id() == Some(id))
        {
            let footer = current_host.as_deref().is_some_and(|loaded| {
                loaded
                    .ui_component(crate::extensions::host::UiSurface::Status)
                    .is_some()
            });
            pending_effects.extend(core.watch_context(bridge.appearance(), footer));
        }
        drop(current_host);
        core.set_group_open(bridge.group_open());
        // Notices posted by handlers that return no effects of their own.
        pending_effects.splice(0..0, core.take_notice_effects());
        // Every change is followed by this pass, so it is told before the
        // loop waits again, whether or not a frame is due. Until an attach,
        // the core can still hold the session that has left the screen.
        if !pending_effects.contains(&Effect::Attach) {
            report_status(&mut status, &core, &bridge, &mut sink);
        }
        if !pending_effects.is_empty() || !pending_closing_commits.is_empty() {
            let mut effects = std::mem::take(&mut pending_effects);
            // Persisted notices are saved with the session before the frame
            // draws. A failed save keeps the notice for this run.
            for order in core.take_persist_queue() {
                let Some(payload) = core.saved_notice_payload(order) else {
                    continue;
                };
                match port.save_notice(payload).await {
                    Ok(_) if core.shown().is_some() => core.notice_saved_elsewhere(order),
                    Ok(_) => core.notice_saved(order),
                    Err(fault) => core.notice_not_saved(
                        order,
                        &crate::terminal::frontend::render::fault_label(&fault),
                    ),
                }
            }
            after_drawn(&mut effects, core.take_notice_effects());
            let mut commit_batches = std::mem::take(&mut pending_closing_commits);
            let mut effects = std::collections::VecDeque::from(effects);
            while let Some(effect) = effects.pop_front() {
                if !matches!(
                    &effect,
                    Effect::Commit(_) | Effect::Live(_) | Effect::Notice(_)
                ) && !commit_batches.is_empty()
                {
                    draw_live(
                        &mut bridge,
                        &mut core,
                        &mut sink,
                        &mut pointer_capture,
                        &mut commit_batches,
                    )
                    .await?;
                }
                match effect {
                    Effect::ShowMain => {
                        if let Some(host) = port.ui_host() {
                            host.show(None);
                        }
                    }
                    Effect::Attach => {
                        let first_attach = attached_session.is_none();
                        let was_reload = reload_attach_pending;
                        reload_attach_pending = false;
                        match port.attach().await {
                            Ok(Attached {
                                snapshot,
                                source: new_source,
                            }) => {
                                let switched = match &attached_session {
                                    Some(previous) => previous != &snapshot.session,
                                    None => false,
                                };
                                let same_session =
                                    attached_session.as_ref() == Some(&snapshot.session);
                                let pending_initial = initial_resume_pending && same_session;
                                let (initial_replay, resume_replace) = if first_attach {
                                    (snapshot.through > 0, false)
                                } else if was_reload {
                                    if pending_initial {
                                        (true, initial_resume_replace)
                                    } else {
                                        (true, true)
                                    }
                                } else if switched {
                                    // Switching sessions always replaces, even
                                    // when the new session has no history.
                                    (true, true)
                                } else if pending_initial {
                                    (true, initial_resume_replace)
                                } else {
                                    (false, false)
                                };
                                let now = clock.now();
                                let pending_reflow = reflow.pending_until();
                                let previous_initial_deadline = initial_reflow_until;
                                let replay_was_replace = replay_capture
                                    .as_ref()
                                    .is_some_and(|capture| capture.kind == ReplayKind::Replace);
                                let retry_was_pending = replace_retry_immediate;
                                if switched {
                                    bridge.on_session_changed(&core, &snapshot);
                                    status.reset();
                                }
                                history_summary = ToolHistorySummaryState::new()
                                    .with_gap(core.transcript_style().gap);
                                history_catchup_active = false;
                                attached_session = Some(snapshot.session.clone());
                                let open_calls: Vec<_> = if bridge.has_host() {
                                    snapshot
                                        .calls
                                        .iter()
                                        .filter(|call| call.outcome().is_none())
                                        .cloned()
                                        .collect()
                                } else {
                                    Vec::new()
                                };
                                source = Some(new_source);
                                // An attach supersedes any in-flight replay and
                                // any replacement requested for the old boundary.
                                replay_future = None;
                                replay_capture = None;
                                replace_retry_immediate = false;
                                if switched || was_reload {
                                    reflow.clear_pending_reflow();
                                } else if initial_replay {
                                    // Keep an already-pending geometry debounce
                                    // across a same-session overflow attach.
                                    reflow.clear_pending_reflow();
                                } else if replay_was_replace || retry_was_pending {
                                    // Ordinary same-session reattach preserves an
                                    // existing debounce; a dropped in-flight
                                    // replacement reschedules one for the new
                                    // boundary at the current geometry.
                                    if pending_reflow.is_none() {
                                        reflow.schedule_debounced(now);
                                    }
                                }
                                if initial_replay {
                                    initial_resume_pending = true;
                                    initial_resume_error = false;
                                    initial_resume_replace = resume_replace;
                                    let preserved = if switched || was_reload {
                                        Some(now)
                                    } else {
                                        pending_reflow.or(previous_initial_deadline).or(Some(now))
                                    };
                                    initial_reflow_until = preserved;
                                    core.set_session_fresh(port.session_fresh());
                                    bridge.mark_dirty();
                                    pending_effects.extend(core.on_attached_replaying(snapshot));
                                } else {
                                    core.set_session_fresh(port.session_fresh());
                                    bridge.mark_dirty();
                                    if initial_resume_pending {
                                        initial_resume_pending = false;
                                        initial_resume_error = false;
                                        initial_resume_replace = false;
                                        initial_reflow_until = None;
                                    }
                                    pending_effects.extend(core.on_attached(snapshot));
                                    if core.paging_done() && !open_calls.is_empty() {
                                        bridge.seed_tool_calls(&open_calls);
                                    }
                                }
                                if port.shown().is_none()
                                    && let Some(why) = lost.take()
                                {
                                    pending_effects
                                        .extend(core.notify_text(NoticeLevel::Warning, why));
                                }
                                if first_attach && let Some(query) = port.take_session_picker() {
                                    pending_effects.extend(core.open_sessions(query));
                                }
                                if !startup_theme_diagnostics.is_empty() {
                                    let diagnostics =
                                        std::mem::take(&mut startup_theme_diagnostics);
                                    pending_effects.extend(core.notify_text(
                                        NoticeLevel::Warning,
                                        format!("theme: {}", diagnostics.join("; ")),
                                    ));
                                }
                            }
                            Err(fault) if let Some(shown) = port.shown() => {
                                lost = Some(shown.lost(&fault));
                                pending_effects.push(Effect::ShowMain);
                            }
                            Err(fault) => {
                                finish_editor(&mut editor_job, &mut sink).await;
                                if pointer_capture {
                                    let _ = sink.set_pointer_capture(false);
                                }
                                let _ = sink.live(&[format!("attach failed: {fault:?}")]);
                                let _ = sink.report_status(ProgramStatus::Error);
                                sink.keep_status();
                                return Err(fault);
                            }
                        }
                    }
                    Effect::Page(token) => {
                        let port = Arc::clone(&port);
                        let page_session = token.session.clone();
                        let through = token.through;
                        let cursor = token.cursor;
                        let limit = PAGE_LIMIT;
                        pages.push(Box::pin(async move {
                            let reply = port.page(page_session, through, cursor, limit).await;
                            (token, reply)
                        }) as PageReply);
                    }
                    Effect::Prompt(text) => {
                        let reply = port.prompt(text).await;
                        pending_effects.extend(core.on_control_reply(reply));
                    }
                    Effect::Steer(turn, text) => {
                        let reply = port.steer(turn, text).await;
                        pending_effects.extend(core.on_steer_reply(reply));
                    }
                    Effect::FollowUp(text) => {
                        let reply = port.followup(text).await;
                        pending_effects.extend(core.on_control_reply(reply));
                    }
                    Effect::RetryTurn => {
                        let reply = port.retry_turn().await;
                        pending_effects.extend(core.on_retry_reply(reply));
                    }
                    Effect::Interrupt(turn) => {
                        let reply = port.interrupt(turn).await;
                        pending_effects.extend(core.on_interrupt_reply(reply));
                    }
                    Effect::RunShell(shell) => {
                        shell_cancel = CancelToken::new();
                        let (cancel, sink) = (shell_cancel.clone(), core.shell_sink());
                        let port = Arc::clone(&port);
                        shell_jobs.push(Box::pin(async move {
                            port.run_shell(shell, cancel, sink).await
                        }));
                    }
                    Effect::StopShell => shell_cancel.cancel(),
                    Effect::ResumeFollowUps => {
                        let reply = port.resume_followups().await;
                        pending_effects.extend(core.on_followup_reply(reply, "resumed"));
                    }
                    Effect::RemoveFollowUp { number, id } => {
                        let reply = port.change_queue(QueueChange::Take { ids: vec![id] }).await;
                        pending_effects.extend(core.on_removed_followup(number, reply));
                    }
                    Effect::Invoke { name, args } => {
                        // A compaction runs inside this call, so say so first.
                        let compacts = name == COMMAND_COMPACT;
                        if compacts {
                            status.begin_compaction();
                            report_status(&mut status, &core, &bridge, &mut sink);
                        }
                        let rest = status.status(&core, None);
                        let (host, shown) = (bridge.host().cloned(), core.shown().is_some());
                        let call = port.invoke(&name, args);
                        let reply = telling_waits(call, host, rest, shown, &mut sink).await;
                        if compacts {
                            status.on_compacted(&reply);
                        }
                        if name == COMMAND_RELOAD && matches!(&reply, Ok(InvokeOutcome::Handled)) {
                            reload_attach_pending = true;
                        }
                        pending_effects.extend(core.on_invoke_reply(&name, reply));
                    }
                    Effect::UiCommand { name, args, draft } => {
                        let rest = status.status(&core, None);
                        let (host, shown) = (bridge.host().cloned(), core.shown().is_some());
                        let call = port.ui_command(&name, args, draft);
                        let reply = telling_waits(call, host, rest, shown, &mut sink).await;
                        let builtin_help = name == COMMAND_HELP
                            && reply.is_ok()
                            && core.definitions().iter().any(|definition| {
                                definition.name == COMMAND_HELP && definition.builtin
                            });
                        let mut effects = core.on_ui_reply(&name, reply);
                        if builtin_help {
                            let actions = bridge
                                .host()
                                .map(|host| host.action_registrations())
                                .unwrap_or_default();
                            let report =
                                help_report(core.definitions(), &actions, HelpFocus::composer());
                            let help = core.commit_help_report(&report.lines());
                            effects.splice(0..0, help);
                        }
                        pending_effects.extend(effects);
                    }
                    Effect::ThemeOpen => {
                        theme_before_picker = Some(theme.active().to_string());
                        let names = theme.names();
                        let active = theme.active().to_string();
                        core.open_theme_picker(names, &active);
                        // Inline output must not change underneath the picker.
                        if let Some(capture) = replay_capture.take() {
                            replay_future = None;
                            match capture.kind {
                                ReplayKind::Initial if initial_resume_pending => {
                                    initial_reflow_until = Some(clock.now());
                                }
                                ReplayKind::Replace if !initial_resume_pending => {
                                    replace_retry_immediate = true;
                                }
                                _ => {}
                            }
                        }
                        pending_effects.push(core.render_live());
                    }
                    Effect::ThemePreview { name } => match theme.preview(&name) {
                        Ok(()) => {
                            apply_theme_palette(&mut sink, &theme, host_has_themes);
                            bridge.set_theme(theme.active());
                            let diagnostics = theme.take_diagnostics();
                            if !diagnostics.is_empty() {
                                core.post_notice(
                                    format!("theme: {}", diagnostics.join("; ")),
                                    NoticeLevel::Warning,
                                );
                            }
                            bridge.mark_dirty();
                            pending_effects.push(core.render_live());
                        }
                        Err(error) => {
                            let diagnostics = theme.take_diagnostics();
                            let message = if diagnostics.is_empty() {
                                format!("{error:#}")
                            } else {
                                format!("{error:#}; {}", diagnostics.join("; "))
                            };
                            core.post_notice(format!("theme: {message}"), NoticeLevel::Error);
                            pending_effects.push(core.render_live());
                        }
                    },
                    Effect::ThemeCancel => {
                        let previous = theme_before_picker
                            .take()
                            .unwrap_or_else(|| theme.active().to_string());
                        if let Err(error) = theme.restore(&previous) {
                            core.post_notice(format!("theme: {error:#}"), NoticeLevel::Error);
                        }
                        apply_theme_palette(&mut sink, &theme, host_has_themes);
                        bridge.set_theme(theme.active());
                        bridge.mark_dirty();
                        pending_effects.push(core.render_live());
                    }
                    Effect::ThemeConfirm { name } => {
                        let previous = theme_before_picker
                            .take()
                            .unwrap_or_else(|| theme.active().to_string());
                        match theme.preview(&name) {
                            Ok(()) => {
                                let changed = theme.active() != previous;
                                let saved = match &settings_root {
                                    Some(root) => match save_preference(root, theme.active()) {
                                        Ok(()) => true,
                                        Err(error) => {
                                            core.post_notice(
                                                format!("theme: {error:#}"),
                                                NoticeLevel::Error,
                                            );
                                            false
                                        }
                                    },
                                    None => true,
                                };
                                if saved {
                                    confirmed_theme = Some(theme.active().to_string());
                                    apply_theme_palette(&mut sink, &theme, host_has_themes);
                                    bridge.set_theme(theme.active());
                                    bridge.mark_dirty();
                                    if changed {
                                        theme_rebuild_pending = true;
                                    }
                                } else {
                                    let restore_error = theme.restore(&previous).err();
                                    apply_theme_palette(&mut sink, &theme, host_has_themes);
                                    bridge.set_theme(theme.active());
                                    bridge.mark_dirty();
                                    if let Some(error) = restore_error {
                                        core.post_notice(
                                            format!(
                                                "theme: save failed; restore failed: {error:#}"
                                            ),
                                            NoticeLevel::Error,
                                        );
                                    }
                                }
                            }
                            Err(error) => {
                                core.post_notice(format!("theme: {error:#}"), NoticeLevel::Error);
                            }
                        }
                        pending_effects.push(core.render_live());
                    }
                    Effect::FetchDefinitions => {
                        let reply = port.command_definitions().await;
                        pending_effects.extend(core.on_definitions(reply));
                    }
                    Effect::SessionList {
                        all_directories,
                        query,
                    } => {
                        let reply = port.session_rows(all_directories).await;
                        pending_effects.extend(core.on_session_rows(
                            all_directories,
                            query,
                            crate::session_list::now_ms(),
                            reply,
                        ));
                    }
                    Effect::RewindList => {
                        let reply = port.rewind_targets().await;
                        pending_effects.extend(core.on_rewind_targets(reply));
                    }
                    effect @ (Effect::SessionSwitch { .. }
                    | Effect::SessionNew { .. }
                    | Effect::Rewind { .. }) => {
                        let before = port.ui_host();
                        let reply = match effect {
                            Effect::SessionSwitch { id } => port.session_switch(id).await,
                            Effect::SessionNew { title } => port.session_new(title).await,
                            Effect::Rewind { prompt } => port
                                .session_rewind(prompt)
                                .await
                                .map(|rewound| core.on_rewound(rewound)),
                            _ => unreachable!("matched above"),
                        };
                        // A failed switch may have closed this session and
                        // opened it again, which is a reload to the terminal.
                        let reopened = reply.is_err()
                            && match (&before, &port.ui_host()) {
                                (Some(before), Some(after)) => !Arc::ptr_eq(before, after),
                                (None, None) => false,
                                _ => true,
                            };
                        reload_attach_pending |= reopened;
                        pending_effects.extend(core.on_session_switched(reply, reopened));
                    }
                    Effect::SessionName { title } => {
                        let reply = port.session_name(title).await;
                        pending_effects.extend(core.on_session_message(reply));
                    }
                    Effect::LoadPrompts(load) => {
                        let port = Arc::clone(&port);
                        prompt_jobs.push(Box::pin(async move {
                            (load, port.saved_prompts(load.all_directories).await)
                        }));
                    }
                    Effect::SessionInfo => {
                        let reply = port.session_info().await;
                        pending_effects.extend(core.on_session_message(reply));
                    }
                    Effect::ProviderOverview { query } => {
                        let reply = port.provider_overview(false).await;
                        let opened = query.is_some();
                        pending_effects.extend(core.on_provider_overview(reply, query));
                        if opened && core.provider_picker().is_some() {
                            let port = Arc::clone(&port);
                            overview_jobs
                                .push(Box::pin(async move { port.provider_overview(true).await }));
                        }
                    }
                    Effect::ProviderSelect { key, save_default } => {
                        let reply = port.provider_select(key, save_default).await;
                        pending_effects.extend(core.on_provider_selected(reply));
                    }
                    Effect::McpPicker { id, action } => {
                        let port = Arc::clone(&port);
                        mcp_jobs.push(Box::pin(async move {
                            let outcome = match action {
                                Some(request) => {
                                    port.mcp_action(request.action, request.name, request.review)
                                        .await
                                }
                                None => Ok(()),
                            };
                            (id, outcome, port.mcp_overview().await)
                        }));
                    }
                    Effect::ProviderCycle => {
                        let reply = port.provider_cycle().await;
                        pending_effects.extend(core.on_provider_selected(reply));
                    }
                    Effect::Effort { arguments } => {
                        let reply = port.effort_command(arguments).await;
                        pending_effects.extend(core.on_effort_command(reply));
                    }
                    Effect::EffortRefresh => {
                        let reply = port.effort_status().await;
                        pending_effects.extend(core.on_effort_status(reply));
                    }
                    Effect::ProviderModel { arguments } => {
                        let reply = port.provider_model(arguments).await;
                        pending_effects.extend(core.on_provider_selected(reply));
                    }
                    Effect::ProviderLogin { arguments } => {
                        let port = Arc::clone(&port);
                        provider_jobs.push(Box::pin(async move {
                            ProviderJobReply::Login(port.provider_login(arguments).await)
                        }));
                    }
                    Effect::ProviderSecret { secret } => {
                        let secret = secret.into_string();
                        let port = Arc::clone(&port);
                        provider_jobs.push(Box::pin(async move {
                            ProviderJobReply::Secret(port.provider_secret(secret).await)
                        }));
                    }
                    Effect::ProviderCancelSecret => {
                        let port = Arc::clone(&port);
                        provider_jobs.push(Box::pin(async move {
                            ProviderJobReply::Cancel(port.provider_cancel_secret().await)
                        }));
                    }
                    Effect::ProviderLogout { arguments } => {
                        let port = Arc::clone(&port);
                        provider_jobs.push(Box::pin(async move {
                            ProviderJobReply::Logout(port.provider_logout(arguments).await)
                        }));
                    }
                    Effect::CompleteArgument {
                        name,
                        prefix,
                        preceding,
                    } => {
                        let reply = port.complete_argument(&name, &prefix, preceding).await;
                        pending_effects.extend(core.on_completions(reply));
                    }
                    Effect::Commit(lines) => {
                        let styled = core.take_styled_commit().unwrap_or_else(|| {
                            crate::terminal::frontend::styled::from_plain_lines(&lines)
                        });
                        commit_batches.push(styled);
                    }
                    Effect::Notice(order) => {
                        // Draw through the notice hook, then commit. The hook's
                        // own diagnostics and nested notices are native.
                        let width = core.notice_width();
                        let render = match (bridge.host().is_some(), core.recorded_notice(order)) {
                            (true, Some(record)) => {
                                Some(bridge.render_notice(&record, width, false).await)
                            }
                            _ => None,
                        };
                        let (rows, diagnostics) = match render {
                            Some(render) => (render.rows, render.diagnostics),
                            None => (None, Vec::new()),
                        };
                        // Commit in this batch, so the frame that drops
                        // the rows the notice replaces also draws it.
                        for effect in core.commit_notice(order, rows).into_iter().rev() {
                            effects.push_front(effect);
                        }
                        for diagnostic in diagnostics {
                            pending_effects.extend(core.notice_native(diagnostic));
                        }
                    }
                    Effect::Live(_) if commit_batches.is_empty() && core.prompt_in_flight() => {}
                    Effect::Live(_) => {
                        draw_live(
                            &mut bridge,
                            &mut core,
                            &mut sink,
                            &mut pointer_capture,
                            &mut commit_batches,
                        )
                        .await?;
                        // The frame's refresh may have drained host notices
                        // into the core; draw them in the next batch.
                        pending_effects.extend(core.take_notice_effects());
                    }
                    Effect::ReplayView => {
                        // A replay in flight holds the old view: drop it and
                        // redraw once. A pending resize is covered by the
                        // same replacement, so it is cleared too.
                        replay_future = None;
                        replay_capture = None;
                        bridge.set_expanded(core.expanded());
                        if initial_resume_pending {
                            initial_reflow_until = Some(clock.now());
                        } else {
                            view_replay_pending = true;
                            reflow.clear_pending_reflow();
                        }
                    }
                    Effect::OpenExternalEditor => {
                        if editor_job.is_none() {
                            input.suspend();
                            match sink.suspend() {
                                Ok(()) => {
                                    editor_job =
                                        Some(editor.edit(&core.composer().expanded_draft()))
                                }
                                Err(error) => {
                                    editor_result = Some(Err(error.into()));
                                }
                            }
                        }
                    }
                    Effect::Resize { width, height } => {
                        core.release_composer_hold();
                        sink.resize(width, height)
                            .map_err(|error| Fault::Read(error.to_string()))?;
                    }
                    Effect::Quit => {
                        if pointer_capture {
                            let _ = sink.set_pointer_capture(false);
                        }
                        sink.finish()
                            .map_err(|error| Fault::Read(error.to_string()))?;
                        return Ok(());
                    }
                    Effect::Fatal(fault) => {
                        // Clean terminal exit with the session error
                        // (e.g. `Fault::Save`): finish the sink, then
                        // propagate instead of hanging or reporting Ok.
                        finish_editor(&mut editor_job, &mut sink).await;
                        if pointer_capture {
                            let _ = sink.set_pointer_capture(false);
                        }
                        // It stays, so that another tab sees why Mote is gone.
                        let _ = sink.report_status(ProgramStatus::Error);
                        sink.keep_status();
                        let _ = sink.finish();
                        return Err(fault);
                    }
                }
            }
            if !commit_batches.is_empty() {
                draw_live(
                    &mut bridge,
                    &mut core,
                    &mut sink,
                    &mut pointer_capture,
                    &mut commit_batches,
                )
                .await?;
                pending_effects.extend(core.take_notice_effects());
            }
            continue;
        }

        if core.is_quit() || eof_drain {
            if pointer_capture {
                let _ = sink.set_pointer_capture(false);
            }
            let _ = sink.finish();
            return Ok(());
        }

        let now = clock.now();
        let geometry = capture_geometry(&core);
        let geometry_changed = reflow.note_geometry(geometry.width, geometry.height);
        if geometry_changed {
            if let Some(capture) = replay_capture.take() {
                replay_future = None;
                if capture.kind == ReplayKind::Replace && !initial_resume_pending {
                    replace_retry_immediate = false;
                }
            }
            if initial_resume_pending {
                initial_resume_error = false;
                initial_reflow_until = Some(now + TRANSCRIPT_REFLOW_DEBOUNCE);
            } else {
                reflow.schedule_debounced(now);
            }
        }

        if let Some(capture) = replay_capture.as_ref() {
            let current_host = port.ui_host();
            let check = replay_check(
                capture,
                &core,
                &current_host,
                theme.active(),
                geometry,
                initial_resume_pending,
                initial_resume_error,
                None,
            );
            if !check.fresh() {
                let capture = replay_capture.take().expect("checked above");
                replay_future = None;
                schedule_stale_retry(
                    &capture,
                    &check,
                    now,
                    initial_resume_pending,
                    initial_resume_error,
                    theme_rebuild_pending,
                    &mut initial_reflow_until,
                    &mut replace_retry_immediate,
                );
            }
        }

        let blocked = core.provider_modal_active();
        if replay_future.is_none() && !blocked {
            let start_kind = if initial_resume_pending && !initial_resume_error {
                if initial_reflow_until.is_none_or(|deadline| now >= deadline) {
                    initial_reflow_until = None;
                    theme_rebuild_pending = false;
                    replace_retry_immediate = false;
                    reflow.clear_pending_reflow();
                    Some(ReplayKind::Initial)
                } else {
                    None
                }
            } else if !initial_resume_pending && core.paging_done() {
                let explicit =
                    theme_rebuild_pending || replace_retry_immediate || view_replay_pending;
                if explicit {
                    view_replay_pending = false;
                    theme_rebuild_pending = false;
                    replace_retry_immediate = false;
                    reflow.clear_pending_reflow();
                    Some(ReplayKind::Replace)
                } else if reflow.pending_is_due(now) {
                    reflow.clear_pending_reflow();
                    Some(ReplayKind::Replace)
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(kind) = start_kind {
                let boundary = core.transcript_boundary();
                let current_host = port.ui_host();
                // Appended rows follow notices already committed, so only a
                // full replacement replays them.
                let replaces = !matches!(kind, ReplayKind::Initial) || initial_resume_replace;
                let capture = ReplayCapture {
                    kind,
                    boundary,
                    host: current_host.as_ref().map(Arc::downgrade),
                    theme: theme.active().to_string(),
                    geometry,
                    replace_existing: initial_resume_replace,
                    view: core.replay_view(),
                };
                let future = core.prepare_replay_with_theme(
                    Arc::clone(&port),
                    current_host,
                    theme.active().to_string(),
                    replaces,
                    bridge.now_ms(),
                );
                replay_capture = Some(capture);
                replay_future = Some(Box::pin(future));
            }
        }

        let replay_deadline = if replay_future.is_some() || blocked {
            None
        } else if initial_resume_pending {
            if initial_resume_error {
                None
            } else {
                initial_reflow_until
            }
        } else if core.paging_done() {
            reflow.pending_until()
        } else {
            None
        };
        let clock_for_timer = Arc::clone(&clock);
        let replay_timer = async move {
            match replay_deadline {
                Some(deadline) => {
                    let remaining = deadline.saturating_duration_since(clock_for_timer.now());
                    tokio::time::sleep(remaining).await;
                }
                None => std::future::pending().await,
            }
        };
        tokio::pin!(replay_timer);

        let want_tick = core.wants_tick();
        // Timers of plugins (`mote.ui.request_refresh` with a delay and
        // `mote.ui.after`) run when they are due and not on the next tick.
        // The wake-up stays the same while other events pass, or enough of them
        // would put it off for ever.
        plugin_wake = bridge.next_timer().map(|due| match plugin_wake {
            Some((same, wake)) if same == due => (due, wake),
            _ => {
                let wait = due.saturating_duration_since(clock.now());
                let wake = tokio::time::Instant::now() + wait.max(SHORTEST_TIMER);
                (due, wake)
            }
        });
        let plugin_timer = async move {
            match plugin_wake {
                Some((_, wake)) => tokio::time::sleep_until(wake).await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(plugin_timer);
        let interval = config.tick_interval;

        let input_future = input.next();
        tokio::pin!(input_future);
        let recv_future = async {
            match source.as_mut() {
                Some(source) => source.recv().await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(recv_future);
        // Idle refresh wake-up: the host registers interest
        // *before* checking, so recreating this future each pass
        // cannot miss a queued request. `wait_for_refresh` never
        // drains — the drain happens inside the bridge refresh
        // that follows. A `false` wake means our host generation
        // retired: drop the stale snapshot and re-read the port.
        let refresh_host = bridge.host().cloned();
        let refresh_wait = async move {
            match refresh_host {
                Some(loaded) => loaded.wait_for_refresh().await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(refresh_wait);
        // A wait that a plugin declares or ends changes no view, so it has a
        // wake-up of its own. The next pass reports it.
        let wait_host = bridge.host().cloned();
        let wait_changed = async move {
            match wait_host {
                Some(loaded) => loaded.wait_changed().await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(wait_changed);
        let mut replay_result: Option<ResultOf<TranscriptReplay>> = None;

        tokio::select! {
            biased;
            result = async {
                match editor_job.as_mut() {
                    Some(job) => job.await,
                    None => std::future::pending().await,
                }
            }, if editor_job.is_some() => {
                editor_job = None;
                editor_result = Some(result);
            }
            result = async {
                match replay_future.as_mut() {
                    Some(future) => future.await,
                    None => std::future::pending().await,
                }
            }, if replay_future.is_some() && !blocked => {
                replay_result = Some(result);
            }
            Some((token, reply)) = pages.next() => {
                let valid_catchup = matches!(&token.purpose, PagePurpose::CatchUp)
                    && core.accepts_catchup_token(&token);
                if valid_catchup {
                    let final_page = match &reply {
                        Ok(page) => {
                            let cursor =
                                page.next.unwrap_or_else(|| token.through.saturating_add(1));
                            !(cursor <= token.through && !page.records.is_empty())
                        }
                        Err(_) => true,
                    };
                    let mut catchup_rows = None;
                    let mut styled = false;
                    if let (Some(loaded), Ok(page)) = (bridge.host().cloned(), &reply) {
                        if !history_catchup_active {
                            history_summary = ToolHistorySummaryState::new().with_gap(core.transcript_style().gap);
                            history_catchup_active = true;
                        }
                        history_summary.set_thinking_visible(core.thinking_visible());
                        let blocks = history_summary
                            .render_page_styled(
                                &loaded,
                                &page.records,
                                core.width(),
                                core.markdown_style(),
                                core.message_prefixes(),
                            )
                            .await;
                        catchup_rows = Some(
                            blocks
                                .into_iter()
                                .map(|block| (block.pos, block.rows))
                                .collect::<Vec<_>>(),
                        );
                        styled = true;
                    }
                    if final_page {
                        if styled {
                            let loaded = bridge.host().cloned().expect("styled requires host");
                            let buffered = core.buffered_records();
                            if !buffered.is_empty() {
                                let blocks = history_summary
                                    .render_page_styled(
                                        &loaded,
                                        &buffered,
                                        core.width(),
                                        core.markdown_style(),
                                        core.message_prefixes(),
                                    )
                                    .await;
                                core.set_buffered_rendered(
                                    blocks
                                        .into_iter()
                                        .map(|block| (block.pos, block.rows))
                                        .collect(),
                                );
                            }
                            if core.active_turn().is_some() {
                                let pending = history_summary.drain_pending_calls();
                                if !pending.is_empty() {
                                    let activities: Vec<CallActivity> = pending
                                        .iter()
                                        .cloned()
                                        .map(|call| CallActivity {
                                            id: call.id,
                                            name: call.name,
                                            parent: None,
                                            state: crate::contracts::CallState::Accepted,
                                            preview: None,
                                        })
                                        .collect();
                                    bridge.seed_tool_calls(&activities);
                                    let _ = bridge.feed_tool_record(&calls_record(pending));
                                }
                            } else {
                                let tail = history_summary
                                    .finish_styled(&loaded, core.width())
                                    .await;
                                if !tail.is_empty() {
                                    core.set_buffered_tail_rendered(tail);
                                }
                            }
                        }
                        history_catchup_active = false;
                        history_summary = ToolHistorySummaryState::new().with_gap(core.transcript_style().gap);
                    }
                    if styled {
                        pending_effects.extend(core.on_page_styled(
                            token,
                            reply,
                            catchup_rows,
                            None,
                        ));
                    } else {
                        pending_effects.extend(core.on_page(token, reply));
                    }
                } else {
                    pending_effects.extend(core.on_page(token, reply));
                }
            }
            Some(reply) = overview_jobs.next(), if !overview_jobs.is_empty() => {
                pending_effects.extend(core.on_provider_overview(reply, None));
            }
            Some(reply) = shell_jobs.next(), if !shell_jobs.is_empty() => {
                bridge.mark_dirty();
                status.on_shell_done(&reply);
                pending_effects.extend(core.on_shell_done(reply));
            }
            Some((load, reply)) = prompt_jobs.next(), if !prompt_jobs.is_empty() => {
                bridge.mark_dirty();
                pending_effects.extend(core.on_saved_prompts(load, reply));
            }
            Some((id, action, overview)) = mcp_jobs.next(), if !mcp_jobs.is_empty() => {
                pending_effects.extend(core.on_mcp_picker_reply(id, action, overview));
                watch_mcp(&core, &port, &mut mcp_watch);
            }
            Some((id, overview)) = mcp_watch.next(), if !mcp_watch.is_empty() => {
                pending_effects.extend(core.on_mcp_picker_change(id, overview));
                watch_mcp(&core, &port, &mut mcp_watch);
            }
            Some(job) = provider_jobs.next(), if !provider_jobs.is_empty() => {
                match job {
                    ProviderJobReply::Login(reply) => {
                        pending_effects.extend(core.on_provider_login(reply));
                    }
                    ProviderJobReply::Secret(reply) => {
                        pending_effects.extend(core.on_provider_secret(reply));
                    }
                    ProviderJobReply::Cancel(reply) => {
                        pending_effects.extend(core.on_provider_cancel_secret(reply));
                    }
                    ProviderJobReply::Logout(reply) => {
                        pending_effects.extend(core.on_provider_logout(reply));
                    }
                }
            }
            event = &mut recv_future, if !source_done => {
                match event {
                    Some(event) => {
                        bridge.mark_dirty();
                        // Mirror tool-group lifecycle into the
                        // tracker *before* the core commits
                        // anything for this event: close rows land
                        // ahead of the closing text (decision
                        // 0020). Gated on paging completion so
                        // catch-up history is never overtaken.
                        // Page replies never reach the tracker; replay
                        // presents accepted source without rerunning it.
                        let mut effects: Vec<Effect> = Vec::new();
                        // A look can change while a call runs (a tool sets it). Adopt
                        // the current host before this event closes or styles rows, so a
                        // group is never drawn by the host that was replaced.
                        bridge.sync_host(port.ui_host(), &mut core);
                        let loaded = bridge.host().cloned();
                        let track_live = loaded.is_some() && core.paging_done();
                        let tracker_owns_record = if track_live {
                            let loaded = loaded.as_ref().expect("checked above");
                            match &event {
                                LiveEvent::Call { call, .. } => {
                                    let _ = bridge.on_tool_call_styled(call.clone());
                                    false
                                }
                                LiveEvent::Preview { preview, .. } => {
                                    let closing = close_group_for_reply(
                                        &mut bridge, loaded, &preview.text, &preview.thinking, core.thinking_visible(),
                                    ).await;
                                    if !closing.is_empty() {
                                        pending_closing_commits.push(core.place_commit(BlockKind::ToolGroup, closing));
                                    }
                                    false
                                }
                                LiveEvent::Accepted { record, .. } => {
                                    let (closing, owned) =
                                        track_record(&mut bridge, loaded, record, core.thinking_visible()).await;
                                    if !closing.is_empty() {
                                        pending_closing_commits.push(core.place_commit(BlockKind::ToolGroup, closing));
                                    }
                                    owned
                                }
                                LiveEvent::Completed { .. }
                                | LiveEvent::Failed { .. }
                                | LiveEvent::Interrupted { .. } => {
                                    let closing = bridge
                                        .on_turn_end_styled_loaded(loaded)
                                        .await;
                                    if !closing.is_empty() {
                                        pending_closing_commits.push(core.place_commit(BlockKind::ToolGroup, closing));
                                    }
                                    false
                                }
                                _ => false,
                            }
                        } else {
                            false
                        };
                        if let (Some(loaded), LiveEvent::Accepted { record, .. }) = (&loaded, &event) {
                            draw_agent_message(&mut core, loaded, record).await;
                        }
                        core.set_tracker_active(tracker_owns_record);
                        core.set_group_open(bridge.group_open());
                        status.on_live(&event);
                        effects.extend(core.on_live(event));
                        pending_effects.extend(effects);
                    }
                    None => match port.shown() {
                        // Its process has ended.
                        Some(shown) => {
                            lost = Some(format!("{} has ended", shown.label.title));
                            pending_effects.push(Effect::ShowMain);
                        }
                        None => source_done = true,
                    },
                }
            }
            input = &mut input_future, if !input_done && editor_job.is_none() => {
                match input {
                    Some(event) => {
                        bridge.mark_dirty();
                        core.set_model_missing(port.model_missing());
                        // Before a plugin can take the key, which may be slow.
                        status.on_input(&event);
                        report_status(&mut status, &core, &bridge, &mut sink);
                        // The bridge routes through editor / menu /
                        // shortcut stages when a host is present;
                        // `None` (no host, or an explicit fall-through)
                        // keeps the legacy core
                        // interpretation of the same event.
                        let theme_command_submit = matches!(&event, InputEvent::Enter)
                            && core
                                .draft()
                                .trim_start()
                                .strip_prefix('/')
                                .and_then(|rest| rest.split_whitespace().next())
                                == Some("theme");
                        // A key action or a picker's choice may wait.
                        let rest = status.status(&core, None);
                        let (host, shown) = (bridge.host().cloned(), core.shown().is_some());
                        let effects = if core.provider_modal_active()
                            || is_provider_global_shortcut(&event)
                            || theme_command_submit
                        {
                            let mut effects = core.on_input(event);
                            let call = bridge.finish_pick(&mut core);
                            effects.extend(telling_waits(call, host, rest, shown, &mut sink).await);
                            effects
                        } else {
                            let call = bridge.route_input(&mut core, &event);
                            match telling_waits(call, host, rest, shown, &mut sink).await {
                                Some(effects) => {
                                    core.disarm_rewind();
                                    effects
                                }
                                None => core.on_input(event),
                            }
                        };
                        pending_effects.extend(effects);
                        pending_effects.extend(core.take_prompt_loads());
                    }
                    None => input_done = true,
                }
            }
            ready = &mut refresh_wait, if bridge.has_host() && !eof_drain => {
                if ready {
                    bridge.refresh_late_suggestions(&mut core).await;
                    bridge.mark_dirty();
                    pending_effects.push(core.render_live());
                } else {
                    bridge.sync_host(port.ui_host(), &mut core);
                }
            }
            _ = &mut wait_changed, if bridge.has_host() && !eof_drain => {}
            _ = &mut replay_timer, if replay_deadline.is_some() => {}
            _ = tokio::time::sleep(Duration::ZERO), if (input_done || source_done)
                && replay_future.is_none()
                && editor_job.is_none()
                && prompt_jobs.is_empty() =>
            {
                // Nothing queued was ready in this pass: the drain
                // is complete. Effects produced by the last drained
                // events are processed at the top of the loop
                // (and a fatal one returns its error there) before
                // the exit check above runs again.
                eof_drain = true;
            }
            // Effects deferred by the last batch (host notices drained during
            // a frame) run now, instead of waiting for the next input.
            _ = std::future::ready(()), if !pending_effects.is_empty() => {}
            _ = &mut plugin_timer => {
                plugin_wake = None;
                // The clock of the interface decides. If it is behind, the next
                // pass waits again.
                if bridge.next_timer().is_some_and(|due| due <= clock.now()) {
                    bridge.mark_dirty();
                    pending_effects.push(core.render_live());
                }
            }
            _ = &mut tick_sleep, if want_tick => {
                tick_sleep
                    .as_mut()
                    .reset(tokio::time::Instant::now() + interval);
                let effects = core.on_input(InputEvent::Tick);
                if !effects.is_empty() {
                    bridge.mark_dirty();
                    pending_effects.extend(effects);
                    pending_effects.push(core.render_live());
                }
            }
        }

        if let Some(result) = replay_result {
            replay_future = None;
            if let Some(capture) = replay_capture.take() {
                let current_host = port.ui_host();
                let current_geometry = capture_geometry(&core);
                let check = replay_check(
                    &capture,
                    &core,
                    &current_host,
                    theme.active(),
                    current_geometry,
                    initial_resume_pending,
                    initial_resume_error,
                    Some(&result),
                );
                if check.fresh() {
                    match (capture.kind, result) {
                        (ReplayKind::Initial, Ok(replay)) => {
                            core.set_last_block(replay.last_block);
                            core.release_composer_hold();
                            let host = bridge.host().cloned();
                            let held = match &host {
                                Some(_) => core.take_held_records(&replay.boundary),
                                None => Vec::new(),
                            };
                            let effects = core.adopt_replayed_transcript(&replay.boundary);
                            pending_effects.extend(effects);
                            let (open_calls, held_calls) =
                                split_held_calls(core.open_calls(), &held);
                            if core.paging_done() {
                                bridge.seed_tool_calls(&open_calls);
                            }
                            // The replay leaves out the calls that still ran,
                            // and the tracker has seen neither them nor what
                            // was accepted during the read. Show it both, so a
                            // result joins its call.
                            if let Some(loaded) = host {
                                if !replay.open_calls.is_empty() {
                                    bridge.feed_tool_record(&calls_record(replay.open_calls));
                                }
                                let caught_up = !held.is_empty();
                                for record in held {
                                    let (closing, owned) = track_record(
                                        &mut bridge,
                                        &loaded,
                                        &record,
                                        core.thinking_visible(),
                                    )
                                    .await;
                                    if !closing.is_empty() {
                                        pending_effects
                                            .push(core.emit_block(BlockKind::ToolGroup, closing));
                                    }
                                    core.set_tracker_active(owned);
                                    draw_agent_message(&mut core, &loaded, &record).await;
                                    // Turn 0: the turn may have ended since.
                                    pending_effects.extend(
                                        core.on_live(LiveEvent::Accepted { turn: 0, record }),
                                    );
                                }
                                if core.paging_done() {
                                    bridge.seed_tool_calls(&held_calls);
                                }
                                if caught_up && core.active_turn().is_none() {
                                    let closing = bridge.on_turn_end_styled_loaded(&loaded).await;
                                    if !closing.is_empty() {
                                        pending_effects
                                            .push(core.emit_block(BlockKind::ToolGroup, closing));
                                    }
                                }
                            }
                            if capture.replace_existing {
                                let live = resolve_live_frame(
                                    &mut bridge,
                                    &mut core,
                                    &mut sink,
                                    &mut pointer_capture,
                                )
                                .await?;
                                sink.replace_styled_with_live(&replay.rows, &live)
                                    .map_err(|error| Fault::Read(error.to_string()))?;
                            } else {
                                sink.commit_styled(&replay.rows)
                                    .map_err(|error| Fault::Read(error.to_string()))?;
                            }
                            initial_resume_pending = false;
                            initial_resume_error = false;
                            initial_resume_replace = false;
                            initial_reflow_until = None;
                            theme_rebuild_pending = false;
                            replace_retry_immediate = false;
                            reflow.clear_pending_reflow();
                        }
                        (ReplayKind::Initial, Err(fault)) => {
                            pending_effects.extend(core.notify_text(
                                NoticeLevel::Error,
                                format!(
                                    "history replay failed: {fault:?}; resize or /reload to retry"
                                ),
                            ));
                            initial_resume_error = true;
                            initial_reflow_until = None;
                        }
                        (ReplayKind::Replace, Ok(replay)) => {
                            core.release_composer_hold();
                            theme_rebuild_pending = false;
                            replace_retry_immediate = false;
                            reflow.clear_pending_reflow();
                            // The replacement already prints every resolved call
                            // through the boundary. Restart the tool tracker so
                            // its open group cannot commit those calls again when
                            // the turn settles, and track only the calls still
                            // open, as the initial replay does.
                            bridge.reset_views_after_replay();
                            let open_calls = core.open_calls();
                            if !open_calls.is_empty() {
                                bridge.seed_tool_calls(&open_calls);
                            }
                            let effects = core.on_transcript_replaced(replay.last_block);
                            let live = resolve_live_frame(
                                &mut bridge,
                                &mut core,
                                &mut sink,
                                &mut pointer_capture,
                            )
                            .await?;
                            sink.replace_styled_with_live(&replay.rows, &live)
                                .map_err(|error| Fault::Read(error.to_string()))?;
                            pending_effects.extend(effects);
                        }
                        (ReplayKind::Replace, Err(fault)) => {
                            pending_effects.extend(core.notify_text(NoticeLevel::Error, format!(
                                "transcript replay failed: {fault:?}; resize or /reload to retry"
                            )));
                        }
                    }
                } else {
                    schedule_stale_retry(
                        &capture,
                        &check,
                        clock.now(),
                        initial_resume_pending,
                        initial_resume_error,
                        theme_rebuild_pending,
                        &mut initial_reflow_until,
                        &mut replace_retry_immediate,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::ControlReply;
    use crate::contracts::UserText;
    use crate::contracts::{
        Entry, Fault, InvokeOutcome, LiveEvent, Page, Phase, Record, Snapshot, Undelivered,
    };
    use crate::terminal::frontend::clock::ManualClock;
    use crate::terminal::frontend::input::{QueueInput, SharedQueueInput};
    use crate::terminal::frontend::program_status::StatusReport;
    use crate::terminal::frontend::session_port::{Attached, LiveSource, SessionPort};
    use crate::terminal::frontend::styled::Caret;
    use crate::terminal::frontend::writer::{CaptureSink, TypedTraceEntry, WriteKind};
    use std::collections::VecDeque;
    use std::sync::Mutex as StdMutex;

    struct FakeSource {
        events: VecDeque<LiveEvent>,
        never_eof: bool,
    }

    impl LiveSource for FakeSource {
        fn recv(&mut self) -> Pending<'_, Option<LiveEvent>> {
            if let Some(event) = self.events.pop_front() {
                return Box::pin(async move { Some(event) });
            }
            if self.never_eof {
                // A live session receiver with nothing (yet) to
                // deliver: pending forever, never EOF.
                Box::pin(std::future::pending())
            } else {
                Box::pin(async move { None })
            }
        }
    }

    #[derive(Default)]
    struct FakeState {
        prompts: Vec<String>,
        invokes: Vec<(String, Vec<String>)>,
        invoke_outcome: Option<InvokeOutcome>,
        interrupts: Vec<crate::contracts::TurnId>,
        host: Option<Arc<crate::extensions::host::Loaded>>,
        pending_input: Vec<crate::contracts::PendingInput>,
        ended: bool,
    }

    struct FakePort {
        state: Arc<StdMutex<FakeState>>,
        snapshot_through: u64,
        page_records: Vec<Record>,
        live_events: Vec<LiveEvent>,
        source_never_eof: bool,
    }

    impl SessionPort for FakePort {
        fn attach(&self) -> Pending<'_, ResultOf<Attached>> {
            let snapshot = Snapshot {
                ended_undelivered: None,
                session: Some("s1".to_string()),
                turn: None,
                phase: Phase::Idle,
                step: 0,
                attempt: 0,
                through: self.snapshot_through,
                confirmed_through: self.snapshot_through,
                pending_input: self.state.lock().unwrap().pending_input.clone(),
                partial_reply: String::new(),
                partial_thinking: String::new(),
                provisional_tool: None,
                calls: Vec::new(),
                effort: Default::default(),
            };
            let source = FakeSource {
                events: self.live_events.iter().cloned().collect(),
                never_eof: self.source_never_eof,
            };
            Box::pin(async move {
                Ok(Attached {
                    snapshot,
                    source: Box::new(source),
                })
            })
        }

        fn page(
            &self,
            _session: Option<crate::contracts::SessionId>,
            _through: crate::contracts::Pos,
            cursor: crate::contracts::Pos,
            limit: usize,
        ) -> Pending<'_, ResultOf<Page>> {
            let records: Vec<Record> = self
                .page_records
                .iter()
                .filter(|record| record.pos >= cursor)
                .take(limit)
                .cloned()
                .collect();
            let next = if records.len() < limit {
                None
            } else {
                records.last().map(|record| record.pos + 1)
            };
            Box::pin(async move { Ok(Page { records, next }) })
        }

        fn invoke(
            &self,
            name: &str,
            arguments: Vec<String>,
        ) -> Pending<'_, ResultOf<InvokeOutcome>> {
            let state = Arc::clone(&self.state);
            let name = name.to_string();
            Box::pin(async move {
                let outcome = {
                    let mut state = state.lock().unwrap();
                    state.invokes.push((name.clone(), arguments));
                    state.invoke_outcome.clone()
                };
                Ok(outcome.unwrap_or(InvokeOutcome::Handled))
            })
        }

        fn command_definitions(
            &self,
        ) -> Pending<'_, ResultOf<Vec<crate::commands::CommandDefinition>>> {
            Box::pin(async move { Ok(Vec::new()) })
        }

        fn complete_argument(
            &self,
            _name: &str,
            _prefix: &str,
            _preceding: Vec<String>,
        ) -> Pending<'_, ResultOf<Vec<String>>> {
            Box::pin(async move { Ok(Vec::new()) })
        }

        fn ui_command(
            &self,
            _name: &str,
            _arguments: Vec<String>,
            _draft: String,
        ) -> Pending<'_, ResultOf<Option<String>>> {
            Box::pin(async move { Ok(None) })
        }

        fn prompt(&self, text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
            let state = Arc::clone(&self.state);
            Box::pin(async move {
                state.lock().unwrap().prompts.push(text.text);
                Ok(ControlReply::Started(1))
            })
        }

        fn steer(
            &self,
            turn: crate::contracts::TurnId,
            _text: UserText,
        ) -> Pending<'_, ResultOf<ControlReply>> {
            Box::pin(async move { Ok(ControlReply::Queued(turn)) })
        }

        fn followup(&self, _text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
            Box::pin(async move { Ok(ControlReply::QueuedForLater) })
        }

        fn interrupt(&self, turn: crate::contracts::TurnId) -> Pending<'_, ResultOf<ControlReply>> {
            let state = Arc::clone(&self.state);
            Box::pin(async move {
                state.lock().unwrap().interrupts.push(turn);
                Ok(ControlReply::Stopping(turn))
            })
        }

        fn ended(&self) -> bool {
            self.state.lock().unwrap().ended
        }

        fn ui_host(&self) -> Option<Arc<crate::extensions::host::Loaded>> {
            self.state.lock().unwrap().host.clone()
        }

        fn resume_followups(&self) -> Pending<'_, ResultOf<()>> {
            Box::pin(async move { Ok(()) })
        }
    }

    #[test]
    fn a_shown_session_that_is_lost_says_why_in_plain_words() {
        let state = Arc::new(StdMutex::new(FakeState::default()));
        let shown = crate::terminal::frontend::shown::Shown {
            session: Arc::new(FakePort {
                state: Arc::clone(&state),
                snapshot_through: 0,
                page_records: Vec::new(),
                live_events: Vec::new(),
                source_never_eof: true,
            }),
            label: crate::terminal::frontend::shown::ShownAs {
                title: "helper".into(),
                ..Default::default()
            },
        };
        let fault = Fault::Invalid("it does not answer".into());
        assert_eq!(
            shown.lost(&fault),
            "helper cannot be shown: it does not answer"
        );
        state.lock().unwrap().ended = true;
        assert_eq!(shown.lost(&fault), "helper has ended");
    }

    fn typed(text: &str) -> Vec<InputEvent> {
        text.chars().map(InputEvent::Char).collect()
    }

    /// The rows of a frame, with `‸` where the cursor is.
    fn rows(entry: &TypedTraceEntry) -> Vec<String> {
        crate::terminal::frontend::styled::plain_with_caret(&entry.lines)
    }

    #[tokio::test]
    async fn loop_prints_history_prompt_and_streamed_reply_once() {
        let clock = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let trace = sink.trace_handle();
        let state = Arc::new(StdMutex::new(FakeState::default()));
        let port = Arc::new(FakePort {
            state: Arc::clone(&state),
            snapshot_through: 1,
            page_records: vec![Record {
                pos: 1,
                entry: Entry::User("question".into()),
            }],
            live_events: vec![
                LiveEvent::Preview {
                    turn: 1,
                    step: 1,
                    attempt: 1,
                    preview: crate::contracts::Preview::Text(
                        "Answer block.\n\ntail end".to_string(),
                    )
                    .into(),
                },
                LiveEvent::Accepted {
                    turn: 1,
                    record: Record {
                        pos: 2,
                        entry: Entry::Assistant(crate::contracts::Reply {
                            thinking: String::new(),
                            sources: Vec::new(),
                            effort: None,
                            replay: None,

                            usage: None,
                            metadata: None,
                            text: "Answer block.\n\ntail end".to_string(),
                            calls: Vec::new(),
                        }),
                    },
                },
                LiveEvent::Completed {
                    turn: 1,
                    through: 2,
                },
            ],
            source_never_eof: false,
        });
        let mut events = typed("hello");
        events.push(InputEvent::Enter);
        let input = QueueInput::new(events);
        run_terminal(
            port,
            input,
            sink,
            clock,
            LoopConfig {
                width: 40,
                height: 12,
                tick_interval: Duration::from_millis(5),
            },
        )
        .await
        .unwrap();

        assert_eq!(state.lock().unwrap().prompts, vec!["hello".to_string()]);
        let trace = trace.lock().unwrap().clone();
        let committed: Vec<String> = trace
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .flat_map(|entry| entry.lines.clone())
            .collect();
        assert_eq!(
            committed,
            vec![
                "".to_string(),
                " question".to_string(),
                "".to_string(),
                "".to_string(),
                " Answer block.".to_string(),
                "".to_string(),
                " tail end".to_string()
            ]
        );
        // Spinner/live redraws never added committed writes: exactly
        // the three commits above, one per stable piece.
        assert_eq!(
            trace
                .iter()
                .filter(|entry| entry.kind == WriteKind::Committed)
                .count(),
            3
        );
        assert!(trace.iter().any(|entry| entry.kind == WriteKind::Live
            && entry.lines.iter().any(|line| line.contains("tail end"))));
        let _ = Fault::Busy;
    }

    #[tokio::test]
    async fn loop_missing_args_reinvokes_with_collected_argument() {
        let clock = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock);
        let state = Arc::new(StdMutex::new(FakeState {
            invoke_outcome: Some(InvokeOutcome::MissingArgs),
            ..FakeState::default()
        }));
        let port = Arc::new(FakePort {
            state: Arc::clone(&state),
            snapshot_through: 0,
            page_records: Vec::new(),
            live_events: Vec::new(),
            source_never_eof: false,
        });
        let mut events = typed("/goal");
        events.push(InputEvent::Enter);
        events.extend(typed("fix tests"));
        events.push(InputEvent::Enter);
        run_terminal(
            port,
            QueueInput::new(events),
            sink,
            Arc::new(ManualClock::new()),
            LoopConfig::default(),
        )
        .await
        .unwrap();
        let invokes = state.lock().unwrap().invokes.clone();
        assert_eq!(invokes.len(), 2);
        assert_eq!(invokes[0], ("goal".to_string(), Vec::new()));
        assert_eq!(
            invokes[1],
            ("goal".to_string(), vec!["fix tests".to_string()])
        );
        assert!(state.lock().unwrap().prompts.is_empty());
    }

    #[tokio::test]
    async fn loop_tall_resize_passes_actual_height_to_sink() {
        let clock = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let trace = sink.typed_trace_handle();
        let state = Arc::new(StdMutex::new(FakeState::default()));
        let port = Arc::new(FakePort {
            state: Arc::clone(&state),
            snapshot_through: 0,
            page_records: Vec::new(),
            live_events: vec![LiveEvent::Preview {
                turn: 1,
                step: 1,
                attempt: 1,
                preview: crate::contracts::Preview::Text(
                    "l1\n\nl2\n\nl3\n\nl4\n\nl5\n\nl6\n\nl7\n\nopen".to_string(),
                )
                .into(),
            }],
            source_never_eof: false,
        });
        // A resize far taller than the configured inline height (6).
        let input = QueueInput::new(vec![InputEvent::Resize {
            width: 40,
            height: 100,
        }]);
        run_terminal(
            port,
            input,
            sink,
            clock,
            LoopConfig {
                width: 40,
                height: 6,
                tick_interval: Duration::from_millis(5),
            },
        )
        .await
        .unwrap();
        let trace = trace.lock().unwrap().clone();
        let resize_at = trace
            .iter()
            .position(|entry| matches!(entry.kind, WriteKind::Resize { .. }))
            .expect("resize reached the sink");
        assert_eq!(
            trace[resize_at].kind,
            WriteKind::Resize {
                width: 40,
                height: 100
            }
        );
        for entry in &trace[resize_at..] {
            if entry.kind == WriteKind::Live {
                assert!(
                    entry.lines.len() <= 100,
                    "live frame exceeds the resized terminal height: {:?}",
                    entry.lines
                );
            }
        }
        let last_live = trace
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Live)
            .expect("live frame after resize");
        assert!(
            rows(last_live).iter().any(|l| l.contains('‸')),
            "composer stays visible after a tall resize: {:?}",
            last_live.lines
        );
    }

    #[tokio::test]
    async fn loop_save_failure_exits_with_error_not_ok() {
        let clock = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let state = Arc::new(StdMutex::new(FakeState::default()));
        let port = Arc::new(FakePort {
            state: Arc::clone(&state),
            snapshot_through: 0,
            page_records: Vec::new(),
            live_events: vec![LiveEvent::Failed {
                turn: 1,
                fault: Fault::Save("disk full".to_string()),
                undelivered: None,
            }],
            source_never_eof: false,
        });
        let result = run_terminal(
            port,
            QueueInput::new(Vec::new()),
            sink,
            clock,
            LoopConfig::default(),
        )
        .await;
        assert!(
            matches!(result, Err(Fault::Save(_))),
            "save failure must propagate as Err: {result:?}"
        );
    }

    fn committed_lines(trace: &[crate::terminal::frontend::writer::TraceEntry]) -> Vec<String> {
        trace
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .flat_map(|entry| entry.lines.iter().cloned())
            .collect()
    }

    #[tokio::test]
    async fn loop_input_eof_with_pending_source_drains_live_events_and_exits() {
        let clock = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let trace = sink.trace_handle();
        let state = Arc::new(StdMutex::new(FakeState::default()));
        let port = Arc::new(FakePort {
            state: Arc::clone(&state),
            snapshot_through: 0,
            page_records: Vec::new(),
            live_events: vec![
                LiveEvent::Preview {
                    turn: 1,
                    step: 1,
                    attempt: 1,
                    preview: crate::contracts::Preview::Text("answer block\n\ntail".to_string())
                        .into(),
                },
                LiveEvent::Accepted {
                    turn: 1,
                    record: Record {
                        pos: 1,
                        entry: Entry::Assistant(crate::contracts::Reply {
                            thinking: String::new(),
                            sources: Vec::new(),
                            effort: None,
                            replay: None,

                            usage: None,
                            metadata: None,
                            text: "answer block\n\ntail".to_string(),
                            calls: Vec::new(),
                        }),
                    },
                },
            ],
            source_never_eof: true,
        });
        // Input is at EOF immediately while the source still has
        // queued events and then stays pending forever (a live
        // session receiver). The loop must drain the queued live
        // events and exit instead of hanging on the open source.
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            run_terminal(
                port,
                QueueInput::new(Vec::new()),
                sink,
                clock,
                LoopConfig::default(),
            ),
        )
        .await
        .expect("loop must not hang when input EOFs but the source stays live");
        result.unwrap();
        assert_eq!(
            committed_lines(&trace.lock().unwrap()),
            vec![" answer block", "", " tail"]
        );
    }

    #[tokio::test]
    async fn loop_source_eof_with_pending_input_drains_queued_input_and_exits() {
        let clock = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let trace = sink.trace_handle();
        let state = Arc::new(StdMutex::new(FakeState::default()));
        let port = Arc::new(FakePort {
            state: Arc::clone(&state),
            snapshot_through: 0,
            page_records: Vec::new(),
            live_events: Vec::new(),
            source_never_eof: false,
        });
        // Source EOFs immediately; input stays open forever with
        // one already-queued character. The loop must apply the
        // queued input and exit instead of hanging on the open
        // input side.
        let input = SharedQueueInput::new();
        input.push(InputEvent::Char('x'));
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            run_terminal(port, input, sink, clock, LoopConfig::default()),
        )
        .await
        .expect("loop must not hang when the source EOFs but input stays live");
        result.unwrap();
        let trace = trace.lock().unwrap();
        let last_live = trace
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Live)
            .expect("live frame after drained input");
        assert!(
            last_live.lines.iter().any(|line| line.contains('x')),
            "queued input applied during drain: {:?}",
            last_live.lines
        );
    }

    #[tokio::test]
    async fn loop_save_failure_during_eof_drain_still_errors() {
        let clock = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let state = Arc::new(StdMutex::new(FakeState::default()));
        let port = Arc::new(FakePort {
            state: Arc::clone(&state),
            snapshot_through: 0,
            page_records: Vec::new(),
            live_events: vec![LiveEvent::Failed {
                turn: 1,
                fault: Fault::Save("disk full".to_string()),
                undelivered: None,
            }],
            source_never_eof: true,
        });
        // Input EOFs at once and the source never EOFs: the queued
        // save failure is drained, and its error must surface as
        // Err — never hidden behind a clean Ok exit.
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            run_terminal(
                port,
                QueueInput::new(Vec::new()),
                sink,
                clock,
                LoopConfig::default(),
            ),
        )
        .await
        .expect("loop must not hang when input EOFs but the source stays live");
        assert!(
            matches!(result, Err(Fault::Save(_))),
            "save failure during drain must propagate as Err: {result:?}"
        );
    }

    /// A save fault exits with the unsent steering already written to the
    /// scrollback: the exit path must draw the commits it queued first.
    #[tokio::test]
    async fn loop_save_failure_writes_unsent_steering_before_exit() {
        let clock = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let trace = sink.trace_handle();
        let state = Arc::new(StdMutex::new(FakeState::default()));
        let port = Arc::new(FakePort {
            state: Arc::clone(&state),
            snapshot_through: 0,
            page_records: Vec::new(),
            live_events: vec![LiveEvent::Failed {
                turn: 1,
                fault: Fault::Save("disk full".to_string()),
                undelivered: Some(Undelivered::new(vec![
                    "first".to_string(),
                    "second\n  line".to_string(),
                ])),
            }],
            source_never_eof: true,
        });
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            run_terminal(
                port,
                QueueInput::new(Vec::new()),
                sink,
                clock,
                LoopConfig::default(),
            ),
        )
        .await
        .expect("loop must not hang when input EOFs but the source stays live");
        assert!(matches!(result, Err(Fault::Save(_))), "{result:?}");
        let lines = committed_lines(&trace.lock().unwrap());
        let header = lines
            .iter()
            .position(|line| line.contains("Not sent:"))
            .unwrap_or_else(|| panic!("no not-sent block before exit: {lines:?}"));
        assert_eq!(
            lines[header + 1..header + 4]
                .iter()
                .map(|line| line.trim())
                .collect::<Vec<_>>(),
            ["first", "second", "line"],
            "{lines:?}"
        );
        assert!(lines[header + 3].ends_with("  line"), "{lines:?}");
    }

    // -- Phase 6B integration: real host, real input, real loop --

    /// A wait that was not told must still be taken, or the loop would find it
    /// new on every pass and spin.
    #[tokio::test]
    async fn a_wait_under_a_shown_session_wakes_the_loop_only_once() {
        let host = load_host(&[(
            "user",
            r#"return { setup = function()
                local held
                mote.extensions.export("hold", function()
                    held = mote.ui.blocked("question")
                end)
            end }"#,
        )])
        .await;
        let request = crate::runtime::InvokeRequest::new(
            host.host.generation(),
            host.host.cancel_token(),
            "user",
            "hold",
            crate::runtime::CallbackKind::Export,
            Vec::new(),
        );
        host.host.invoke(request).await.unwrap();
        assert_eq!(super::wait_on_screen(Some(&host), true), None);
        let mut changed = std::pin::pin!(host.wait_changed());
        assert!(futures_util::poll!(&mut changed).is_pending());
        let told = super::wait_on_screen(Some(&host), false);
        assert_eq!(told, Some(crate::contracts::WaitKind::Question));
    }

    /// A reload while the loop is in a plugin's call ends the wait it shows,
    /// though that plugin never closes it.
    #[tokio::test]
    async fn a_retired_wait_is_told_as_over() {
        let host = load_host(&[(
            "user",
            r#"return { setup = function()
                local held
                mote.extensions.export("hold", function()
                    held = mote.ui.blocked("question")
                end)
            end }"#,
        )])
        .await;
        let (generation, cancel) = host.host.generation_scope();
        let request = crate::runtime::InvokeRequest::new(
            generation,
            cancel,
            "user",
            "hold",
            crate::runtime::CallbackKind::Export,
            Vec::new(),
        );
        host.host.invoke(request).await.unwrap();

        let mut sink = CaptureSink::new(Arc::new(ManualClock::new()));
        let told = sink.status_handle();
        let mut telling = std::pin::pin!(super::telling_waits(
            std::future::pending::<()>(),
            Some(Arc::clone(&host)),
            ProgramStatus::Working,
            false,
            &mut sink,
        ));
        let blocked = StatusReport::State(ProgramStatus::Blocked(WaitKind::Question));
        assert!(futures_util::poll!(&mut telling).is_pending());
        assert_eq!(*told.lock().unwrap(), std::slice::from_ref(&blocked));

        host.host.bump_generation();
        assert!(futures_util::poll!(&mut telling).is_pending());
        assert_eq!(
            *told.lock().unwrap(),
            [blocked, StatusReport::State(ProgramStatus::Working)]
        );
    }

    async fn load_host(plugins: &[(&str, &str)]) -> Arc<crate::extensions::host::Loaded> {
        let bundled = plugins
            .iter()
            .map(|(owner, source)| (owner.to_string(), source.to_string()))
            .collect();
        Arc::new(
            crate::extensions::host::load(None, bundled)
                .await
                .expect("fixture host loads"),
        )
    }

    async fn load_activity_views() -> Arc<crate::extensions::host::Loaded> {
        load_host(&[(
            "test.activity",
            include_str!("../../tests/fixtures/activity_views.lua"),
        )])
        .await
    }

    fn fake_port(state: &Arc<StdMutex<FakeState>>, live_events: Vec<LiveEvent>) -> FakePort {
        FakePort {
            state: Arc::clone(state),
            snapshot_through: 0,
            page_records: Vec::new(),
            live_events,
            source_never_eof: false,
        }
    }

    #[test]
    fn a_diagnostic_goes_after_its_notice_and_before_an_attach() {
        let mut effects = vec![Effect::Notice(1), Effect::Attach];
        after_drawn(&mut effects, vec![Effect::Notice(2)]);
        assert_eq!(
            effects,
            [Effect::Notice(1), Effect::Notice(2), Effect::Attach]
        );
        let mut effects = vec![Effect::Attach, Effect::Notice(1)];
        after_drawn(&mut effects, vec![Effect::Notice(2)]);
        assert_eq!(
            effects,
            [Effect::Attach, Effect::Notice(1), Effect::Notice(2)]
        );
    }

    #[tokio::test]
    async fn loop_vim_editor_handles_escape_into_normal_mode() {
        use crate::terminal::frontend::composer::editor_fixtures::{
            VIM_EDITOR_OWNER, VIM_EDITOR_SOURCE,
        };
        let sink = CaptureSink::new(Arc::new(ManualClock::new()));
        let trace = sink.typed_trace_handle();
        let mut initial = FakeState::default();
        initial.host = Some(load_host(&[(VIM_EDITOR_OWNER, VIM_EDITOR_SOURCE)]).await);
        let state = Arc::new(StdMutex::new(initial));
        let port = Arc::new(fake_port(&state, Vec::new()));
        // h i (insert) Escape (normal) $ (end) h (left) x (delete i).
        let events = vec![
            InputEvent::Char('h'),
            InputEvent::Char('i'),
            InputEvent::Escape,
            InputEvent::Char('$'),
            InputEvent::Char('h'),
            InputEvent::Char('x'),
        ];
        run_terminal(
            port,
            QueueInput::new(events),
            sink,
            Arc::new(ManualClock::new()),
            LoopConfig::default(),
        )
        .await
        .unwrap();
        assert!(state.lock().unwrap().prompts.is_empty());
        let trace = trace.lock().unwrap();
        let last_live = trace
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Live)
            .expect("a live frame was rendered");
        assert!(
            rows(last_live).iter().any(|line| line.trim_end() == "h‸"),
            "Escape left insert mode and normal-mode x deleted 'i': {:?}",
            last_live.lines
        );
    }

    /// `x` replaces the draft and dismisses the menu. Escape is deferred only
    /// while a turn runs.
    const MENU_AND_TURN_EDITOR: &str = r##"return { setup = function()
        mote.ui.register_editor(function(ctx)
            if ctx.key == "x" then
                return { ops = { { op = "replace_range", start = 0, ["end"] = ctx.cursor, text = "al" } }, menu = "dismiss" }
            end
            if ctx.key == "escape" and not ctx.turn_active then return { handled = true } end
            return { handled = false }
        end)
    end }"##;

    async fn run_editor(
        events: Vec<InputEvent>,
        live_events: Vec<LiveEvent>,
    ) -> (Vec<crate::contracts::TurnId>, Vec<Vec<String>>) {
        use crate::terminal::frontend::composer::editor_fixtures::{
            WORDS_CONTRIBUTOR_OWNER, WORDS_CONTRIBUTOR_SOURCE,
        };
        let sink = CaptureSink::new(Arc::new(ManualClock::new()));
        let trace = sink.typed_trace_handle();
        let mut initial = FakeState::default();
        initial.host = Some(
            load_host(&[
                (WORDS_CONTRIBUTOR_OWNER, WORDS_CONTRIBUTOR_SOURCE),
                ("editor", MENU_AND_TURN_EDITOR),
            ])
            .await,
        );
        let state = Arc::new(StdMutex::new(initial));
        run_terminal(
            Arc::new(fake_port(&state, live_events)),
            QueueInput::new(events),
            sink,
            Arc::new(ManualClock::new()),
            LoopConfig::default(),
        )
        .await
        .unwrap();
        let frames = trace
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Live)
            .map(rows)
            .collect();
        let interrupts = state.lock().unwrap().interrupts.clone();
        (interrupts, frames)
    }

    #[tokio::test]
    async fn loop_editor_edit_keeps_a_dismissed_menu_closed() {
        let shows = |lines: &[String], text: &str| lines.iter().any(|line| line.contains(text));
        let (_, frames) = run_editor(typed("ax"), Vec::new()).await;
        assert!(
            frames.iter().any(|lines| shows(lines, "alpha")),
            "typing opened the menu"
        );
        let last = frames.last().expect("a live frame");
        assert!(shows(last, "al‸"), "{last:?}");
        assert!(!shows(last, "alpha"), "the edit reopened it: {last:?}");
    }

    /// A host brings the shape its editor registered with, and takes it away.
    #[tokio::test]
    async fn the_cursor_has_the_registered_shape_while_its_host_is_there() {
        const EDITOR: &str = r#"return { setup = function()
            mote.ui.register_editor({ handler = function() end, presentation = { cursor = "bar" } })
        end }"#;
        let mut core = TerminalCore::new(40, 10);
        let mut bridge = UiBridge::new();
        let shape = |core: &TerminalCore| {
            let lines = core.live_frame_styled().into_iter();
            lines
                .flat_map(|line| line.spans)
                .find_map(|span| span.attributes.caret)
        };
        bridge.sync_host(Some(load_host(&[("editor", EDITOR)]).await), &mut core);
        assert_eq!(shape(&core), Some(Caret::Bar));
        bridge.sync_host(None, &mut core);
        assert_eq!(shape(&core), Some(Caret::Default));
    }

    #[tokio::test]
    async fn loop_editor_defers_escape_to_a_running_turn_only() {
        // `z` matches no suggestion, so no menu takes the Escape.
        let events = || vec![InputEvent::Char('z'), InputEvent::Escape];
        let running = vec![LiveEvent::Preview {
            turn: 1,
            step: 1,
            attempt: 1,
            preview: crate::contracts::Preview::Text("working".to_string()).into(),
        }];
        let (interrupts, frames) = run_editor(events(), running).await;
        assert_eq!(interrupts, vec![1]);
        assert!(
            frames
                .last()
                .unwrap()
                .iter()
                .any(|line| line.trim_end() == "z‸"),
            "{frames:?}"
        );

        let (interrupts, frames) = run_editor(events(), Vec::new()).await;
        assert!(interrupts.is_empty());
        assert!(
            frames
                .last()
                .unwrap()
                .iter()
                .any(|line| line.trim_end() == "z‸")
        );
    }

    const INTERRUPT_ACTION_SOURCE: &str = r##"return { setup = function() mote.ui.register_action("interrupt", function(t) return "ok" end, { shortcut = "ctrl+c", scope = "global" }) end }"##;

    #[tokio::test]
    async fn loop_menu_escape_dismisses_before_global_interrupt() {
        use crate::terminal::frontend::composer::editor_fixtures::{
            WORDS_CONTRIBUTOR_OWNER, WORDS_CONTRIBUTOR_SOURCE,
        };
        let sink = CaptureSink::new(Arc::new(ManualClock::new()));
        let trace = sink.typed_trace_handle();
        let mut initial = FakeState::default();
        initial.host = Some(
            load_host(&[
                (WORDS_CONTRIBUTOR_OWNER, WORDS_CONTRIBUTOR_SOURCE),
                ("interrupt-fixture", INTERRUPT_ACTION_SOURCE),
            ])
            .await,
        );
        let state = Arc::new(StdMutex::new(initial));
        let port = Arc::new(fake_port(
            &state,
            vec![LiveEvent::Preview {
                turn: 1,
                step: 1,
                attempt: 1,
                preview: crate::contracts::Preview::Text("working".to_string()).into(),
            }],
        ));
        // 'a' opens the plugin menu; Escape dismisses ONLY the
        // menu (draft retained, no interrupt); Ctrl-C then falls
        // through the closed menu to the global interrupt action.
        let events = vec![
            InputEvent::Char('a'),
            InputEvent::Escape,
            InputEvent::InterruptKey,
        ];
        run_terminal(
            port,
            QueueInput::new(events),
            sink,
            Arc::new(ManualClock::new()),
            LoopConfig::default(),
        )
        .await
        .unwrap();
        assert_eq!(state.lock().unwrap().interrupts, vec![1]);
        let trace = trace.lock().unwrap().clone();
        let is_live = |entry: &crate::terminal::frontend::writer::TypedTraceEntry| {
            entry.kind == WriteKind::Live
        };
        // The stop draws no status row now, so the checks below look at the
        // last live frame, which is the one after the interrupt.
        let stopping = trace.len();
        assert!(
            trace[..stopping]
                .iter()
                .filter(|entry| is_live(entry))
                .any(|entry| rows(entry).iter().any(|line| line.contains("alpha"))),
            "typing 'a' opened the contributor menu before Escape"
        );
        // The last frame that still held the draft: the one Escape left behind.
        let before_stop = trace[..stopping]
            .iter()
            .rev()
            .find(|entry| is_live(entry) && rows(entry).iter().any(|line| line.contains("a‸")))
            .expect("a live frame keeps the draft after Escape");
        assert!(
            rows(before_stop).iter().any(|line| line.trim_end() == "a‸"),
            "Escape kept the draft: {:?}",
            rows(before_stop)
        );
        assert!(
            !rows(before_stop).iter().any(|line| line.contains("alpha")),
            "Escape dismissed the menu and it stayed closed: {:?}",
            rows(before_stop)
        );
    }

    #[tokio::test]
    async fn loop_tool_group_commits_once_before_answer_text() {
        use crate::contracts::{Call, CallActivity, CallState};
        let sink = CaptureSink::new(Arc::new(ManualClock::new()));
        let trace = sink.trace_handle();
        let mut initial = FakeState::default();
        initial.host = Some(load_host(&[]).await);
        let state = Arc::new(StdMutex::new(initial));
        let call = |id: &str, name: &str| CallActivity {
            id: id.to_string(),
            name: name.to_string(),
            parent: None,
            state: CallState::Provisional,
            preview: None,
        };
        let reply = |pos: u64, text: &str, calls: Vec<Call>| LiveEvent::Accepted {
            turn: 1,
            record: Record {
                pos,
                entry: Entry::Assistant(crate::contracts::Reply {
                    thinking: String::new(),
                    sources: Vec::new(),
                    effort: None,
                    replay: None,
                    usage: None,
                    metadata: None,
                    text: text.to_string(),
                    calls,
                }),
            },
        };
        let asked = |id: &str, name: &str, args: &str| Call {
            id: id.to_string(),
            name: name.to_string(),
            args: args.to_string(),
        };
        // The session accepts a reply before any of its calls runs.
        let port = Arc::new(fake_port(
            &state,
            vec![
                reply(
                    1,
                    "",
                    vec![asked("c1", "read", "f.rs"), asked("c2", "grep", "x")],
                ),
                LiveEvent::Call {
                    turn: 1,
                    step: 1,
                    attempt: 1,
                    call: call("c1", "read"),
                },
                LiveEvent::Call {
                    turn: 1,
                    step: 1,
                    attempt: 1,
                    call: call("c2", "grep"),
                },
                LiveEvent::Preview {
                    turn: 1,
                    step: 2,
                    attempt: 1,
                    preview: crate::contracts::Preview::Text("answer".to_string()).into(),
                },
                reply(2, "answer", Vec::new()),
                LiveEvent::Completed {
                    turn: 1,
                    through: 2,
                },
            ],
        ));
        run_terminal(
            port,
            QueueInput::new(Vec::new()),
            sink,
            Arc::new(ManualClock::new()),
            LoopConfig::default(),
        )
        .await
        .unwrap();
        let trace = trace.lock().unwrap();
        let committed: Vec<String> = trace
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .flat_map(|entry| entry.lines.clone())
            .collect();
        let headers: Vec<usize> = committed
            .iter()
            .enumerate()
            .filter(|(_, line)| line.contains("read"))
            .map(|(index, _)| index)
            .collect();
        assert_eq!(headers.len(), 1, "first call committed once: {committed:?}");
        let answer = committed
            .iter()
            .position(|line| line.trim() == "answer")
            .expect("answer text committed");
        assert!(
            headers[0] < answer,
            "group closes before the text: {committed:?}"
        );
        assert!(
            !committed.iter().any(|line| line.starts_with("→")),
            "accepted call lines are owned by the tracker, not printed again: {committed:?}"
        );
    }

    #[tokio::test]
    async fn loop_views_with_activity_ids_own_the_spinner_and_queue_rows() {
        let sink = CaptureSink::new(Arc::new(ManualClock::new()));
        let trace = sink.trace_handle();
        let mut initial = FakeState::default();
        initial.pending_input = vec![crate::contracts::PendingInput {
            id: 1,
            kind: crate::contracts::PendingKind::FollowUp { held: false },
            text: "queued one".to_string(),
            chips: Vec::new(),
        }];
        initial.host = Some(load_activity_views().await);
        let state = Arc::new(StdMutex::new(initial));
        let port = Arc::new(fake_port(
            &state,
            vec![LiveEvent::Preview {
                turn: 1,
                step: 1,
                attempt: 1,
                preview: crate::contracts::Preview::Text("working".to_string()).into(),
            }],
        ));
        run_terminal(
            port,
            QueueInput::new(Vec::new()),
            sink,
            Arc::new(ManualClock::new()),
            LoopConfig::default(),
        )
        .await
        .unwrap();
        let trace = trace.lock().unwrap();
        let last_live = trace
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Live)
            .expect("a live frame was rendered");
        let queued = last_live
            .lines
            .iter()
            .filter(|line| line.contains("queued one"))
            .count();
        assert_eq!(queued, 1, "queue row rendered once: {:?}", last_live.lines);
        let spinners = last_live
            .lines
            .iter()
            .filter(|line| {
                line.trim_start()
                    .chars()
                    .next()
                    .is_some_and(|c| "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏".contains(c))
            })
            .count();
        assert_eq!(
            spinners, 1,
            "only the spinner of the plugin renders (core copy suppressed): {:?}",
            last_live.lines
        );
    }

    #[tokio::test]
    async fn loop_page_history_keeps_calls_live_tool_outcome_suppressed() {
        use crate::contracts::{Call, Outcome, Status};
        let sink = CaptureSink::new(Arc::new(ManualClock::new()));
        let trace = sink.trace_handle();
        let mut initial = FakeState::default();
        initial.host = Some(load_host(&[]).await);
        let state = Arc::new(StdMutex::new(initial));
        let port = Arc::new(FakePort {
            state: Arc::clone(&state),
            snapshot_through: 1,
            page_records: vec![Record {
                pos: 1,
                entry: Entry::Assistant(crate::contracts::Reply {
                    thinking: String::new(),
                    sources: Vec::new(),
                    effort: None,
                    replay: None,

                    usage: None,
                    metadata: None,
                    text: "hist".to_string(),
                    calls: vec![Call {
                        id: "h1".to_string(),
                        name: "histread".to_string(),
                        args: "hist.rs".to_string(),
                    }],
                }),
            }],
            live_events: vec![
                LiveEvent::Call {
                    turn: 1,
                    step: 1,
                    attempt: 1,
                    call: crate::contracts::CallActivity {
                        id: "c9".to_string(),
                        name: "read".to_string(),
                        parent: None,
                        state: crate::contracts::CallState::Provisional,
                        preview: None,
                    },
                },
                LiveEvent::Accepted {
                    turn: 1,
                    record: Record {
                        pos: 2,
                        entry: Entry::Assistant(crate::contracts::Reply {
                            thinking: String::new(),
                            sources: Vec::new(),
                            effort: None,
                            replay: None,

                            usage: None,
                            metadata: None,
                            text: String::new(),
                            calls: vec![Call {
                                id: "c9".to_string(),
                                name: "read".to_string(),
                                args: r#"{"path":"live.rs"}"#.to_string(),
                            }],
                        }),
                    },
                },
                LiveEvent::Accepted {
                    turn: 1,
                    record: Record {
                        pos: 3,
                        entry: Entry::Tool(Outcome {
                            id: "c9".to_string(),
                            status: Status::Succeeded,
                            content: "live-out".to_string(),
                            children: Vec::new(),
                            images: Vec::new(),
                        }),
                    },
                },
                LiveEvent::Accepted {
                    turn: 1,
                    record: Record {
                        pos: 4,
                        entry: Entry::Assistant(crate::contracts::Reply {
                            thinking: String::new(),
                            sources: Vec::new(),
                            effort: None,
                            replay: None,

                            usage: None,
                            metadata: None,
                            text: "done".to_string(),
                            calls: Vec::new(),
                        }),
                    },
                },
                LiveEvent::Completed {
                    turn: 1,
                    through: 4,
                },
            ],
            source_never_eof: false,
        });
        run_terminal(
            port,
            QueueInput::new(Vec::new()),
            sink,
            Arc::new(ManualClock::new()),
            LoopConfig::default(),
        )
        .await
        .unwrap();
        let trace = trace.lock().unwrap();
        let committed: Vec<String> = trace
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .flat_map(|entry| entry.lines.clone())
            .collect();
        assert!(
            committed.iter().any(|line| line.contains("histread")),
            "historical page calls are never suppressed: {committed:?}"
        );
        assert!(
            committed.iter().any(|line| line == " done"),
            "{committed:?}"
        );
        let live_out: Vec<_> = committed
            .iter()
            .filter(|line| line.contains("live.rs"))
            .collect();
        assert_eq!(
            live_out.len(),
            1,
            "linked live call outcome renders once through the tracker: {committed:?}"
        );
        assert!(
            committed.iter().any(|line| line.contains("live.rs")),
            "linked live call keeps recorded args: {committed:?}"
        );
    }

    /// Focusable above-composer view whose rows carry pointer
    /// targets; the inspect action records the clicked target
    /// and asks for a refresh so the next frame proves dispatch.
    const CLICK_DOCK_SOURCE: &str = r#"return { setup = function()
        local last = "none"
        local jobs = {
            { key = "a", label = "alpha" },
            { key = "b", label = "beta" },
            { key = "c", label = "gamma" },
        }
        mote.ui.register_view({ id = "dock", area = "above-composer", focusable = true,
            render = function(arg)
                local rows = {}
                for _, job in ipairs(jobs) do
                    rows[#rows + 1] = { id = job.key, text = job.label }
                end
                rows[#rows + 1] = { text = "last=" .. last }
                return { action = "inspect", lines = rows }
            end })
        mote.ui.register_action("inspect", function(arg)
            last = tostring(arg and arg.target_id)
            mote.ui.request_refresh("dock")
            return last
        end, { view = "dock" })
    end }"#;

    #[tokio::test]
    async fn loop_click_dispatches_pointer_target_at_nonzero_row() {
        use crate::terminal::frontend::input::{PointerInput, PointerKind};
        let sink = CaptureSink::new(Arc::new(ManualClock::new()));
        let trace = sink.trace_handle();
        let capture_calls = sink.pointer_capture_handle();
        let mut initial = FakeState::default();
        initial.host = Some(load_host(&[("click.fixture", CLICK_DOCK_SOURCE)]).await);
        let state = Arc::new(StdMutex::new(initial));
        let port = Arc::new(fake_port(&state, Vec::new()));
        // Click terminal row 1: with the capture geometry
        // (area_y=0, start=0) that is frame line 1 — the "beta"
        // target row — a nonzero offset below the frame origin.
        let click = InputEvent::Pointer(PointerInput {
            column: 1,
            row: 1,
            kind: PointerKind::Down(crossterm::event::MouseButton::Left),
        });
        run_terminal(
            port,
            QueueInput::new(vec![click]),
            sink,
            Arc::new(ManualClock::new()),
            LoopConfig::default(),
        )
        .await
        .unwrap();
        let trace = trace.lock().unwrap();
        let hit = trace
            .iter()
            .filter(|entry| entry.kind == WriteKind::Live)
            .any(|entry| entry.lines.iter().any(|line| line.contains("last=b")));
        assert!(hit, "click on row 1 dispatched the beta target: {trace:?}");
        assert!(
            trace
                .iter()
                .filter(|entry| entry.kind == WriteKind::Live)
                .all(|entry| !entry.lines.iter().any(|line| line.contains("last=a"))),
            "no other row was dispatched"
        );
        // The view is on screen but the composer kept the keys.
        let calls = capture_calls.lock().unwrap();
        assert!(calls.is_empty(), "wheel stays with the terminal: {calls:?}");
    }

    /// A focusable view on screen that Down opens, Escape leaves and `x` empties.
    const FOCUS_DOCK_SOURCE: &str = r#"return { setup = function()
        local shown = true
        mote.ui.register_view({ id = "dock", area = "above-composer", focusable = true,
            render = function() return shown and { lines = { "one job" } } or nil end })
        mote.ui.register_action("open", function() return { focus = "dock" } end,
            { scope = "global", shortcut = "down" })
        mote.ui.register_action("leave", function() return { focus = "composer" } end,
            { view = "dock", shortcut = "escape" })
        mote.ui.register_action("empty", function()
            shown = false
            mote.ui.request_refresh("dock")
        end, { view = "dock", shortcut = "x" })
    end }"#;

    /// The capture changes a run makes while these keys are pressed.
    async fn capture_changes(keys: &[&str]) -> Vec<bool> {
        use crate::terminal::frontend::composer::KeyStroke;
        let sink = CaptureSink::new(Arc::new(ManualClock::new()));
        let capture_calls = sink.pointer_capture_handle();
        let mut initial = FakeState::default();
        initial.host = Some(load_host(&[("focus.fixture", FOCUS_DOCK_SOURCE)]).await);
        let state = Arc::new(StdMutex::new(initial));
        let keys: Vec<_> = keys
            .iter()
            .map(|key| InputEvent::Key(KeyStroke::named(*key, None)))
            .collect();
        run_terminal(
            Arc::new(fake_port(&state, Vec::new())),
            QueueInput::new(keys),
            sink,
            Arc::new(ManualClock::new()),
            LoopConfig::default(),
        )
        .await
        .unwrap();

        capture_calls.lock().unwrap().clone()
    }

    /// While the mouse is captured the terminal does not scroll.
    #[tokio::test]
    async fn mouse_is_captured_only_while_a_view_has_focus() {
        assert_eq!(capture_changes(&[]).await, [] as [bool; 0], "never focused");
        assert_eq!(
            capture_changes(&["down", "escape", "down", "escape"]).await,
            [true, false, true, false],
            "follows the focus"
        );
        assert_eq!(
            capture_changes(&["down", "x"]).await,
            [true, false],
            "a view that draws nothing gives it back"
        );
        assert_eq!(
            capture_changes(&["down"]).await,
            [true, false],
            "released on exit"
        );
    }
}
