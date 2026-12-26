//! The UI bridge between the terminal loop and the Phase 6B
//! extension surface (decisions 0020/0023/0025/0048/0049/0050/
//! 0051/0052).
//!
//! The loop owns one [`UiBridge`] alongside the [`TerminalCore`].
//! The bridge holds the loop's [`ViewManager`] and the current
//! `Arc<Loaded>` host snapshot obtained from
//! [`SessionPort::ui_host`](super::session_port::SessionPort::ui_host).
//! It is the only place that knows how the pieces compose:
//!
//! - **Host identity**: a new `Arc` (reload/fork/resume installs a
//!   fresh host) invalidates every cached view and any open
//!   composer menu; the draft itself is preserved (decision 0026).
//! - **Frames**: the loop marks the bridge dirty on input/live/
//!   tick/resize events and calls [`UiBridge::refresh`] before
//!   rendering a live frame. Unchanged views are served from the
//!   manager's cache with zero Lua callbacks (decision 0048); the
//!   bundled status widgets receive the core's spinner/queue data
//!   so the core suppresses its own copies (decision 0025).
//! - **Keys** (decision 0052): with a view focused, local actions
//!   run first, then global ones; with the composer focused, the
//!   composer's own routing runs the selected editor, the
//!   standard menu controls, then global shortcuts, in that order.
//!   A tie at either shortcut stage stops dispatch with a warning
//!   and invokes nothing (decision 0023). An invoked action named
//!   `interrupt` additionally cancels the active turn through the
//!   core (decision 0051): the session accepts cancellation, Rust
//!   carries it out. `external-editor` opens the external editor
//!   the same way (decision 0087). Anything the bridge does not
//!   handle returns `None` so the loop applies the legacy core
//!   behavior (plain editing keys, Tab completion, Ctrl-C
//!   semantics, submit).
//! - **Pointer**: a press is mapped through the last rendered
//!   live frame (above-composer rows first, prompt last) to a
//!   displayed pointer target, re-validated by the manager;
//!   clicking the prompt area refocuses the composer.
//! - **Tool groups** (decision 0020): call/text/turn-end events
//!   are mirrored into the manager's tracker; the rows it returns
//!   on close are committed by the loop before the closing text,
//!   exactly once — history pages never pass through the tracker.

use std::sync::Arc;
use std::time::Instant;

use serde_json::json;

use super::clock::{Clock, SystemClock};
use super::composer::{KeyStroke, RouteContext, RouteOutcome, ShortcutResolution};
use super::core::{Effect, TerminalCore};
use super::input::{
    EXTERNAL_EDITOR_KEY, InputEvent, PointerInput, PointerKind, TOGGLE_EXPANDED_KEYS,
};
use super::session_port::{EffortDisplay, SessionAppearance};
use super::styled::{Alignment, Span, StyledLine, Token};
use super::views::{
    ActionOutcome, ViewFrame, ViewFrameInput, ViewKey, ViewManager, parse_ui_lines,
};
use crate::contracts::{CallActivity, Record, ViewActionRegistration};
use crate::extensions::host::{Loaded, UiComponent};

/// Semantic tokens registered by the Phase 8A/8B contract. Style callbacks
/// choose presentation tokens by these names; renderers resolve them through
/// the active theme palette.
pub fn valid_semantic_token(token: &str) -> bool {
    matches!(
        token,
        "text.primary"
            | "text.secondary"
            | "text.muted"
            | "accent"
            | "success"
            | "warning"
            | "error"
            | "composer.border"
            | "composer.prompt"
            | "composer.placeholder"
            | "message.user"
            | "message.userBackground"
            | "message.assistant"
            | "tool.name"
            | "tool.argument"
            | "tool.running"
            | "tool.success"
            | "tool.error"
            | "tool.read"
            | "tool.shell"
            | "tool.edit"
            | "tool.write"
            | "tool.codemode"
            | "tool.pendingBackground"
            | "tool.successBackground"
            | "tool.errorBackground"
            | "diff.added"
            | "diff.removed"
            | "diff.addedBackground"
            | "diff.removedBackground"
            | "diff.addedEmphasis"
            | "diff.removedEmphasis"
            | "markdown.heading"
            | "markdown.link"
            | "markdown.code"
            | "markdown.inlineCode"
            | "syntax.keyword"
            | "syntax.string"
            | "syntax.comment"
            | "syntax.function"
            | "syntax.type"
    )
}

/// View ids that receive activity data, whichever plugin registers them, and
/// so take over the core's own working and queue rows (decision 0025).
const SPINNER_VIEW: &str = "spinner";
const QUEUE_VIEW: &str = "queue";
/// Owner of the bundled Shift+Tab effort action (`plugins/effort/init.lua`).
const BUNDLED_EFFORT_OWNER: &str = "mote.keys.effort";

/// A global action with this name opens the external editor after its Lua
/// callback, as `interrupt` cancels the turn (decisions 0051 and 0087).
const EXTERNAL_EDITOR_ACTION: &str = "external-editor";

fn is_external_editor_action(action: &ViewActionRegistration) -> bool {
    action.action_name == EXTERNAL_EDITOR_ACTION
        && action.scope == crate::contracts::ActionScope::Global
}

/// A global action with this name toggles the transcript between collapsed
/// and expanded after its Lua callback (`ctrl+o` by default), as
/// `external-editor` does for `ctrl+g`.
const TOGGLE_EXPANDED_ACTION: &str = "toggle-expanded";

fn is_toggle_expanded_action(action: &ViewActionRegistration) -> bool {
    action.action_name == TOGGLE_EXPANDED_ACTION
        && action.scope == crate::contracts::ActionScope::Global
}

/// Display-only facts available to the structured status/footer renderer.
/// These never include prompt, reply or pending-input text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusDisplay {
    pub cwd: Option<String>,
    pub branch: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub context_window: Option<u64>,
    pub context_used: Option<u64>,
    pub active: bool,
    pub phase: String,
    pub elapsed_millis: u64,
    pub queued_count: usize,
    pub effort: EffortDisplay,
}

/// One field selected by a UI hook for the footer. Rust owns its formatting and
/// availability; Lua chooses the field list, order, labels and semantic tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusField {
    Cwd,
    Branch,
    Provider,
    Model,
    Context,
    Elapsed,
    Queued,
    Phase,
    /// Effort badge beside the model: `medium`, `medium · next high`, ...
    Effort,
    EffortRequested,
    EffortEffective,
    EffortNext,
}

impl StatusField {
    pub fn as_str(self) -> &'static str {
        match self {
            StatusField::Cwd => "cwd",
            StatusField::Branch => "branch",
            StatusField::Provider => "provider",
            StatusField::Model => "model",
            StatusField::Context => "context",
            StatusField::Elapsed => "elapsed",
            StatusField::Queued => "queued",
            StatusField::Phase => "phase",
            StatusField::Effort => "effort",
            StatusField::EffortRequested => "effort_requested",
            StatusField::EffortEffective => "effort_effective",
            StatusField::EffortNext => "effort_next",
        }
    }

    pub fn parse(value: &str) -> Option<StatusField> {
        Some(match value {
            "cwd" => StatusField::Cwd,
            "branch" => StatusField::Branch,
            "provider" => StatusField::Provider,
            "model" => StatusField::Model,
            "context" => StatusField::Context,
            "elapsed" => StatusField::Elapsed,
            "queued" => StatusField::Queued,
            "phase" => StatusField::Phase,
            "effort" => StatusField::Effort,
            "effort_requested" => StatusField::EffortRequested,
            "effort_effective" => StatusField::EffortEffective,
            "effort_next" => StatusField::EffortNext,
            _ => return None,
        })
    }

    fn default_token(self) -> &'static str {
        match self {
            StatusField::Cwd => "text.secondary",
            StatusField::Branch => "accent",
            StatusField::Provider => "text.muted",
            StatusField::Model => "text.secondary",
            StatusField::Context => "text.muted",
            StatusField::Elapsed => "accent",
            StatusField::Queued => "warning",
            StatusField::Phase => "text.secondary",
            StatusField::Effort
            | StatusField::EffortRequested
            | StatusField::EffortEffective
            | StatusField::EffortNext => "accent",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusItem {
    pub field: StatusField,
    pub token: String,
    pub label: String,
}

impl StatusItem {
    fn new(field: StatusField) -> StatusItem {
        StatusItem {
            field,
            token: field.default_token().to_string(),
            label: if field == StatusField::Branch {
                "on ".to_string()
            } else {
                String::new()
            },
        }
    }
}

/// Structured footer presentation returned by a `status` UI hook.
/// The legacy styled-line return remains supported for full replacements.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusPresentation {
    pub separator: String,
    pub left: Vec<StatusItem>,
    pub right: Vec<StatusItem>,
}

impl Default for StatusPresentation {
    fn default() -> StatusPresentation {
        StatusPresentation {
            separator: " · ".to_string(),
            left: vec![
                StatusItem::new(StatusField::Cwd),
                StatusItem::new(StatusField::Branch),
            ],
            right: vec![
                StatusItem::new(StatusField::Provider),
                StatusItem::new(StatusField::Model),
                StatusItem::new(StatusField::Effort),
                StatusItem::new(StatusField::Context),
                StatusItem::new(StatusField::Elapsed),
                StatusItem::new(StatusField::Queued),
            ],
        }
    }
}

impl StatusPresentation {
    /// The native footer, drawn when no `status` hook is loaded: directory and
    /// branch on the left, model, effort and context use on the right.
    pub fn native() -> StatusPresentation {
        StatusPresentation {
            separator: " · ".to_string(),
            left: vec![
                StatusItem::new(StatusField::Cwd),
                StatusItem::new(StatusField::Branch),
            ],
            right: vec![
                StatusItem::new(StatusField::Model),
                StatusItem::new(StatusField::Effort),
                StatusItem::new(StatusField::Context),
            ],
        }
    }
}

impl StatusPresentation {
    pub fn from_json(value: &serde_json::Value) -> Result<StatusPresentation, String> {
        let object = value
            .as_object()
            .ok_or_else(|| "status presentation must be an object".to_string())?;
        let mut config = StatusPresentation::default();
        if let Some(layout) = object.get("layout") {
            let layout = layout
                .as_str()
                .ok_or_else(|| "status field 'layout' must be a string".to_string())?;
            if layout != "split" {
                return Err(format!(
                    "status layout '{layout}' is not supported (expected 'split')"
                ));
            }
        }
        if let Some(separator) = object.get("separator") {
            config.separator = separator
                .as_str()
                .ok_or_else(|| "status field 'separator' must be a string".to_string())?
                .to_string();
        }
        if let Some(left) = object.get("left") {
            config.left = parse_status_items(left, "left")?;
        }
        if let Some(right) = object.get("right") {
            config.right = parse_status_items(right, "right")?;
        }
        if let Some(tokens) = object.get("tokens") {
            let tokens = tokens
                .as_object()
                .ok_or_else(|| "status field 'tokens' must be an object".to_string())?;
            for (name, value) in tokens {
                let field = StatusField::parse(name)
                    .ok_or_else(|| format!("status unknown field '{name}'"))?;
                let token = value
                    .as_str()
                    .ok_or_else(|| format!("status token '{name}' must be a string"))?;
                if !valid_semantic_token(token) {
                    return Err(format!(
                        "status token '{name}' references unknown token '{token}'"
                    ));
                }
                for item in config
                    .left
                    .iter_mut()
                    .chain(config.right.iter_mut())
                    .filter(|item| item.field == field)
                {
                    item.token = token.to_string();
                }
            }
        }
        if let Some(labels) = object.get("labels") {
            let labels = labels
                .as_object()
                .ok_or_else(|| "status field 'labels' must be an object".to_string())?;
            for (name, value) in labels {
                let field = StatusField::parse(name)
                    .ok_or_else(|| format!("status unknown field '{name}'"))?;
                let label = value
                    .as_str()
                    .ok_or_else(|| format!("status label '{name}' must be a string"))?;
                for item in config
                    .left
                    .iter_mut()
                    .chain(config.right.iter_mut())
                    .filter(|item| item.field == field)
                {
                    item.label = label.to_string();
                }
            }
        }
        Ok(config)
    }
}

fn parse_status_items(value: &serde_json::Value, side: &str) -> Result<Vec<StatusItem>, String> {
    let items = value
        .as_array()
        .ok_or_else(|| format!("status field '{side}' must be an array"))?;
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let mut parsed = match item {
            serde_json::Value::String(name) => {
                let field = StatusField::parse(name)
                    .ok_or_else(|| format!("status {side}[{index}] has unknown field '{name}'"))?;
                StatusItem::new(field)
            }
            serde_json::Value::Object(fields) => {
                let name = fields
                    .get("field")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| format!("status {side}[{index}] needs string 'field'"))?;
                let field = StatusField::parse(name)
                    .ok_or_else(|| format!("status {side}[{index}] has unknown field '{name}'"))?;
                let mut item = StatusItem::new(field);
                if let Some(label) = fields.get("label") {
                    item.label = label
                        .as_str()
                        .ok_or_else(|| format!("status {side}[{index}] label must be a string"))?
                        .to_string();
                }
                if let Some(token) = fields.get("token") {
                    let token = token
                        .as_str()
                        .ok_or_else(|| format!("status {side}[{index}] token must be a string"))?;
                    if !valid_semantic_token(token) {
                        return Err(format!(
                            "status {side}[{index}] references unknown token '{token}'"
                        ));
                    }
                    item.token = token.to_string();
                }
                item
            }
            _ => {
                return Err(format!(
                    "status {side}[{index}] must be a field name or object"
                ));
            }
        };
        if parsed.label.is_empty() && parsed.field == StatusField::Branch {
            parsed.label = "on ".to_string();
        }
        out.push(parsed);
    }
    Ok(out)
}

/// Parse the `status` hook result: structured footer choices or legacy
/// styled lines. An empty table stays a no-op legacy result.
pub fn parse_status_style(value: &serde_json::Value) -> Result<StatusStyle, String> {
    let structured = value.as_object().is_some_and(|object| {
        ["layout", "separator", "left", "right", "tokens", "labels"]
            .iter()
            .any(|key| object.contains_key(*key))
    });
    if structured {
        StatusPresentation::from_json(value).map(StatusStyle::Structured)
    } else {
        parse_ui_lines(value).map(StatusStyle::Legacy)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusStyle {
    Structured(StatusPresentation),
    Legacy(Vec<StyledLine>),
}

fn compact_count(value: u64) -> String {
    if value >= 1_000_000 {
        let tenths = value / 100_000;
        if tenths % 10 == 0 {
            format!("{}M", tenths / 10)
        } else {
            format!("{}.{}M", tenths / 10, tenths % 10)
        }
    } else if value >= 1_000 {
        let tenths = value / 100;
        if tenths % 10 == 0 {
            format!("{}k", tenths / 10)
        } else {
            format!("{}.{}k", tenths / 10, tenths % 10)
        }
    } else {
        value.to_string()
    }
}

fn format_elapsed(elapsed_millis: u64) -> String {
    let millis = elapsed_millis.max(0);
    if millis < 60_000 {
        format!("{}.{}s", millis / 1000, (millis % 1000) / 100)
    } else {
        let seconds = millis / 1000;
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    }
}

fn status_field_text(field: StatusField, display: &StatusDisplay) -> Option<String> {
    match field {
        StatusField::Cwd => display.cwd.clone().filter(|text| !text.is_empty()),
        StatusField::Branch => display.branch.clone().filter(|text| !text.is_empty()),
        StatusField::Provider => display.provider.clone().filter(|text| !text.is_empty()),
        StatusField::Model => display.model.clone().filter(|text| !text.is_empty()),
        StatusField::Context => match (display.context_window, display.context_used) {
            (Some(window), Some(used)) if window > 0 => {
                let percent = used.saturating_mul(100) / window;
                Some(format!("{percent}% context"))
            }
            (Some(window), _) if window > 0 => Some(format!("{} window", compact_count(window))),
            (_, Some(used)) => Some(format!("{} used", compact_count(used))),
            _ => None,
        },
        StatusField::Elapsed if display.active => Some(format_elapsed(display.elapsed_millis)),
        StatusField::Elapsed => None,
        StatusField::Queued if display.queued_count > 0 => {
            Some(format!("{} queued", display.queued_count))
        }
        StatusField::Queued => None,
        StatusField::Phase if display.active && !display.phase.is_empty() => {
            Some(display.phase.clone())
        }
        StatusField::Phase => None,
        StatusField::Effort => display.effort.badge.clone().filter(|text| !text.is_empty()),
        StatusField::EffortRequested => display.effort.requested.clone(),
        StatusField::EffortEffective => display.effort.effective.clone(),
        StatusField::EffortNext => display.effort.next.clone(),
    }
}

fn status_item_spans(item: &StatusItem, display: &StatusDisplay) -> Vec<Span> {
    let Some(value) = status_field_text(item.field, display) else {
        return Vec::new();
    };
    let text = format!(
        "{}{}",
        super::styled::sanitize_text(&item.label),
        super::styled::sanitize_text(&value)
    );
    vec![Span::new(text, Token::new(item.token.clone()))]
}

/// Pure Rust footer layout: the `status` hook selects fields/order/tokens, Rust formats
/// available display data, measures, aligns and clips to the terminal width.
/// Fields that are unknown or do not apply are omitted rather than invented.
pub fn render_status_frame(
    presentation: &StatusPresentation,
    display: &StatusDisplay,
    width: usize,
) -> Vec<StyledLine> {
    let width = width.max(1);
    let separator = super::styled::sanitize_text(&presentation.separator);
    let build_side = |items: &[StatusItem]| -> Vec<Span> {
        let mut spans = Vec::new();
        for item in items {
            let item_spans = status_item_spans(item, display);
            if item_spans.is_empty() {
                continue;
            }
            if !spans.is_empty() && !separator.is_empty() {
                spans.push(Span::new(separator.clone(), Token::new("text.muted")));
            }
            spans.extend(item_spans);
        }
        spans
    };
    let left = build_side(&presentation.left);
    let right = build_side(&presentation.right);
    if left.is_empty() && right.is_empty() {
        return Vec::new();
    }
    let spans_width = |spans: &[Span]| -> usize {
        spans
            .iter()
            .map(|span| super::styled::display_width(&span.text))
            .sum()
    };
    // Column 0 stays empty; content starts at column 1.
    let inner = width.saturating_sub(1).max(1);
    let left_width = spans_width(&left);
    let right_width = spans_width(&right);
    let mut spans = Vec::new();
    if left.is_empty() {
        let pad = inner.saturating_sub(right_width);
        if pad > 0 {
            spans.push(Span::new(" ".repeat(pad), Token::new("text.muted")));
        }
        spans.extend(right);
    } else if right.is_empty() {
        spans.extend(left);
    } else if left_width + 1 + right_width <= inner {
        spans.extend(left);
        spans.push(Span::new(
            " ".repeat(inner - left_width - right_width),
            Token::new("text.muted"),
        ));
        spans.extend(right);
    } else {
        // One row: the left side is cut first, and the right side keeps its
        // width so model, effort and context stay readable.
        let room = inner.saturating_sub(right_width + 1);
        if room > 0 {
            let cut = clip_footer_line(StyledLine::new(left).with_alignment(Alignment::Left), room);
            spans.extend(cut.spans);
            spans.push(Span::new(" ", Token::new("text.muted")));
        }
        spans.extend(right);
    }
    let mut out = vec![Span::new(" ", Token::new("text.muted"))];
    out.extend(spans);
    vec![clip_footer_line(
        StyledLine::new(out).with_alignment(Alignment::Left),
        width,
    )]
}

fn clip_footer_line(line: StyledLine, width: usize) -> StyledLine {
    let mut used = 0usize;
    let mut spans = Vec::new();
    'outer: for span in line.spans {
        let mut text = String::new();
        for ch in span.text.chars() {
            use unicode_width::UnicodeWidthChar as _;
            let w = if ch.is_control() {
                1
            } else {
                ch.width().unwrap_or(0)
            };
            if w > 0 && used + w > width {
                if !text.is_empty() {
                    spans.push(Span {
                        text,
                        ..span.clone()
                    });
                }
                break 'outer;
            }
            used += w;
            text.push(ch);
        }
        if !text.is_empty() {
            spans.push(Span { text, ..span });
        }
    }
    StyledLine { spans, ..line }
}

/// Inputs that can change the rendered footer. The spinner tick counter is
/// deliberately absent: spinner animation belongs to the independent status
/// widget, so ticks reuse the previous footer output.
#[derive(Clone, PartialEq, Eq)]
struct UiStatusKey {
    revision: u64,
    theme: String,
    width: usize,
    height: usize,
    active: bool,
    phase: String,
    step: u64,
    attempt: u64,
    status_widgets: bool,
    appearance: SessionAppearance,
    queued_count: usize,
}

#[derive(Clone, PartialEq, Eq)]
struct UiStartupKey {
    revision: u64,
    theme: String,
    width: usize,
    height: usize,
    appearance: SessionAppearance,
}

#[derive(Clone)]
struct StyleStatusSnapshot {
    width: usize,
    height: usize,
    active: bool,
    phase: String,
    step: u64,
    attempt: u64,
    appearance: SessionAppearance,
    queued_count: usize,
    elapsed_millis: u64,
}

impl StyleStatusSnapshot {
    fn display(&self) -> StatusDisplay {
        StatusDisplay {
            cwd: self.appearance.cwd.clone(),
            branch: self.appearance.branch.clone(),
            provider: self.appearance.provider.clone(),
            model: self.appearance.model.clone(),
            context_window: self.appearance.context_window,
            context_used: self.appearance.context_used,
            active: self.active,
            phase: self.phase.clone(),
            elapsed_millis: self.elapsed_millis,
            queued_count: self.queued_count,
            effort: self.appearance.effort.clone(),
        }
    }
}

#[derive(Clone)]
enum CachedStatusOutput {
    Structured(StatusPresentation),
    Lines(Vec<StyledLine>),
}

pub struct UiBridge {
    views: ViewManager,
    /// The transcript's expanded mode, kept across view resets.
    expanded: bool,
    host: Option<Arc<Loaded>>,
    /// Theme identifier passed to view render callbacks and included in their
    /// cache key. Updated by the session's appearance selection.
    theme: String,
    /// `(ui_revision, status hook)` for the current host.
    ui_status: Option<(u64, Option<UiComponent>)>,
    /// Structured footer rows rendered BELOW the composer by
    /// [`UiBridge::compose_live_frame`]. Independent status widgets stay in
    /// the above-composer view frame.
    style_rows: Vec<StyledLine>,
    ui_status_key: Option<UiStatusKey>,
    status_output: Option<CachedStatusOutput>,
    ui_startup_key: Option<UiStartupKey>,
    startup_rows: Vec<StyledLine>,
    startup_was_active: bool,
    last_ui_diagnostic: Option<String>,
    appearance: SessionAppearance,
    /// Monotonic clock shared with the terminal loop's scheduler. Work
    /// elapsed time is measured from the turn becoming active, not derived
    /// from an assumed spinner tick interval.
    clock: Arc<dyn Clock>,
    work_started: Option<Instant>,
    last_work_active: bool,
    /// Set whenever something that can change a view's inputs
    /// happened (key, live event, tick, resize, refresh wake,
    /// host change). While clean and idle, `refresh` is a no-op
    /// and no Lua callback is checked beyond the host's own
    /// `wait_for_refresh` registration in the loop.
    dirty: bool,
    /// Drawn geometry of that frame as reported by the sink:
    /// `(first_row_y, start_index, drawn_rows)`. Pointer presses
    /// outside it are ignored — never mapped by guessing.
    drawn: Option<(u16, usize, usize)>,
    frame: ViewFrame,
}

impl UiBridge {
    pub fn new() -> UiBridge {
        UiBridge {
            views: ViewManager::new(),
            expanded: false,
            host: None,
            theme: String::new(),
            ui_status: None,
            style_rows: Vec::new(),
            ui_status_key: None,
            status_output: None,
            ui_startup_key: None,
            startup_rows: Vec::new(),
            startup_was_active: false,
            last_ui_diagnostic: None,
            appearance: SessionAppearance::default(),
            clock: Arc::new(SystemClock),
            work_started: None,
            last_work_active: false,
            dirty: false,
            drawn: None,
            frame: ViewFrame::default(),
        }
    }

    /// Select the theme identifier used for view callbacks and view cache
    /// invalidation. Changing it marks the bridge dirty so the next refresh
    /// re-renders views with the new theme.
    pub fn set_theme(&mut self, name: &str) {
        if self.theme != name {
            self.theme = name.to_string();
            self.dirty = true;
        }
    }

    pub fn theme(&self) -> &str {
        &self.theme
    }

    /// Use the same clock as the terminal loop. Tests inject a manual clock;
    /// elapsed work is always measured from the real active-turn timestamp.
    pub fn set_clock(&mut self, clock: Arc<dyn Clock>) {
        self.clock = clock.clone();
        self.views.set_clock(clock);
        self.work_started = None;
        self.last_work_active = false;
        self.dirty = true;
    }

    /// Supply cached, display-safe appearance metadata from the session port.
    /// The loop calls this before refresh; equality avoids redraws when the
    /// directory, branch, model or known context facts did not change.
    pub fn set_appearance(&mut self, appearance: SessionAppearance) {
        if self.appearance != appearance {
            self.appearance = appearance;
            self.dirty = true;
        }
    }

    pub fn appearance(&self) -> &SessionAppearance {
        &self.appearance
    }

    /// Typed footer rows for the last refresh, intended to be rendered below
    /// the composer. Empty when no `status` hook is registered.
    pub fn footer_rows(&self) -> &[StyledLine] {
        &self.style_rows
    }

    /// Compose the current live frame with the styled footer placed BELOW the
    /// composer/menu area. Until the loop calls this helper (or appends
    /// [`UiBridge::footer_rows`] itself), the core's own live frame remains
    /// unchanged.
    pub fn compose_live_frame(&self, core: &TerminalCore) -> Vec<StyledLine> {
        let mut frame = core.live_frame_styled();
        if self.style_rows.is_empty() {
            return frame;
        }
        let height = core.height().max(1);
        let footer = &self.style_rows;
        // Reserve room for the footer and the active input line; oversized
        // upper output drops first, preserving the composer and footer.
        let max_above = height.saturating_sub(footer.len()).max(0);
        if frame.len() > max_above {
            let remove = frame.len() - max_above;
            frame.drain(..remove);
        }
        frame.extend(footer.iter().cloned());
        if frame.len() > height {
            let remove = frame.len() - height;
            frame.drain(..remove);
        }
        frame
    }

    pub fn has_host(&self) -> bool {
        self.host.is_some()
    }

    pub fn host(&self) -> Option<&Arc<Loaded>> {
        self.host.as_ref()
    }

    pub fn views(&self) -> &ViewManager {
        &self.views
    }

    /// Adopt the port's current host snapshot. An identity change
    /// (including to/from `None`) invalidates the view cache,
    /// retires any open menu and forgets the last frame; the
    /// draft is preserved by the core.
    pub fn sync_host(&mut self, host: Option<Arc<Loaded>>, core: &mut TerminalCore) {
        let unchanged = match (&self.host, &host) {
            (None, None) => true,
            (Some(current), Some(next)) => Arc::ptr_eq(current, next),
            _ => false,
        };
        if unchanged {
            return;
        }
        self.views.invalidate_all();
        self.views.reset_tool_style_cache();
        self.frame = ViewFrame::default();
        self.drawn = None;
        self.host = host;
        self.ui_status = None;
        self.style_rows.clear();
        self.ui_status_key = None;
        self.status_output = None;
        self.ui_startup_key = None;
        self.startup_rows.clear();
        self.startup_was_active = false;
        self.last_ui_diagnostic = None;
        core.set_footer_height(0);
        self.work_started = None;
        self.last_work_active = false;
        self.dirty = true;
        core.on_ui_host_changed();
        if self.host.is_none() {
            core.set_above_composer_rows(Vec::new());
            core.set_above_composer_styled_rows(Vec::new());
        }
    }

    /// A session switch discards tracker state the manager cannot
    /// clear piecemeal: replace the manager wholesale (focus falls
    /// back to the composer) and let the loop re-seed live calls.
    pub fn reset_views(&mut self) {
        self.views = ViewManager::new();
        self.views.set_expanded(self.expanded);
        self.frame = ViewFrame::default();
        self.dirty = true;
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// Record the geometry the sink actually drew for the last
    /// live frame (see [`OutputSink::last_live_area`]).
    pub fn note_drawn(&mut self, drawn: Option<(u16, usize, usize)>) {
        self.drawn = drawn;
    }

    /// Re-render views whose inputs changed and fold the frame
    /// into the core (above-composer rows + widget ownership).
    /// Returns false when there is no host or nothing is dirty
    /// and no turn is active (an active turn advances the bundled
    /// spinner, so each tick legitimately re-renders it alone).
    pub async fn refresh(&mut self, core: &mut TerminalCore) -> bool {
        let Some(loaded) = self.host.clone() else {
            return false;
        };
        let ui_input_changed = match &self.ui_status {
            Some((revision, _)) => *revision != loaded.ui_revision(),
            None => true,
        };
        let startup_active = core.startup_active();
        let startup_changed = self.startup_was_active != startup_active;
        if !self.dirty && !ui_input_changed && !startup_changed && core.active_turn().is_none() {
            // No Lua callbacks while clean and idle — but the
            // pure-Rust tracker rows are still synced, so seeded
            // or just-closed tool groups never hide behind the
            // core's suppressed call lines.
            self.sync_above_rows(core);
            return false;
        }
        let active = core.active_turn().is_some();
        let now = self.clock.now();
        if active {
            if !self.last_work_active {
                self.work_started = Some(now);
            }
            self.last_work_active = true;
        } else {
            self.work_started = None;
            self.last_work_active = false;
        }
        let elapsed_millis = self
            .work_started
            .map(|started| {
                now.duration_since(started)
                    .as_millis()
                    .min(u64::MAX as u128) as u64
            })
            .unwrap_or(0);
        let mut input = ViewFrameInput::new(core.width());
        input.gap = core.transcript_style().gap;
        input.theme = self.theme.clone();
        let registrations = loaded.view_registrations();
        for registration in &registrations {
            let data = match registration.view_id.as_str() {
                SPINNER_VIEW => json!({
                    "active": active,
                    "label": core.phase_label(),
                    "frame": core.spinner_frame(),
                    "step": core.step(),
                    "attempt": core.attempt(),
                    "elapsed_ms": elapsed_millis,
                }),
                QUEUE_VIEW => json!({ "pending_input": core.pending_input() }),
                _ => continue,
            };
            input = input.with_data(ViewKey::from_registration(registration), data);
        }
        let status_owned = registrations
            .iter()
            .any(|registration| registration.view_id == SPINNER_VIEW);
        let frame = self.views.update(&loaded, &input).await;
        let snapshot = StyleStatusSnapshot {
            width: core.width(),
            height: core.height(),
            active,
            phase: core.phase_label().to_string(),
            step: core.step(),
            attempt: core.attempt(),
            appearance: self.appearance.clone(),
            queued_count: core.pending_input().len(),
            elapsed_millis,
        };
        let startup_warning = self
            .refresh_ui_startup(&loaded, startup_active, core.width(), core.height())
            .await;
        self.startup_was_active = startup_active;
        let style_warning = self
            .refresh_ui_status(&loaded, snapshot, status_owned)
            .await;
        core.set_footer_height(self.style_rows.len());
        core.set_external_widgets(status_owned);
        self.frame = frame;
        self.sync_above_rows(core);
        let mut warnings = std::mem::take(&mut self.frame.warnings);
        if let Some(warning) = startup_warning {
            warnings.push(warning);
        }
        if let Some(warning) = style_warning {
            warnings.push(warning);
        }
        if !warnings.is_empty() {
            let warnings = warnings.join("; ");
            // Surface render failures without hiding a turn in
            // progress behind them more than once per frame.
            let _ = core.set_status(warnings);
        }
        self.dirty = false;
        true
    }

    fn note_ui_error(
        &mut self,
        loaded: &Loaded,
        owner: Option<&str>,
        message: String,
    ) -> Option<String> {
        if self.last_ui_diagnostic.as_deref() == Some(message.as_str()) {
            return None;
        }
        loaded.report_diagnostic(owner, message.clone());
        self.last_ui_diagnostic = Some(message.clone());
        Some(message)
    }

    /// Invoke the public `startup` hook only while the core reports a fresh,
    /// empty, undismissed startup session. Display-only facts are supplied
    /// from the port's cached appearance; missing facts stay absent.
    async fn refresh_ui_startup(
        &mut self,
        loaded: &Loaded,
        startup_active: bool,
        width: usize,
        height: usize,
    ) -> Option<String> {
        if !startup_active {
            self.startup_rows.clear();
            self.ui_startup_key = None;
            return None;
        }
        let component = loaded.ui_component("startup");
        let Some(component) = component else {
            self.startup_rows.clear();
            self.ui_startup_key = None;
            return None;
        };
        let key = UiStartupKey {
            revision: loaded.ui_revision(),
            theme: self.theme.clone(),
            width,
            height,
            appearance: self.appearance.clone(),
        };
        if self.ui_startup_key.as_ref() == Some(&key) {
            return None;
        }
        let arg = json!({
            "surface": "startup",
            "width": width,
            "height": height,
            "theme": self.theme,
            "version": env!("CARGO_PKG_VERSION"),
            "cwd": self.appearance.cwd,
            "branch": self.appearance.branch,
            "provider": self.appearance.provider,
            "model": self.appearance.model,
            "context_window": self.appearance.context_window,
            "context_used": self.appearance.context_used,
        });
        let owner = component.owner().map(str::to_string);
        let result = loaded
            .invoke_ui_component(&component, vec![arg], None)
            .await;
        self.ui_startup_key = Some(key);
        self.startup_rows.clear();
        match result {
            Ok(value) => match parse_ui_lines(&value) {
                Ok(lines) => {
                    self.startup_rows = lines
                        .into_iter()
                        .map(|line| clip_footer_line(line, width))
                        .collect();
                    None
                }
                Err(error) => {
                    let message = format!("ui.startup callback returned invalid data: {error}");
                    self.note_ui_error(loaded, owner.as_deref(), message)
                }
            },
            Err(fault) => {
                let message = format!("ui.startup callback failed: {fault:?}");
                self.note_ui_error(loaded, owner.as_deref(), message)
            }
        }
    }

    /// Invoke the independent `status` UI hook with structured read-only
    /// context and keep the typed styled lines as the live footer. Widgets and
    /// editor state are untouched. With no `status` hook the native footer
    /// draws; a UI preset that owns the tool groups and has no status hook
    /// leaves the footer empty.
    async fn refresh_ui_status(
        &mut self,
        loaded: &Loaded,
        snapshot: StyleStatusSnapshot,
        status_owned: bool,
    ) -> Option<String> {
        let revision = loaded.ui_revision();
        if self.ui_status.as_ref().map(|(cached, _)| *cached) != Some(revision) {
            self.ui_status = Some((revision, loaded.ui_component("status")));
            self.status_output = None;
        }
        let component = self
            .ui_status
            .as_ref()
            .and_then(|(_, component)| component.clone());
        let Some(component) = component else {
            // Without a status hook, the native footer draws from the same
            // display data, unless a UI preset owns the look (and then the
            // footer stays empty, as the preset chose).
            let native = loaded.ui_component("tool_group").is_none();
            self.ui_status_key = None;
            self.status_output =
                native.then(|| CachedStatusOutput::Structured(StatusPresentation::native()));
            self.style_rows = match self.status_output.as_ref() {
                Some(CachedStatusOutput::Structured(presentation)) => {
                    render_status_frame(presentation, &snapshot.display(), snapshot.width)
                }
                _ => Vec::new(),
            };
            return None;
        };
        let key = UiStatusKey {
            revision,
            theme: self.theme.clone(),
            width: snapshot.width,
            height: snapshot.height,
            active: snapshot.active,
            phase: snapshot.phase.clone(),
            step: snapshot.step,
            attempt: snapshot.attempt,
            status_widgets: status_owned,
            appearance: snapshot.appearance.clone(),
            queued_count: snapshot.queued_count,
        };
        let mut warning = None;
        if self.ui_status_key.as_ref() != Some(&key) || self.status_output.is_none() {
            // The callback receives display state only. Prompt/reply text,
            // pending-input contents and time-varying tick state stay out of
            // status callbacks; structured status fields render in Rust.
            let arg = json!({
                "surface": "status",
                "width": snapshot.width,
                "height": snapshot.height,
                "theme": self.theme,
                "active": key.active,
                "phase": key.phase,
                "step": key.step,
                "attempt": key.attempt,
                "status_widgets": key.status_widgets,
                "cwd": snapshot.appearance.cwd,
                "branch": snapshot.appearance.branch,
                "provider": snapshot.appearance.provider,
                "model": snapshot.appearance.model,
                "context_window": snapshot.appearance.context_window,
                "context_used": snapshot.appearance.context_used,
                "queued_count": snapshot.queued_count,
                "effort": snapshot.appearance.effort.badge,
                "effort_requested": snapshot.appearance.effort.requested,
                "effort_effective": snapshot.appearance.effort.effective,
                "effort_next": snapshot.appearance.effort.next,
            });
            let owner = component.owner().map(str::to_string);
            let result = loaded
                .invoke_ui_component(&component, vec![arg], None)
                .await;
            self.ui_status_key = Some(key);
            self.status_output = None;
            match result {
                Ok(value) => match parse_status_style(&value) {
                    Ok(StatusStyle::Structured(presentation)) => {
                        self.status_output = Some(CachedStatusOutput::Structured(presentation));
                    }
                    Ok(StatusStyle::Legacy(lines)) => {
                        self.status_output = Some(CachedStatusOutput::Lines(lines));
                    }
                    Err(error) => {
                        let message = format!("ui.status callback returned invalid data: {error}");
                        if let Some(new_warning) =
                            self.note_ui_error(loaded, owner.as_deref(), message)
                        {
                            warning = Some(new_warning);
                        }
                        self.status_output = Some(CachedStatusOutput::Lines(fallback_style_rows()));
                    }
                },
                Err(fault) => {
                    let message = format!("ui.status callback failed: {fault:?}");
                    if let Some(new_warning) = self.note_ui_error(loaded, owner.as_deref(), message)
                    {
                        warning = Some(new_warning);
                    }
                    self.status_output = Some(CachedStatusOutput::Lines(fallback_style_rows()));
                }
            }
        }
        let display = snapshot.display();
        self.style_rows = match self.status_output.as_ref() {
            Some(CachedStatusOutput::Structured(presentation)) => {
                render_status_frame(presentation, &display, snapshot.width)
            }
            Some(CachedStatusOutput::Lines(lines)) => lines.clone(),
            None => Vec::new(),
        };
        warning
    }

    /// Fold the current tracker live rows plus the last frame's
    /// view rows into the core's above-composer area. The tracker
    /// rows are recomputed here (pure Rust) rather than trusting
    /// the frame splice, so they are correct even between view
    /// refreshes.
    fn sync_above_rows(&mut self, core: &mut TerminalCore) {
        let mut rows = self.startup_rows.clone();
        rows.extend(self.views.tool_live_rows_styled());
        for view in &self.frame.views {
            rows.extend(view.styled_rows.iter().cloned());
        }
        core.set_external_tools(true);
        core.set_above_composer_styled_rows(rows);
    }

    /// Route one input event through the 6B stages. `Some`
    /// effects mean the key was consumed here (handled, tied, or
    /// deliberately swallowed for a focused view); `None` asks
    /// the loop to apply the legacy core interpretation.
    pub async fn route_input(
        &mut self,
        core: &mut TerminalCore,
        event: &InputEvent,
    ) -> Option<Vec<Effect>> {
        let loaded = self.host.clone()?;
        if let InputEvent::Pointer(pointer) = event {
            return Some(self.handle_pointer(core, &loaded, *pointer).await);
        }
        let stroke = KeyStroke::from_input_event(event)?;
        if self.views.view_focus().is_some() {
            return Some(self.route_view_key(core, &loaded, &stroke).await);
        }
        let draft_before = core.composer().draft().to_string();
        let outcome = core
            .composer_mut()
            .route_key(&loaded, &stroke, &RouteContext::composer())
            .await;
        match outcome {
            RouteOutcome::EditorHandled | RouteOutcome::DefaultEdited => {
                // Refresh suggestions only when the text actually
                // changed: an editor-handled Escape (leave insert
                // mode, dismiss the menu) must not reopen the menu
                // it just closed by re-running contributors on an
                // unchanged draft.
                if core.composer().draft() != draft_before {
                    self.refresh_suggestions(core, &loaded).await;
                }
                Some(vec![core.render_live()])
            }
            // Standard menu controls (accept/dismiss/navigation)
            // never refresh: dismissal is explicit and sticky.
            RouteOutcome::MenuHandled(_) => Some(vec![core.render_live()]),
            // Submit through the core's Enter path (same composer
            // store) regardless of which key the editor chose to
            // submit on; Alt+Enter keeps follow-up semantics.
            RouteOutcome::Submit => Some(core.submit_composer(stroke.key == "alt+enter")),
            RouteOutcome::ViewAction(registration) => {
                match self
                    .views
                    .invoke_named_action(&loaded, &registration.owner, &registration.action_name)
                    .await
                {
                    ActionOutcome::Invoked { action, result } => {
                        Some(self.after_action_with_result(core, &action, &result))
                    }
                    // The registration vanished between routing and
                    // invocation: fall back to the default behavior
                    // for the key rather than swallowing it.
                    ActionOutcome::Unhandled => None,
                    ActionOutcome::Failed { action, fault } => Some(
                        core.set_status(format!("action {} failed: {fault:?}", action.action_name)),
                    ),
                    ActionOutcome::Tie { actions, .. } => {
                        Some(core.set_status(tie_warning(&stroke.key, &actions)))
                    }
                    ActionOutcome::TargetGone { .. } => Some(vec![core.render_live()]),
                }
            }
            RouteOutcome::ShortcutTie { resolution, .. } => {
                Some(core.set_status(tie_text(&resolution, &stroke.key)))
            }
            // A composer context never yields focused-view input.
            RouteOutcome::FocusedViewInput => Some(vec![core.render_live()]),
            RouteOutcome::Unhandled => {
                // Tab with a closed menu opens plugin suggestions
                // (contributors/filters/ranker, plus command seed);
                // if none exist, the legacy completion path runs.
                if stroke.key == "tab" {
                    self.refresh_suggestions(core, &loaded).await;
                    if core.composer().menu().is_open() {
                        return Some(vec![core.render_live()]);
                    }
                }
                // Registering the action moves its binding: the default
                // key must not stay behind as a second one.
                if stroke.key == EXTERNAL_EDITOR_KEY
                    && loaded
                        .action_registrations()
                        .iter()
                        .any(is_external_editor_action)
                {
                    return Some(Vec::new());
                }
                if TOGGLE_EXPANDED_KEYS.contains(&stroke.key.as_str())
                    && loaded
                        .action_registrations()
                        .iter()
                        .any(is_toggle_expanded_action)
                {
                    return Some(Vec::new());
                }
                None
            }
        }
    }

    /// View-focused key routing: local actions, then global ones,
    /// then swallow (the composer keeps its draft untouched while
    /// a view owns the keys). A tie stops at its stage.
    async fn route_view_key(
        &mut self,
        core: &mut TerminalCore,
        loaded: &Loaded,
        stroke: &KeyStroke,
    ) -> Vec<Effect> {
        match self.views.invoke_for_key(loaded, &stroke.key).await {
            ActionOutcome::Invoked { action, .. } => return self.after_action(core, &action),
            ActionOutcome::Tie { actions, .. } => {
                return core.set_status(tie_warning(&stroke.key, &actions));
            }
            // A failed or vanished local action stops dispatch:
            // the key matched a binding, so it must not fall
            // through to a global binding with the same key.
            ActionOutcome::Failed { action, fault } => {
                return core.set_status(format!("action {} failed: {fault:?}", action.action_name));
            }
            ActionOutcome::TargetGone { .. } => return vec![core.render_live()],
            ActionOutcome::Unhandled => {}
        }
        match self.views.invoke_global_for_key(loaded, &stroke.key).await {
            ActionOutcome::Invoked { action, .. } => self.after_action(core, &action),
            ActionOutcome::Tie { actions, .. } => {
                core.set_status(tie_warning(&stroke.key, &actions))
            }
            ActionOutcome::Failed { action, fault } => {
                core.set_status(format!("action {} failed: {fault:?}", action.action_name))
            }
            _ => {
                // Keyboard escape hatch: an unbound Escape under a
                // focused view returns focus to the composer, so
                // pointer-free users are never trapped in a view.
                // (A bound Escape was handled by a stage above.)
                if stroke.key == "escape" {
                    self.views.set_focus_composer();
                }
                self.dirty = true;
                vec![core.render_live()]
            }
        }
    }

    /// After a successful action invocation: only a *global*
    /// action named `interrupt` also cancels the active turn
    /// (decision 0051 — the session accepts cancellation, Rust
    /// carries it out). A local plugin action that merely shares
    /// the name never cancels anything as a side effect.
    /// Like [`Self::after_action`], but the bundled effort action's text
    /// result (its new level, or why the route cannot change) becomes the
    /// status line. Other actions keep their results out of the status.
    fn after_action_with_result(
        &mut self,
        core: &mut TerminalCore,
        action: &ViewActionRegistration,
        result: &serde_json::Value,
    ) -> Vec<Effect> {
        if action.owner == BUNDLED_EFFORT_OWNER
            && let Some(text) = result.as_str().filter(|text| !text.is_empty())
        {
            self.dirty = true;
            return core.set_status(text.to_string());
        }
        self.after_action(core, action)
    }

    fn after_action(
        &mut self,
        core: &mut TerminalCore,
        action: &ViewActionRegistration,
    ) -> Vec<Effect> {
        self.dirty = true;
        if action.action_name == "interrupt"
            && action.scope == crate::contracts::ActionScope::Global
        {
            return core.interrupt_active();
        }
        if is_external_editor_action(action) {
            return core.open_external_editor();
        }
        if is_toggle_expanded_action(action) {
            return core.toggle_expanded();
        }
        vec![core.render_live()]
    }

    async fn refresh_suggestions(&mut self, core: &mut TerminalCore, loaded: &Loaded) {
        let definitions = core.definitions().to_vec();
        let outcome = core
            .composer_mut()
            .refresh_suggestions_for(loaded, Some(&definitions))
            .await;
        if !outcome.warnings.is_empty() {
            let warnings = outcome.warnings.join("; ");
            // Recorded on the status line; the caller renders the
            // next live frame with it in place.
            let _ = core.set_status(warnings);
        }
        self.dirty = true;
    }

    /// Map a pointer press through the last rendered live frame:
    /// tool-group rows first, then view rows in layout order, then
    /// the prompt. A press on a target invokes its displayed
    /// action; a press on a focusable view focuses it; a press in
    /// the prompt area focuses the composer.
    async fn handle_pointer(
        &mut self,
        core: &mut TerminalCore,
        loaded: &Loaded,
        pointer: PointerInput,
    ) -> Vec<Effect> {
        self.dirty = true;
        if pointer.kind != PointerKind::Down(crossterm::event::MouseButton::Left) {
            return vec![core.render_live()];
        }
        // Map through the frame the sink actually drew: its first
        // row, any clipped leading lines (`start`), and its drawn
        // row count. Presses above, below, or over clipped-away
        // rows target nothing.
        let Some((area_y, start, drawn_rows)) = self.drawn else {
            return vec![core.render_live()];
        };
        let Some(relative) = (pointer.row as usize).checked_sub(area_y as usize) else {
            return vec![core.render_live()];
        };
        if relative >= drawn_rows {
            return vec![core.render_live()];
        }
        let relative = start + relative;
        let Some(above_start) = core.above_composer_start() else {
            self.views.set_focus_composer();
            return vec![core.render_live()];
        };
        if relative < above_start {
            return vec![core.render_live()];
        }
        let above_relative = relative - above_start;
        if above_relative >= self.frame.rows.len() {
            // The prompt (or menu) area.
            self.views.set_focus_composer();
            return vec![core.render_live()];
        }
        let view_rows: usize = self.frame.views.iter().map(|view| view.rows.len()).sum();
        let tool_rows = self.frame.rows.len().saturating_sub(view_rows);
        if above_relative < tool_rows {
            return vec![core.render_live()];
        }
        let mut row_in_views = above_relative - tool_rows;
        for view in self.frame.views.clone() {
            if row_in_views >= view.rows.len() {
                row_in_views -= view.rows.len();
                continue;
            }
            let Some(target) = self.views.pointer_target_at(&view.key, row_in_views) else {
                let focusable = self.views.registrations().iter().any(|r| {
                    r.owner == view.key.owner && r.view_id == view.key.view_id && r.focusable
                });
                if focusable {
                    self.views.set_focus_view(view.key.clone());
                }
                return vec![core.render_live()];
            };
            return match self.views.invoke_pointer_target(loaded, &target).await {
                ActionOutcome::Invoked { action, .. } => self.after_action(core, &action),
                ActionOutcome::Failed { action, fault } => {
                    core.set_status(format!("action {} failed: {fault:?}", action.action_name))
                }
                _ => vec![core.render_live()],
            };
        }
        vec![core.render_live()]
    }

    // -- tool groups (decision 0020), mirrored from live events --

    pub fn on_tool_call(&mut self, call: CallActivity) -> Vec<String> {
        self.views.on_tool_call(call)
    }

    pub fn on_tool_call_styled(
        &mut self,
        call: CallActivity,
    ) -> Vec<crate::terminal::frontend::styled::StyledLine> {
        self.views.on_tool_call_styled(call)
    }

    pub fn seed_tool_calls(&mut self, calls: &[CallActivity]) {
        self.views.seed_tool_calls(calls);
    }

    /// Feed one recorded turn entry into the tool tracker so recorded call
    /// arguments and outcomes can be paired and styled.
    pub fn feed_tool_record(&mut self, record: &Record) -> bool {
        self.views.feed_tool_record(record)
    }

    /// Keep active tool groups while discarding cached hook headers.
    pub fn reset_tool_style_cache(&mut self) {
        self.views.reset_tool_style_cache();
    }

    /// The transcript's expanded mode changed: the live tool group follows.
    pub fn set_expanded(&mut self, expanded: bool) {
        self.expanded = expanded;
        self.views.set_expanded(expanded);
        self.dirty = true;
    }

    pub async fn refresh_tool_style(&mut self, loaded: &Loaded) {
        self.views.refresh_tool_style(loaded).await;
    }

    pub async fn drain_tool_live_rows_styled(&mut self, loaded: &Loaded) -> Vec<StyledLine> {
        self.views.drain_tool_live_rows_styled(loaded).await
    }

    pub async fn on_tool_separate_styled_loaded(
        &mut self,
        loaded: &Loaded,
        call: CallActivity,
    ) -> Vec<StyledLine> {
        self.views
            .on_tool_separate_styled_loaded(loaded, call)
            .await
    }

    pub async fn on_assistant_text_styled_loaded(
        &mut self,
        loaded: &Loaded,
        text: &str,
    ) -> Vec<StyledLine> {
        self.views
            .on_assistant_text_styled_loaded(loaded, text)
            .await
    }

    pub async fn on_turn_end_styled_loaded(&mut self, loaded: &Loaded) -> Vec<StyledLine> {
        self.views.on_turn_end_styled_loaded(loaded).await
    }

    pub fn on_assistant_text(&mut self, text: &str) -> Vec<String> {
        self.views.on_assistant_text(text)
    }

    pub fn on_assistant_text_styled(
        &mut self,
        text: &str,
    ) -> Vec<crate::terminal::frontend::styled::StyledLine> {
        self.views.on_assistant_text_styled(text)
    }

    pub fn on_turn_end(&mut self) -> Vec<String> {
        self.views.on_turn_end()
    }

    pub fn on_turn_end_styled(&mut self) -> Vec<crate::terminal::frontend::styled::StyledLine> {
        self.views.on_turn_end_styled()
    }
}

impl Default for UiBridge {
    fn default() -> UiBridge {
        UiBridge::new()
    }
}

fn fallback_style_rows() -> Vec<StyledLine> {
    vec![StyledLine::new(vec![
        Span::new("⚠ ", "error".into()),
        Span::new(
            "ui status unavailable — showing plain status",
            "text.muted".into(),
        ),
    ])]
}

fn tie_warning(key: &str, actions: &[ViewActionRegistration]) -> String {
    let names: Vec<String> = actions
        .iter()
        .map(|action| match &action.view_id {
            Some(view) => format!("{}/{}.{}", action.owner, view, action.action_name),
            None => format!("{}/{}", action.owner, action.action_name),
        })
        .collect();
    format!(
        "shortcut '{key}' is tied between {}; no action invoked",
        names.join(", ")
    )
}

fn tie_text(resolution: &ShortcutResolution, key: &str) -> String {
    match resolution {
        ShortcutResolution::Tie { warning, .. } => warning.clone(),
        _ => tie_warning(key, &[]),
    }
}

#[cfg(test)]
mod tests {
    use super::valid_semantic_token;

    #[test]
    fn semantic_tokens_include_tool_roles_and_diff_emphasis() {
        for token in [
            "tool.read",
            "tool.shell",
            "tool.edit",
            "tool.write",
            "tool.codemode",
            "diff.addedEmphasis",
            "diff.removedEmphasis",
            "markdown.inlineCode",
        ] {
            assert!(valid_semantic_token(token), "{token} must be accepted");
        }
        assert!(!valid_semantic_token("tool.unknown"));
    }

    #[test]
    fn default_footer_shows_the_effort_badge_beside_the_model() {
        use super::super::session_port::EffortDisplay;
        use super::{StatusDisplay, StatusPresentation, render_status_frame};
        let display = StatusDisplay {
            model: Some("m1".to_string()),
            effort: EffortDisplay {
                badge: Some("high".to_string()),
                ..EffortDisplay::default()
            },
            ..StatusDisplay::default()
        };
        let text: String = render_status_frame(&StatusPresentation::default(), &display, 80)
            .iter()
            .flat_map(|line| line.spans.iter().map(|span| span.text.clone()))
            .collect();
        assert!(text.contains("m1 · high"), "{text}");
    }

    #[test]
    fn default_footer_is_native_with_gutter_and_cuts_the_left_side_first() {
        use super::super::session_port::EffortDisplay;
        use super::{StatusDisplay, StatusPresentation, render_status_frame};
        let display = StatusDisplay {
            cwd: Some("/work/mote".to_string()),
            branch: Some("main".to_string()),
            provider: Some("openai".to_string()),
            model: Some("gpt-5".to_string()),
            context_window: Some(200_000),
            context_used: Some(50_000),
            queued_count: 1,
            effort: EffortDisplay {
                badge: Some("high".to_string()),
                ..EffortDisplay::default()
            },
            ..StatusDisplay::default()
        };
        let wide = render_status_frame(&StatusPresentation::native(), &display, 80);
        assert_eq!(wide.len(), 1, "one native footer row");
        let text = wide[0].plain_text();
        assert!(
            text.starts_with(" /work/mote"),
            "gutter, then directory: {text:?}"
        );
        assert!(
            text.ends_with("gpt-5 · high · 25% context"),
            "model, effort, context on the right: {text:?}"
        );
        assert!(
            !text.contains("openai") && !text.contains("queued"),
            "{text:?}"
        );

        let narrow = render_status_frame(&StatusPresentation::native(), &display, 30);
        assert_eq!(narrow.len(), 1, "narrow footer stays one row");
        let narrow_text = narrow[0].plain_text();
        assert!(
            super::super::styled::display_width(&narrow_text) <= 30,
            "{narrow_text:?}"
        );
        assert!(
            narrow_text.ends_with("gpt-5 · high · 25% context"),
            "right side survives: {narrow_text:?}"
        );

        let blank =
            render_status_frame(&StatusPresentation::native(), &StatusDisplay::default(), 80);
        assert!(blank.is_empty(), "nothing known, nothing drawn");
    }

    #[test]
    fn effort_status_fields_render_badge_and_parts_as_text() {
        use super::super::session_port::EffortDisplay;
        use super::{
            StatusDisplay, StatusField, StatusItem, StatusPresentation, render_status_frame,
        };
        assert_eq!(StatusField::parse("effort"), Some(StatusField::Effort));
        assert_eq!(
            StatusField::parse("effort_next"),
            Some(StatusField::EffortNext)
        );
        let presentation = StatusPresentation {
            separator: " · ".to_string(),
            left: vec![
                StatusItem::new(StatusField::Model),
                StatusItem::new(StatusField::Effort),
            ],
            right: vec![
                StatusItem::new(StatusField::EffortRequested),
                StatusItem::new(StatusField::EffortEffective),
                StatusItem::new(StatusField::EffortNext),
            ],
        };
        let display = StatusDisplay {
            model: Some("m".to_string()),
            effort: EffortDisplay {
                badge: Some("medium · next high".to_string()),
                requested: Some("medium".to_string()),
                effective: Some("medium".to_string()),
                next: Some("high".to_string()),
            },
            ..StatusDisplay::default()
        };
        let text: String = render_status_frame(&presentation, &display, 200)
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("medium · next high"), "{text}");
        assert!(text.contains("medium"), "{text}");
        assert!(text.contains("high"), "{text}");
        // Absent facts stay absent: no badge text without route capability.
        let empty = StatusDisplay::default();
        let blank: String = render_status_frame(&presentation, &empty, 200)
            .iter()
            .map(|line| line.plain_text())
            .collect();
        assert!(!blank.contains("effort"), "{blank}");
    }
}
