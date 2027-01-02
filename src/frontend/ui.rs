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

use anyhow::Context as _;
use std::sync::Arc;
use std::time::Instant;

use serde_json::json;

use super::action_reply::ActionReply;
use super::clock::{Clock, SystemClock};
use super::composer::{
    EditorPresentation, KeyStroke, RouteContext, RouteOutcome, ShortcutResolution,
};
use super::core::{Effect, Notice, PickChoice, ReplayNotice, TerminalCore};
use super::input::{
    EXTERNAL_EDITOR_KEY, InputEvent, PROMPT_SEARCH_KEY, PointerInput, PointerKind,
    TOGGLE_EXPANDED_KEYS, TOGGLE_THINKING_KEY,
};
use super::session_port::{EffortDisplay, SessionAppearance};
use super::shown::ShownAs;
use super::styled::{Alignment, SemanticToken, Span, StyledLine, Token, tokens};
use super::views::{
    ActionOutcome, DisplayedView, IN_PLACE, Place, ViewFrame, ViewFrameInput, ViewKey, ViewManager,
    ViewPlacement, parse_ui_lines,
};
use crate::context_usage::{FILLING_PERCENT, NEARLY_FULL_PERCENT, percent, short_count};
use crate::contracts::SessionId;
use crate::contracts::{
    ActionState, CallActivity, Fault, NoticeLevel, PendingInput, PendingKind, Phase, Record,
    ViewActionRegistration, ViewData,
};
use crate::extensions::host::{AfterRequest, Loaded, UiComponent};
use crate::retry::retry_reason;
use crate::sanitize::sanitize_text;
use serde_json::Value as JsonValue;

/// The queue as `ctx.data.queue`: each message with its kind, its number
/// (follow-ups only, from 1, as `/remove-followup` takes it) and whether
/// it is held. `kind` is `"steering"` or `"follow_up"`. Steering has no
/// `number` key at all: a JSON null would reach Lua as a truthy value.
fn queue_data(pending: &[PendingInput]) -> Vec<JsonValue> {
    let mut number = 0;
    let mut rows = Vec::with_capacity(pending.len());
    for item in pending {
        let mut row = match item.kind {
            PendingKind::Steering => json!({"kind": "steering"}),
            PendingKind::FollowUp { .. } => {
                number += 1;
                json!({"kind": "follow_up", "number": number})
            }
        };
        row["id"] = json!(item.id);
        row["text"] = json!(item.text);
        row["shown"] = json!(item.shown());
        row["held"] = json!(item.is_held());
        rows.push(row);
    }
    rows
}

/// Format the typed session phase for UI data. An active turn with an idle
/// snapshot is still shown as working while its live events catch up.
fn phase_label(phase: Phase, active_turn: bool) -> &'static str {
    match phase {
        Phase::Idle if active_turn => "working",
        Phase::Idle => "idle",
        Phase::Preparing => "preparing",
        Phase::Executing => "executing",
        Phase::Cancelling => "cancelling",
        Phase::Running => "running",
        Phase::Closing => "closing",
    }
}

/// Every view there is: Mote's own first, then those of plugins.
fn all_views(loaded: &Loaded) -> Vec<crate::contracts::ViewRegistration> {
    let native = super::core::NATIVE_VIEWS.into_iter();
    super::views::with_native_views(native, loaded.view_registrations())
}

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

/// A global action with this name toggles readable thinking after its Lua callback.
fn is_toggle_thinking_action(action: &ViewActionRegistration) -> bool {
    action.action_name == "toggle-thinking" && action.scope == crate::contracts::ActionScope::Global
}

/// A global action with this name opens the prompt search after its Lua
/// callback (`ctrl+r` by default), in the same way.
const PROMPT_SEARCH_ACTION: &str = "search-history";

fn is_prompt_search_action(action: &ViewActionRegistration) -> bool {
    action.action_name == PROMPT_SEARCH_ACTION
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
    pub context_unknown: Option<&'static str>,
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
    /// Canonical wire spellings. The default footer order is intentionally
    /// configured separately by `StatusPresentation::default`.
    pub const NAMES: [(&'static str, StatusField); 12] = [
        ("cwd", StatusField::Cwd),
        ("branch", StatusField::Branch),
        ("provider", StatusField::Provider),
        ("model", StatusField::Model),
        ("context", StatusField::Context),
        ("elapsed", StatusField::Elapsed),
        ("queued", StatusField::Queued),
        ("phase", StatusField::Phase),
        ("effort", StatusField::Effort),
        ("effort_requested", StatusField::EffortRequested),
        ("effort_effective", StatusField::EffortEffective),
        ("effort_next", StatusField::EffortNext),
    ];

    pub fn as_str(self) -> &'static str {
        Self::NAMES
            .iter()
            .find_map(|(name, field)| (*field == self).then_some(*name))
            .expect("every status field has a wire name")
    }

    pub fn parse(value: &str) -> Option<StatusField> {
        Self::NAMES
            .iter()
            .find_map(|(name, field)| (*name == value).then_some(*field))
    }

    fn default_token(self) -> SemanticToken {
        match self {
            StatusField::Cwd => SemanticToken::TextSecondary,
            StatusField::Branch => SemanticToken::Accent,
            StatusField::Provider => SemanticToken::TextMuted,
            StatusField::Model => SemanticToken::TextSecondary,
            StatusField::Context => SemanticToken::TextMuted,
            StatusField::Elapsed => SemanticToken::Accent,
            StatusField::Queued => SemanticToken::Warning,
            StatusField::Phase => SemanticToken::TextSecondary,
            StatusField::Effort
            | StatusField::EffortRequested
            | StatusField::EffortEffective
            | StatusField::EffortNext => SemanticToken::Accent,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusItem {
    pub field: StatusField,
    pub token: SemanticToken,
    pub label: String,
}

impl StatusItem {
    fn new(field: StatusField) -> StatusItem {
        StatusItem {
            field,
            token: field.default_token(),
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
    pub fn from_json(value: &serde_json::Value) -> anyhow::Result<StatusPresentation> {
        let object = value
            .as_object()
            .context("status presentation must be an object")?;
        let mut config = StatusPresentation::default();
        if let Some(layout) = object.get("layout") {
            let layout = layout
                .as_str()
                .context("status field 'layout' must be a string")?;
            if layout != "split" {
                anyhow::bail!("status layout '{layout}' is not supported (expected 'split')");
            }
        }
        if let Some(separator) = object.get("separator") {
            config.separator = separator
                .as_str()
                .context("status field 'separator' must be a string")?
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
                .context("status field 'tokens' must be an object")?;
            for (name, value) in tokens {
                let field = StatusField::parse(name)
                    .with_context(|| format!("status unknown field '{name}'"))?;
                let token = value
                    .as_str()
                    .with_context(|| format!("status token '{name}' must be a string"))?;
                let token = SemanticToken::from_name(token).ok_or_else(|| {
                    anyhow::anyhow!("status token '{name}' references unknown token '{token}'")
                })?;
                for item in config
                    .left
                    .iter_mut()
                    .chain(config.right.iter_mut())
                    .filter(|item| item.field == field)
                {
                    item.token = token;
                }
            }
        }
        if let Some(labels) = object.get("labels") {
            let labels = labels
                .as_object()
                .context("status field 'labels' must be an object")?;
            for (name, value) in labels {
                let field = StatusField::parse(name)
                    .with_context(|| format!("status unknown field '{name}'"))?;
                let label = value
                    .as_str()
                    .with_context(|| format!("status label '{name}' must be a string"))?;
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

fn parse_status_items(value: &serde_json::Value, side: &str) -> anyhow::Result<Vec<StatusItem>> {
    let items = value
        .as_array()
        .with_context(|| format!("status field '{side}' must be an array"))?;
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let mut parsed = match item {
            serde_json::Value::String(name) => {
                let field = StatusField::parse(name).with_context(|| {
                    format!("status {side}[{index}] has unknown field '{name}'")
                })?;
                StatusItem::new(field)
            }
            serde_json::Value::Object(fields) => {
                let name = fields
                    .get("field")
                    .and_then(|value| value.as_str())
                    .with_context(|| format!("status {side}[{index}] needs string 'field'"))?;
                let field = StatusField::parse(name).with_context(|| {
                    format!("status {side}[{index}] has unknown field '{name}'")
                })?;
                let mut item = StatusItem::new(field);
                if let Some(label) = fields.get("label") {
                    item.label = label
                        .as_str()
                        .with_context(|| format!("status {side}[{index}] label must be a string"))?
                        .to_string();
                }
                if let Some(token) = fields.get("token") {
                    let token = token.as_str().with_context(|| {
                        format!("status {side}[{index}] token must be a string")
                    })?;
                    let token = SemanticToken::from_name(token).ok_or_else(|| {
                        anyhow::anyhow!("status {side}[{index}] references unknown token '{token}'")
                    })?;
                    item.token = token;
                }
                item
            }
            _ => {
                anyhow::bail!("status {side}[{index}] must be a field name or object");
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
pub fn parse_status_style(value: &serde_json::Value) -> anyhow::Result<StatusStyle> {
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

fn format_elapsed(elapsed_millis: u64) -> String {
    let millis = elapsed_millis;
    if millis < 60_000 {
        format!("{}.{}s", millis / 1000, (millis % 1000) / 100)
    } else {
        let seconds = millis / 1000;
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    }
}

/// Put the context facts in a hook's argument. An absent one is left out, so
/// that Lua reads it as `nil` rather than as the JSON null value.
fn add_context(arg: &mut serde_json::Value, appearance: &SessionAppearance) {
    let facts = [
        ("context_window", appearance.context_window.map(Into::into)),
        ("context_used", appearance.context_used.map(Into::into)),
        (
            "context_unknown",
            appearance.context_unknown.map(Into::into),
        ),
    ];
    for (key, value) in facts {
        if let Some(value) = value {
            let value: serde_json::Value = value;
            arg[key] = value;
        }
    }
}

fn context_percent(display: &StatusDisplay) -> Option<u64> {
    percent(display.context_used?, display.context_window?)
}

fn context_text(display: &StatusDisplay) -> Option<String> {
    if let Some(percent) = context_percent(display) {
        // Colour alone would not say that it is nearly full.
        let hint = if percent >= NEARLY_FULL_PERCENT {
            " · /compact"
        } else {
            ""
        };
        return Some(format!("{percent}% context{hint}"));
    }
    match display.context_unknown {
        Some("compacted") => return Some("context compacted".to_string()),
        Some(_) => return Some("context unknown".to_string()),
        None => {}
    }
    match (display.context_window, display.context_used) {
        (_, Some(used)) => Some(format!("{} used", short_count(used))),
        (Some(window), None) if window > 0 => Some(format!("{} window", short_count(window))),
        _ => None,
    }
}

/// The token of one status item. The context field warns as it fills, unless
/// the look chose its own colour for it.
fn status_token(item: &StatusItem, display: &StatusDisplay) -> SemanticToken {
    if item.field == StatusField::Context && item.token == item.field.default_token() {
        match context_percent(display) {
            Some(percent) if percent >= NEARLY_FULL_PERCENT => return SemanticToken::Error,
            Some(percent) if percent >= FILLING_PERCENT => return SemanticToken::Warning,
            _ => {}
        }
    }
    item.token
}

fn status_field_text(field: StatusField, display: &StatusDisplay) -> Option<String> {
    match field {
        StatusField::Cwd => display.cwd.clone().filter(|text| !text.is_empty()),
        StatusField::Branch => display.branch.clone().filter(|text| !text.is_empty()),
        StatusField::Provider => display.provider.clone().filter(|text| !text.is_empty()),
        StatusField::Model => display.model.clone().filter(|text| !text.is_empty()),
        StatusField::Context => context_text(display),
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
    let text = format!("{}{}", sanitize_text(&item.label), sanitize_text(&value));
    vec![Span::new(text, Token::from(status_token(item, display)))]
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
    let separator = sanitize_text(&presentation.separator);
    let build_side = |items: &[StatusItem]| -> Vec<Span> {
        let mut spans = Vec::new();
        for item in items {
            let item_spans = status_item_spans(item, display);
            if item_spans.is_empty() {
                continue;
            }
            if !spans.is_empty() && !separator.is_empty() {
                spans.push(Span::new(separator.clone(), Token::new(tokens::TEXT_MUTED)));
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
    let spans_width = super::styled::spans_width;
    // Column 0 stays empty; content starts at column 1.
    let inner = width.saturating_sub(1).max(1);
    let left_width = spans_width(&left);
    let right_width = spans_width(&right);
    let mut spans = Vec::new();
    if left.is_empty() {
        let pad = inner.saturating_sub(right_width);
        if pad > 0 {
            spans.push(Span::new(" ".repeat(pad), Token::new(tokens::TEXT_MUTED)));
        }
        spans.extend(right);
    } else if right.is_empty() {
        spans.extend(left);
    } else if left_width + 1 + right_width <= inner {
        spans.extend(left);
        spans.push(Span::new(
            " ".repeat(inner - left_width - right_width),
            Token::new(tokens::TEXT_MUTED),
        ));
        spans.extend(right);
    } else {
        // One row: the left side is cut first, and the right side keeps its
        // width so model, effort and context stay readable.
        let room = inner.saturating_sub(right_width + 1);
        if room > 0 {
            let cut = clip_footer_line(StyledLine::new(left).with_alignment(Alignment::Left), room);
            spans.extend(cut.spans);
            spans.push(Span::new(" ", Token::new(tokens::TEXT_MUTED)));
        }
        spans.extend(right);
    }
    let mut out = vec![Span::new(" ", Token::new(tokens::TEXT_MUTED))];
    out.extend(spans);
    vec![clip_footer_line(
        StyledLine::new(out).with_alignment(Alignment::Left),
        width,
    )]
}

fn clip_footer_line(line: StyledLine, width: usize) -> StyledLine {
    let spans = super::styled::truncate_spans(&line.spans, width, false);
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
    thinking_visible: bool,
    another: bool,
    phase: String,
    step: u64,
    attempt: u64,
    appearance: SessionAppearance,
    queued_count: usize,
    draft_epoch: u64,
}

#[derive(Clone, PartialEq, Eq)]
struct UiStartupKey {
    session: Option<SessionId>,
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
    thinking_visible: bool,
    another: bool,
    phase: String,
    step: u64,
    attempt: u64,
    appearance: SessionAppearance,
    queued_count: usize,
    draft_epoch: u64,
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
            context_unknown: self.appearance.context_unknown,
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

/// What the `notice` hook made of one notice. `rows` is `None` for the
/// native look, `Some(vec![])` to keep the notice out of the transcript.
/// `diagnostics` are native notices to commit alongside it: a failing
/// hook's owner diagnostic, or notices the hook posted while it ran.
#[derive(Debug, Default)]
pub struct NoticeRender {
    pub rows: Option<Vec<StyledLine>>,
    pub diagnostics: Vec<Notice>,
}

impl NoticeRender {
    fn native() -> NoticeRender {
        NoticeRender {
            rows: None,
            diagnostics: Vec::new(),
        }
    }
}

/// Run the `notice` hook for one recorded notice. Its argument is the
/// original notice (text, level, owner, persist) and a context table
/// (width, theme, replay). A failure or an invalid value gives the native
/// look plus the owner's diagnostic. Notices the hook posted during the call
/// are returned as native diagnostics, so the hook cannot recurse.
pub(super) async fn render_notice(
    loaded: &Loaded,
    theme: &str,
    record: &ReplayNotice,
    width: usize,
    replay: bool,
    now_ms: u64,
) -> NoticeRender {
    let Some(component) = loaded.ui_component(crate::extensions::host::UiSurface::Notice) else {
        return NoticeRender::native();
    };
    let level = record.level.as_str();
    // Mote's own notices carry no `owner` key, so Lua reads nil (a JSON
    // null would arrive as the `mote.json.null` value).
    let mut notice = json!({
        "text": record.text,
        "level": level,
        "persist": record.persist,
    });
    if let Some(owner) = &record.owner {
        notice["owner"] = json!(owner);
    }
    let ctx = json!({ "width": width, "theme": theme, "replay": replay, "now_ms": now_ms });
    let outcome = loaded
        .invoke_ui_component(&component, vec![notice, ctx], None)
        .await;
    let mut render = NoticeRender::default();
    for queued in loaded.take_notices() {
        render.diagnostics.push(Notice {
            text: queued.text,
            level: queued.level,
            owner: queued.owner,
            persist: queued.persist,
        });
    }
    let owner = component.owner().unwrap_or("notice").to_string();
    match outcome {
        Ok(JsonValue::Null) => {}
        Ok(JsonValue::Bool(false)) => render.rows = Some(Vec::new()),
        Ok(value) => match super::views::parse_ui_lines(&value) {
            Ok(rows) => render.rows = Some(rows),
            Err(error) => render
                .diagnostics
                .push(diagnostic(&owner, &format!("{error:#}"))),
        },
        Err(fault) => render.diagnostics.push(diagnostic(
            &owner,
            &format!("notice callback failed: {fault:?}"),
        )),
    }
    render
}

/// Distinct render warnings posted per host before the rest are only logged.
const POSTED_WARNING_LIMIT: usize = 64;

/// Owner diagnostic for a failing notifier. Mote posts it, so it has no owner.
fn diagnostic(owner: &str, message: &str) -> Notice {
    Notice::mote(
        format!(
            "{owner}: notice hook returned no usable rows, so the native look is used: {message}"
        ),
        NoticeLevel::Warning,
    )
}

pub struct UiBridge {
    /// Delayed `mote.ui.request_refresh` calls: (due, owner, view ID).
    refresh_timers: Vec<(std::time::Instant, String, String)>,
    /// Pending `mote.ui.after` callbacks and when they are due. A later call
    /// with the same owner and key takes the earlier one's place.
    after_timers: Vec<(std::time::Instant, AfterRequest)>,
    /// Set when `<status>` was requested: the footer is recomputed next.
    status_forced: bool,
    views: ViewManager,
    /// The transcript's expanded mode, kept across view resets.
    expanded: bool,
    host: Option<Arc<Loaded>>,
    /// The size of a cell, when the terminal shows images.
    image_cell: Option<super::graphics::Cell>,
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
    startup_was_active: bool,
    draft_was_empty: bool,
    last_ui_diagnostic: Option<String>,
    /// Render warnings already posted for this host.
    posted_warnings: std::collections::BTreeSet<String>,
    appearance: SessionAppearance,
    /// Monotonic clock shared with the terminal loop's scheduler. Work
    /// elapsed time is measured from the turn becoming active, not derived
    /// from an assumed spinner tick interval.
    clock: Arc<dyn Clock>,
    /// Clock reading that `now_ms` counts from (set when the clock is set).
    clock_origin: Instant,
    work_started: Option<Instant>,
    last_work_active: bool,
    /// What the `shown` hook was last asked, and drew. `None`: the native row.
    shown_rows: Option<(JsonValue, Option<Vec<StyledLine>>)>,
    /// The session on screen at the last refresh, when not the open one.
    shown_as: Option<ShownAs>,
    /// What the `views` hook was told, and the views it chose.
    placements: Option<(JsonValue, Option<Vec<ViewPlacement>>)>,
    /// When the turn began that the open session was left with.
    work_left: Option<(Instant, crate::contracts::TurnId)>,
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
            refresh_timers: Vec::new(),
            after_timers: Vec::new(),
            status_forced: false,
            views: ViewManager::new(),
            expanded: false,
            host: None,
            image_cell: None,
            theme: String::new(),
            ui_status: None,
            style_rows: Vec::new(),
            ui_status_key: None,
            status_output: None,
            ui_startup_key: None,
            startup_was_active: false,
            draft_was_empty: true,
            last_ui_diagnostic: None,
            posted_warnings: Default::default(),
            appearance: SessionAppearance::default(),
            clock: Arc::new(SystemClock),
            clock_origin: Instant::now(),
            work_started: None,
            last_work_active: false,
            shown_rows: None,
            shown_as: None,
            placements: None,
            work_left: None,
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

    /// Milliseconds on the bridge clock since it was set. Monotonic, and
    /// the same time a notice or status callback sees as `now_ms`.
    pub fn now_ms(&self) -> u64 {
        self.clock
            .now()
            .saturating_duration_since(self.clock_origin)
            .as_millis() as u64
    }

    /// Use the same clock as the terminal loop. Tests inject a manual clock;
    /// elapsed work is always measured from the real active-turn timestamp.
    pub fn set_clock(&mut self, clock: Arc<dyn Clock>) {
        self.clock_origin = clock.now();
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
        let below = self.below_rows(core);
        if below.is_empty() && self.style_rows.is_empty() {
            return frame;
        }
        let height = core.height().max(1);
        let footer = [below.as_slice(), &self.style_rows].concat();
        // Reserve room for the footer and the active input line; oversized
        // upper output drops first, preserving the composer and footer.
        let max_above = height.saturating_sub(footer.len());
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

    fn views_in(&self, place: Place) -> impl Iterator<Item = &DisplayedView> {
        self.frame
            .views
            .iter()
            .filter(move |view| view.place() == place)
    }

    /// The rows of views between the composer and the footer. A low terminal
    /// cuts them off before it does the composer.
    fn below_rows(&self, core: &TerminalCore) -> Vec<StyledLine> {
        const COMPOSER_ROWS: usize = 4;
        let mut in_place = self
            .views_in(Place::InPlace)
            .filter(|view| !view.rows.is_empty());
        let composer = (in_place.next()).map_or(COMPOSER_ROWS, |view| view.rows.len() + 2);
        let room = core
            .height()
            .saturating_sub(self.style_rows.len() + composer);
        let views = self.views_in(Place::Below);
        views
            .flat_map(|view| view.styled_rows.iter().cloned())
            .take(room)
            .collect()
    }

    /// See [`ToolGroupTracker::is_open`](super::views::ToolGroupTracker::is_open).
    pub fn group_open(&self) -> bool {
        self.views.tool_tracker().is_open()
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

    /// What plugins are told about the terminal's images.
    pub fn set_image_cell(&mut self, cell: Option<super::graphics::Cell>) {
        self.image_cell = cell;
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
        if let Some(host) = &self.host {
            host.set_image_cell(self.image_cell);
        }
        self.ui_status = None;
        self.style_rows.clear();
        self.ui_status_key = None;
        // A reload or a host change cancels pending delayed refreshes.
        self.refresh_timers.clear();
        self.after_timers.clear();
        self.status_forced = false;
        self.status_output = None;
        self.ui_startup_key = None;
        self.shown_rows = None;
        self.placements = None;
        self.startup_was_active = false;
        self.last_ui_diagnostic = None;
        self.posted_warnings.clear();
        core.set_footer_height(0);
        self.work_started = None;
        self.last_work_active = false;
        self.dirty = true;
        let editor = self.host.as_ref().and_then(|host| host.selected_editor());
        let registered = editor.and_then(|editor| editor.presentation);
        // Registration checked it.
        let initial = (registered.and_then(|given| EditorPresentation::from_json(&given).ok()))
            .unwrap_or_default();
        core.composer_mut().set_editor(initial);
        core.on_ui_host_changed();
        if self.host.is_none() {
            core.set_above_composer_rows(Vec::new());
            core.set_above_composer_styled_rows(Vec::new());
            core.replace_composer(None);
        }
    }

    /// The host's look changed (`mote.ui.set_look`): drop every row drawn by
    /// the old one. Open tool calls, pending timers and the draft stay.
    pub fn on_look_changed(&mut self, core: &mut TerminalCore) {
        if let Some(loaded) = &self.host {
            self.views.restyle(&all_views(loaded));
        }
        self.frame = ViewFrame::default();
        self.drawn = None;
        self.ui_status = None;
        self.style_rows.clear();
        self.ui_status_key = None;
        self.status_output = None;
        self.ui_startup_key = None;
        self.shown_rows = None;
        self.placements = None;
        self.last_ui_diagnostic = None;
        self.dirty = true;
        core.set_footer_height(0);
        core.close_pick();
        core.set_above_composer_styled_rows(Vec::new());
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

    /// Another session is on screen: forget what was counted for the last.
    /// A turn that already runs in the next one began at an unknown time,
    /// unless it is the one the open session was left with.
    pub fn on_session_changed(&mut self, core: &TerminalCore, next: &crate::contracts::Snapshot) {
        self.reset_views();
        self.last_work_active = next.turn.is_some();
        let left = self.work_started.take().zip(core.active_turn());
        if core.shown().is_none() {
            self.work_started = (self.work_left.take())
                .filter(|(_, turn)| next.turn == Some(*turn))
                .map(|(started, _)| started);
        } else if self.work_left.is_none() {
            self.work_left = left;
        }
    }

    /// Reset the views after the transcript was replaced, keeping the tool
    /// calls that have no outcome yet: the replacement leaves them out, and
    /// their outcome has to find them.
    pub fn reset_views_after_replay(&mut self) {
        let previous = std::mem::take(&mut self.views);
        self.reset_views();
        self.views.set_clock(self.clock.clone());
        self.views.carry_unresolved(&previous);
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// Record the geometry the sink actually drew for the last
    /// live frame (see [`OutputSink::last_live_area`](crate::terminal::OutputSink::last_live_area)).
    pub fn note_drawn(&mut self, drawn: Option<(u16, usize, usize)>) {
        self.drawn = drawn;
    }

    /// Re-render views whose inputs changed and fold the frame
    /// into the core (above-composer rows + widget ownership).
    /// Returns false when there is no host or nothing is dirty
    /// and no turn is active (an active turn advances the bundled
    /// spinner, so each tick legitimately re-renders it alone).
    /// When the first delayed refresh or callback is due.
    pub fn next_timer(&self) -> Option<std::time::Instant> {
        let refreshes = self.refresh_timers.iter().map(|(due, _, _)| *due);
        refreshes
            .chain(self.after_timers.iter().map(|(due, _)| *due))
            .min()
    }

    /// Start the delays that Lua asked for since the last time. This is also
    /// done after a frame, or a view that asks while it draws would wait for
    /// the next frame first.
    fn start_timers(&mut self, loaded: &Loaded) {
        for timer in loaded.take_refresh_timers() {
            let due = self.clock.now() + std::time::Duration::from_millis(timer.delay_ms);
            match self
                .refresh_timers
                .iter_mut()
                .find(|(_, owner, view)| *owner == timer.owner && *view == timer.view_id)
            {
                Some(existing) => existing.0 = existing.0.min(due),
                None => self.refresh_timers.push((due, timer.owner, timer.view_id)),
            }
        }
        for request in loaded.take_after_requests() {
            let due = self.clock.now() + std::time::Duration::from_millis(request.delay_ms);
            self.after_timers.retain(|(_, pending)| {
                pending.owner != request.owner || pending.key != request.key
            });
            self.after_timers.push((due, request));
        }
    }

    /// Notices and delayed refreshes queued by Lua since the last frame.
    /// Delays become timers on the bridge clock; due timers request a refresh.
    fn take_host_requests(&mut self, loaded: &Arc<Loaded>, core: &mut TerminalCore) {
        self.start_timers(loaded);
        let now = self.clock.now();
        let (due, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.refresh_timers)
            .into_iter()
            .partition(|(at, _, _)| *at <= now);
        self.refresh_timers = waiting;
        for (_, owner, view_id) in due {
            loaded.request_refresh_now(&owner, &view_id);
            // A fired refresh redraws even when the frame is otherwise clean.
            self.dirty = true;
        }
        if let Some(request) = loaded.take_pick() {
            core.open_pick(request);
        }
        for rows in loaded.take_pick_rows() {
            core.on_pick_rows(rows);
        }
        core.load_pick_tab(|owner, id, tab| loaded.load_pick_rows(owner, id, tab));
        for notice in loaded.take_notices() {
            core.queue_notice(Notice {
                text: notice.text,
                level: notice.level,
                owner: notice.owner,
                persist: notice.persist,
            });
        }
    }

    /// Draw one recorded notice through the `notice` hook. The result is
    /// the rows to draw, or `None` for the native look. Diagnostics are
    /// native notices for the caller to commit.
    pub(super) async fn render_notice(
        &self,
        record: &ReplayNotice,
        width: usize,
        replay: bool,
    ) -> NoticeRender {
        match self.host.as_deref() {
            Some(loaded) => {
                render_notice(loaded, &self.theme, record, width, replay, self.now_ms()).await
            }
            None => NoticeRender::native(),
        }
    }

    pub async fn refresh(&mut self, core: &mut TerminalCore) -> bool {
        let Some(loaded) = self.host.clone() else {
            return false;
        };
        self.take_host_requests(&loaded, core);
        // Due `mote.ui.after` callbacks run now. Their notices are queued
        // by the request drain below.
        let now = self.clock.now();
        let (due, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.after_timers)
            .into_iter()
            .partition(|(at, _)| *at <= now);
        self.after_timers = waiting;
        for (_, request) in due {
            match loaded.run_after(&request).await {
                Ok(()) | Err(Fault::Cancelled) => {}
                Err(fault) => {
                    let AfterRequest { owner, key, .. } = &request;
                    let message = format!("callback for '{key}' failed: {fault:?}");
                    loaded.report_diagnostic(Some(owner), message.clone());
                    core.post_notice(format!("{owner}: {message}"), NoticeLevel::Error);
                }
            }
        }
        self.take_host_requests(&loaded, core);
        core.set_notifier_active(
            loaded
                .ui_component(crate::extensions::host::UiSurface::Notice)
                .is_some(),
        );
        let ui_input_changed = match &self.ui_status {
            Some((revision, _)) => *revision != loaded.ui_revision(),
            None => true,
        };
        let draft_empty = core.composer().draft().is_empty();
        if self.draft_was_empty != draft_empty
            && (!core.pending_input().is_empty() || core.is_replaced())
        {
            self.dirty = true;
        }
        self.draft_was_empty = draft_empty;
        // Another session on screen has other views.
        if self.shown_as.as_ref() != core.shown() {
            self.shown_as = core.shown().cloned();
            self.dirty = true;
        }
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
        let elapsed_millis = self.work_started.map(|started| {
            now.duration_since(started)
                .as_millis()
                .min(u64::MAX as u128) as u64
        });
        let mut input = ViewFrameInput::new(core.width());
        // One row is for its text field, and one parts it from the text.
        let free = core.height().saturating_sub(self.style_rows.len() + 2);
        input.max_height_in_place = Some(free.max(1));
        input.shown = core.shown().map(|shown| {
            json!({
                "title": shown.title,
                "detail": shown.detail,
                "active": active,
                "phase": phase_label(core.phase(), core.active_turn().is_some()),
                "step": core.step(),
            })
        });
        input.gap = core.transcript_style().gap;
        input.theme = self.theme.clone();
        input.now_ms = self.now_ms();
        for registration in &loaded.view_registrations() {
            let mut data = serde_json::Map::new();
            for kind in &registration.data {
                let facts = match kind {
                    ViewData::Turn => self.turn_data(core),
                    ViewData::Queue => queue_data(core.pending_input()).into(),
                    // Text from before a view took the composer's place is set aside.
                    ViewData::Composer if registration.area == IN_PLACE => {
                        json!({ "draft_empty": draft_empty || !core.is_replaced() })
                    }
                    ViewData::Composer => json!({ "draft_empty": draft_empty }),
                };
                data.insert(kind.name().to_string(), facts);
            }
            input = input.with_data(ViewKey::from_registration(registration), data.into());
        }
        input.native = core.native_views();
        input.hidden = loaded.hidden_views();
        let views_warning = self.refresh_ui_views(&loaded, core, active).await;
        input.placements = self
            .placements
            .as_ref()
            .and_then(|(_, views)| views.clone());
        let frame = self.views.update(&loaded, &input).await;
        self.status_forced |= self.views.take_status_refresh();
        let snapshot = StyleStatusSnapshot {
            width: core.width(),
            height: core.height(),
            active,
            thinking_visible: core.thinking_visible(),
            another: core.shown().is_some(),
            phase: phase_label(core.phase(), core.active_turn().is_some()).to_string(),
            step: core.step(),
            attempt: core.attempt(),
            appearance: self.appearance.clone(),
            queued_count: core.pending_input().len(),
            draft_epoch: core.composer().draft_epoch(),
            elapsed_millis: elapsed_millis.unwrap_or(0),
        };
        let startup_warning = self.refresh_ui_startup(&loaded, core).await;
        self.startup_was_active = startup_active;
        let shown_warning = self.refresh_ui_shown(&loaded, core).await;
        let style_warning = self.refresh_ui_status(&loaded, snapshot).await;
        self.frame = frame;
        let in_place = self
            .views_in(Place::InPlace)
            .find(|view| !view.rows.is_empty());
        let replaced = core.is_replaced();
        core.replace_composer(in_place.map(|view| (view.styled_rows.clone(), view.input.clone())));
        core.set_footer_height(self.below_rows(core).len() + self.style_rows.len());
        core.set_external_views(true);
        self.sync_above_rows(core);
        let mut warnings = std::mem::take(&mut self.frame.warnings);
        warnings.extend(startup_warning);
        warnings.extend(shown_warning);
        warnings.extend(views_warning);
        if let Some(warning) = style_warning {
            warnings.push(warning);
        }
        self.post_warnings(core, warnings);
        self.start_timers(&loaded);
        // With the draft swapped, the next frame draws the views for the other one.
        self.dirty = replaced != core.is_replaced();
        true
    }

    /// `ctx.data.turn`. It holds times and not durations, so that it changes
    /// when the turn does and not with every tick.
    fn turn_data(&self, core: &TerminalCore) -> JsonValue {
        let at = |time: Instant| {
            let since = time.saturating_duration_since(self.clock_origin);
            since.as_millis() as u64
        };
        let mut turn = json!({
            "active": core.active_turn().is_some(),
            "phase": phase_label(core.phase(), core.active_turn().is_some()),
            "step": core.step(),
            "attempt": core.attempt(),
        });
        if let Some(started) = self.work_started {
            turn["started_ms"] = json!(at(started));
        }
        if let Some((wait, due)) = core.retry_wait() {
            turn["retry"] = json!({
                "reason": retry_reason(wait),
                "attempt": wait.attempt,
                "max_attempts": wait.max_attempts,
                "due_ms": at(due),
            });
        }
        turn
    }

    /// Post render warnings as notices, each distinct text once per host: a
    /// view that keeps failing must not fill the transcript.
    fn post_warnings(&mut self, core: &mut TerminalCore, warnings: Vec<String>) {
        for warning in warnings {
            if self.posted_warnings.len() < POSTED_WARNING_LIMIT
                && self.posted_warnings.insert(warning.clone())
            {
                core.post_notice(warning, NoticeLevel::Warning);
            }
        }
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

    /// Let the `views` hook choose which views are drawn and in what order. It
    /// is asked again only when what it was told has changed. After an error
    /// all of them are drawn as registered.
    async fn refresh_ui_views(
        &mut self,
        loaded: &Loaded,
        core: &mut TerminalCore,
        active: bool,
    ) -> Option<String> {
        let Some(component) = loaded.ui_component(crate::extensions::host::UiSurface::Layout)
        else {
            self.placements = None;
            return None;
        };
        let focus = self.views.view_focus();
        let focused = |view: &crate::contracts::ViewRegistration| {
            let holds = |focus: &super::composer::ViewFocus| {
                focus.owner == view.owner && focus.view_id == view.view_id
            };
            focus.as_ref().is_some_and(holds)
        };
        let hidden = loaded.hidden_views();
        let views: Vec<JsonValue> = all_views(loaded)
            .iter()
            .map(|view| {
                json!({
                    "owner": view.owner,
                    "id": view.view_id,
                    "focused": focused(view),
                    "hidden": hidden.contains(&ViewKey::from_registration(view).to_string()),
                })
            })
            .collect();
        let mut arg = json!({
            "views": views,
            "active": active,
            "width": core.width(),
            "height": core.height(),
            "theme": self.theme,
        });
        let key = json!([arg, loaded.ui_revision()]);
        if matches!(&self.placements, Some((asked, _)) if *asked == key) {
            return None;
        }
        arg["surface"] = json!("layout");
        let owner = component.owner().map(str::to_string);
        let answer = loaded.invoke_ui_component(&component, vec![arg], None);
        let chosen = match answer.await {
            Ok(value) => {
                ViewPlacement::parse(&value).context("ui.layout callback returned invalid data")
            }
            // A reload stopped it, so nothing failed.
            Err(Fault::Cancelled) => return None,
            Err(fault) => Err(anyhow::anyhow!("ui.layout callback failed: {fault:?}")),
        };
        let (views, problem) = match chosen {
            Ok(views) => (views, None),
            Err(problem) => (None, Some(problem)),
        };
        self.placements = Some((key, views));
        self.note_ui_error(loaded, owner.as_deref(), format!("{:#}", problem?))
    }

    /// Let the `shown` hook draw the row that names another session on screen.
    /// Like a notifier it returns rows, nil for the native row or false for
    /// none, and it is asked again only when what it was told has changed.
    async fn refresh_ui_shown(
        &mut self,
        loaded: &Loaded,
        core: &mut TerminalCore,
    ) -> Option<String> {
        let component = core
            .shown()
            .zip(loaded.ui_component(crate::extensions::host::UiSurface::Shown));
        let Some((shown, component)) = component else {
            self.shown_rows = None;
            return None;
        };
        let mut arg = json!({
            "title": shown.title,
            "detail": shown.detail,
            "token": shown.token().as_str(),
            "active": core.active_turn().is_some(),
            "phase": phase_label(core.phase(), core.active_turn().is_some()),
            "width": core.width(),
            "theme": self.theme,
        });
        let key = json!([arg, loaded.ui_revision()]);
        if matches!(&self.shown_rows, Some((asked, _)) if *asked == key) {
            return None;
        }
        arg["surface"] = json!("shown");
        let owner = component.owner().map(str::to_string);
        let answer = loaded.invoke_ui_component(&component, vec![arg], None);
        let drawn = match answer.await {
            Ok(JsonValue::Null) => Ok(None),
            Ok(JsonValue::Bool(false)) => Ok(Some(Vec::new())),
            Ok(value) => super::views::parse_ui_lines(&value)
                .map(|rows| {
                    let clip = |row| clip_footer_line(row, core.width());
                    Some(rows.into_iter().map(clip).collect())
                })
                .context("ui.shown callback returned invalid data"),
            Err(Fault::Cancelled) => return None,
            Err(fault) => Err(anyhow::anyhow!("ui.shown callback failed: {fault:?}")),
        };
        let (rows, problem) = match drawn {
            Ok(rows) => (rows, None),
            Err(problem) => (None, Some(problem)),
        };
        self.shown_rows = Some((key, rows));
        self.note_ui_error(loaded, owner.as_deref(), format!("{:#}", problem?))
    }

    /// Invoke the public `startup` hook while the view is live, and after it
    /// is in scrollback, so that a redraw has it at the new width and theme.
    /// Display-only facts are supplied from the port's cached appearance;
    /// missing facts stay absent.
    async fn refresh_ui_startup(
        &mut self,
        loaded: &Loaded,
        core: &mut TerminalCore,
    ) -> Option<String> {
        // Otherwise the core keeps what it has, to write to scrollback.
        if !core.startup_active() && !core.startup_written() {
            self.ui_startup_key = None;
            return None;
        }
        let (width, height) = (core.width(), core.height());
        let component = loaded.ui_component(crate::extensions::host::UiSurface::Startup);
        let Some(component) = component else {
            core.set_startup_rows(Vec::new());
            self.ui_startup_key = None;
            return None;
        };
        let key = UiStartupKey {
            session: core.session_id(),
            revision: loaded.ui_revision(),
            theme: self.theme.clone(),
            width,
            height,
            appearance: self.appearance.clone(),
        };
        if self.ui_startup_key.as_ref() == Some(&key) {
            return None;
        }
        let mut arg = json!({
            "surface": "startup",
            "width": width,
            "height": height,
            "theme": self.theme,
            "version": env!("CARGO_PKG_VERSION"),
            "cwd": self.appearance.cwd,
            "branch": self.appearance.branch,
            "provider": self.appearance.provider,
            "model": self.appearance.model,
        });
        add_context(&mut arg, &self.appearance);
        let owner = component.owner().map(str::to_string);
        let result = loaded
            .invoke_ui_component(&component, vec![arg], None)
            .await;
        self.ui_startup_key = Some(key);
        let mut rows = Vec::new();
        let warning = match result {
            Ok(value) => match parse_ui_lines(&value) {
                Ok(lines) => {
                    rows = lines
                        .into_iter()
                        .map(|line| clip_footer_line(line, width))
                        .collect();
                    None
                }
                Err(error) => {
                    let message = format!("ui.startup callback returned invalid data: {error:#}");
                    self.note_ui_error(loaded, owner.as_deref(), message)
                }
            },
            Err(Fault::Cancelled) => None,
            Err(fault) => {
                let message = format!("ui.startup callback failed: {fault:?}");
                self.note_ui_error(loaded, owner.as_deref(), message)
            }
        };
        core.set_startup_rows(rows);
        warning
    }

    /// Invoke the independent `status` UI hook with structured read-only
    /// context and keep the typed styled lines as the live footer. Widgets and
    /// editor state are untouched. With no `status` hook there is no footer.
    async fn refresh_ui_status(
        &mut self,
        loaded: &Loaded,
        snapshot: StyleStatusSnapshot,
    ) -> Option<String> {
        let revision = loaded.ui_revision();
        if std::mem::take(&mut self.status_forced) {
            self.ui_status_key = None;
        }
        if self.ui_status.as_ref().map(|(cached, _)| *cached) != Some(revision) {
            self.ui_status = Some((
                revision,
                loaded.ui_component(crate::extensions::host::UiSurface::Status),
            ));
            self.status_output = None;
        }
        let component = self
            .ui_status
            .as_ref()
            .and_then(|(_, component)| component.clone());
        let Some(component) = component else {
            // Without a status hook there is no footer: the native look draws
            // none, and no row is reserved below the composer.
            self.ui_status_key = None;
            self.status_output = None;
            self.style_rows = Vec::new();
            return None;
        };
        let key = UiStatusKey {
            revision,
            theme: self.theme.clone(),
            width: snapshot.width,
            height: snapshot.height,
            active: snapshot.active,
            thinking_visible: snapshot.thinking_visible,
            another: snapshot.another,
            phase: snapshot.phase.clone(),
            step: snapshot.step,
            attempt: snapshot.attempt,
            appearance: snapshot.appearance.clone(),
            queued_count: snapshot.queued_count,
            draft_epoch: snapshot.draft_epoch,
        };
        let mut warning = None;
        if self.ui_status_key.as_ref() != Some(&key) || self.status_output.is_none() {
            // The callback receives display state only. Prompt/reply text,
            // pending-input contents and time-varying tick state stay out of
            // status callbacks; structured status fields render in Rust.
            let mut arg = json!({
                "surface": "status",
                "width": snapshot.width,
                "height": snapshot.height,
                "thinking_visible": key.thinking_visible,
                "shown": key.another,
                "theme": self.theme,
                "now_ms": self.now_ms(),
                "active": key.active,
                "phase": key.phase,
                "step": key.step,
                "attempt": key.attempt,
                "cwd": snapshot.appearance.cwd,
                "branch": snapshot.appearance.branch,
                "provider": snapshot.appearance.provider,
                "model": snapshot.appearance.model,
                "queued_count": snapshot.queued_count,
                "draft_epoch": snapshot.draft_epoch,
                "effort": snapshot.appearance.effort.badge,
                "effort_requested": snapshot.appearance.effort.requested,
                "effort_effective": snapshot.appearance.effort.effective,
                "effort_next": snapshot.appearance.effort.next,
            });
            add_context(&mut arg, &snapshot.appearance);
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
                        let message =
                            format!("ui.status callback returned invalid data: {error:#}");
                        if let Some(new_warning) =
                            self.note_ui_error(loaded, owner.as_deref(), message)
                        {
                            warning = Some(new_warning);
                        }
                        self.status_output = Some(CachedStatusOutput::Lines(fallback_style_rows()));
                    }
                },
                Err(Fault::Cancelled) => {}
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
        let mut rows = core.live_startup_rows();
        let tool_rows = self.views.tool_live_rows_styled();
        core.set_above_composer_tool_rows(tool_rows.len());
        rows.extend(tool_rows);
        for view in self.views_in(Place::Above) {
            rows.extend(view.styled_rows.iter().cloned());
        }
        // Next to the composer, since it says where the text will go.
        match &self.shown_rows {
            Some((_, Some(drawn))) if core.shown().is_some() => rows.extend(drawn.clone()),
            _ => rows.extend(core.shown_row()),
        }
        // A blank row from a widget is an unpainted blank, the same row the
        // core draws for a gap, so it counts as one.
        for row in &mut rows {
            if row.spans.iter().all(|span| span.text.is_empty())
                && row.background.is_none()
                && row.padding == Default::default()
            {
                *row = StyledLine::default();
            }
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
        self.views.set_draft(&core.composer().expanded_draft());
        if let InputEvent::Pointer(pointer) = event {
            return Some(self.handle_pointer(core, &loaded, *pointer).await);
        }
        let stroke = KeyStroke::from_input_event(event)?;
        core.withdraw_quit(event);
        let queue_present = !core.pending_input().is_empty();
        let on_screen = self.frame.views.iter().filter(|view| !view.rows.is_empty());
        let visible_views: Vec<(String, String)> = on_screen
            .map(|view| (view.key.owner.clone(), view.key.view_id.clone()))
            .collect();
        self.views.set_action_state(ActionState {
            turn_active: core.active_turn().is_some(),
            draft_present: !core.composer().draft().is_empty(),
            queue_present,
            shown: core.shown().is_some(),
            visible_views: visible_views.clone(),
        });
        if self.views.view_focus().is_some() {
            return Some(self.route_view_key(core, &loaded, &stroke).await);
        }
        core.note_input(event);
        let draft_before = core.composer().draft().to_string();
        let recalls_before = core.composer().recall_count();
        let context = RouteContext {
            turn_active: core.active_turn().is_some() || core.shell_running(),
            queue_present,
            shown: core.shown().is_some(),
            visible_views,
            ..RouteContext::composer()
        };
        let outcome = core
            .composer_mut()
            .route_key(&loaded, &stroke, &context)
            .await;
        match outcome {
            // The editor dismissed the menu along with its edit, so the new
            // text must not bring it back.
            RouteOutcome::EditorHandled {
                menu_dismissed: true,
            } => Some(vec![core.render_live()]),
            RouteOutcome::EditorHandled { .. } | RouteOutcome::DefaultEdited => {
                // Refresh suggestions only when the text actually
                // changed: a key that only moves the cursor must not
                // reopen a closed menu. A recalled prompt is not being
                // typed: a menu over it would take the next Up.
                if core.composer().draft() != draft_before
                    && core.composer().recall_count() == recalls_before
                {
                    self.refresh_suggestions(core, &loaded).await;
                }
                Some(vec![core.render_live()])
            }
            // Standard menu controls (accept/dismiss/navigation)
            // never refresh, so dismissal is sticky. An accepted
            // directory asks for what is inside it.
            RouteOutcome::MenuHandled(_) => {
                if core.composer_mut().take_reopen() {
                    self.refresh_suggestions(core, &loaded).await;
                }
                Some(vec![core.render_live()])
            }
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
                        Some(self.after_action(core, &action, &result))
                    }
                    // The registration vanished between routing and
                    // invocation: fall back to the default behavior
                    // for the key rather than swallowing it.
                    ActionOutcome::Unhandled => None,
                    ActionOutcome::Failed { action, fault } => Some(core.notify_text(
                        NoticeLevel::Error,
                        format!("action {} failed: {fault:?}", action.action_name),
                    )),
                    ActionOutcome::Tie { actions, .. } => Some(
                        core.notify_text(NoticeLevel::Warning, tie_warning(&stroke.key, &actions)),
                    ),
                    ActionOutcome::TargetGone { .. } => Some(vec![core.render_live()]),
                }
            }
            RouteOutcome::ShortcutTie { resolution, .. } => {
                Some(core.notify_text(NoticeLevel::Warning, tie_text(&resolution, &stroke.key)))
            }
            // A composer context never yields focused-view input.
            RouteOutcome::FocusedViewInput => Some(vec![core.render_live()]),
            RouteOutcome::Unhandled => {
                // Tab with a closed menu opens plugin suggestions
                // (contributors/filters/ranker, plus command seed);
                // if none exist, the legacy completion path runs.
                if stroke.key == "tab" {
                    core.composer_mut().undismiss_menu();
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
                if stroke.key == TOGGLE_THINKING_KEY
                    && loaded
                        .action_registrations()
                        .iter()
                        .any(is_toggle_thinking_action)
                {
                    return Some(Vec::new());
                }
                if stroke.key == PROMPT_SEARCH_KEY
                    && loaded
                        .action_registrations()
                        .iter()
                        .any(is_prompt_search_action)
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
            ActionOutcome::Invoked { action, result } => {
                return self.after_action(core, &action, &result);
            }
            ActionOutcome::Tie { actions, .. } => {
                return core.notify_text(NoticeLevel::Warning, tie_warning(&stroke.key, &actions));
            }
            // A failed or vanished local action stops dispatch:
            // the key matched a binding, so it must not fall
            // through to a global binding with the same key.
            ActionOutcome::Failed { action, fault } => {
                return core.notify_text(
                    NoticeLevel::Error,
                    format!("action {} failed: {fault:?}", action.action_name),
                );
            }
            ActionOutcome::TargetGone { .. } => return vec![core.render_live()],
            ActionOutcome::Unhandled => {}
        }
        match self.views.invoke_global_for_key(loaded, &stroke.key).await {
            ActionOutcome::Invoked { action, result } => self.after_action(core, &action, &result),
            ActionOutcome::Tie { actions, .. } => {
                core.notify_text(NoticeLevel::Warning, tie_warning(&stroke.key, &actions))
            }
            ActionOutcome::Failed { action, fault } => core.notify_text(
                NoticeLevel::Error,
                format!("action {} failed: {fault:?}", action.action_name),
            ),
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

    /// After a successful action invocation, the draft and the focus it
    /// returned take effect. Beyond that, only a *global*
    /// action named `interrupt` also cancels the active turn
    /// (decision 0051 — the session accepts cancellation, Rust
    /// carries it out). A local plugin action that merely shares
    /// the name never cancels anything as a side effect.
    fn after_action(
        &mut self,
        core: &mut TerminalCore,
        action: &ViewActionRegistration,
        result: &serde_json::Value,
    ) -> Vec<Effect> {
        let name = format!("action {}", action.action_name);
        if let Some(effects) = self.apply_result(core, &action.owner, &name, result) {
            return effects;
        }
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
        if is_toggle_thinking_action(action) {
            return core.toggle_thinking();
        }
        if is_prompt_search_action(action) {
            return core.open_prompt_search();
        }
        // The user's action may have closed rows above the composer.
        core.release_composer_hold();
        vec![core.render_live()]
    }

    /// Tell a plugin which row of its `mote.ui.pick` list was chosen. What it
    /// returns takes effect as for an action.
    pub async fn finish_pick(&mut self, core: &mut TerminalCore) -> Vec<Effect> {
        let (Some(choice), Some(loaded)) = (core.take_pick_choice(), self.host.clone()) else {
            return Vec::new();
        };
        let PickChoice {
            owner,
            id,
            row,
            tab,
            query,
        } = choice;
        let name = format!("{owner}: mote.ui.pick");
        match loaded.choose_pick(&owner, id, row, tab, &query).await {
            Ok(result) => self
                .apply_result(core, &owner, &name, &result)
                .unwrap_or_else(|| vec![core.render_live()]),
            Err(fault) => core.notify_text(NoticeLevel::Error, format!("{name} failed: {fault:?}")),
        }
    }

    /// The draft, focus and submission a callback returned. Effects end what
    /// the caller does about it.
    fn apply_result(
        &mut self,
        core: &mut TerminalCore,
        owner: &str,
        name: &str,
        result: &serde_json::Value,
    ) -> Option<Vec<Effect>> {
        self.dirty = true;
        let warn = |core: &mut TerminalCore, message: String| {
            Some(core.notify_text(NoticeLevel::Warning, format!("{name}: {message}")))
        };
        let reply = match ActionReply::from_json(result) {
            Ok(reply) => reply,
            Err(error) => return warn(core, format!("{error:#}")),
        };
        // The focus comes first, as the one part that can still fail.
        match reply.focus.as_deref() {
            None => {}
            Some("composer") => self.views.set_focus_composer(),
            Some(view) => {
                // The callback may have registered the view just now.
                if let Some(loaded) = &self.host {
                    self.views.sync_registrations(&all_views(loaded));
                }
                if !self.views.set_focus_view(ViewKey::new(owner, view)) {
                    return warn(core, format!("no focusable view {view}"));
                }
            }
        }
        if let Some(text) = &reply.draft {
            core.composer_mut().replace_draft(text);
        }
        reply
            .submit
            .map(|follow_up| core.submit_composer(follow_up))
    }

    /// Redo the suggestions when a contributor's earlier answer has changed.
    pub async fn refresh_late_suggestions(&mut self, core: &mut TerminalCore) {
        let Some(loaded) = self.host.clone() else {
            return;
        };
        if !loaded.take_suggestion_refresh() {
            return;
        }
        let definitions = core.definitions().to_vec();
        let outcome = core
            .composer_mut()
            .refresh_late_suggestions(&loaded, Some(&definitions))
            .await;
        if let Some(outcome) = outcome {
            self.post_warnings(core, outcome.warnings);
            self.dirty = true;
        }
    }

    async fn refresh_suggestions(&mut self, core: &mut TerminalCore, loaded: &Loaded) {
        let definitions = core.definitions().to_vec();
        let outcome = core
            .composer_mut()
            .refresh_suggestions_for(loaded, Some(&definitions))
            .await;
        self.post_warnings(core, outcome.warnings);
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
        let below = self.below_rows(core).len();
        let below_start = (start + drawn_rows).saturating_sub(below + self.style_rows.len());
        let relative = start + relative;
        if (below_start..below_start + below).contains(&relative) {
            return self
                .press_view_row(core, loaded, Place::Below, relative - below_start)
                .await;
        }
        let composer_rows = core.composer_rows();
        let in_place = self
            .views_in(Place::InPlace)
            .find(|view| !view.rows.is_empty());
        if let Some(view) = in_place
            && relative < below_start
            && let Some(row) = (relative + composer_rows).checked_sub(below_start)
        {
            let after = match &view.input {
                Some(input) => input.after.min(view.rows.len()),
                None => view.rows.len(),
            };
            let field = composer_rows.saturating_sub(view.rows.len());
            if row >= after && row < after + field {
                self.views.set_focus_composer();
                return vec![core.render_live()];
            }
            let row = if row < after { row } else { row - field };
            return self.press_view_row(core, loaded, Place::InPlace, row).await;
        }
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
        let above = self.views_in(Place::Above);
        let view_rows: usize = above.map(|view| view.rows.len()).sum();
        let tool_rows = self.frame.rows.len().saturating_sub(view_rows);
        if above_relative < tool_rows {
            return vec![core.render_live()];
        }
        self.press_view_row(core, loaded, Place::Above, above_relative - tool_rows)
            .await
    }

    /// A press on this row of the views of one place.
    async fn press_view_row(
        &mut self,
        core: &mut TerminalCore,
        loaded: &Loaded,
        place: Place,
        mut row_in_views: usize,
    ) -> Vec<Effect> {
        for view in self.frame.views.clone() {
            if view.place() != place {
                continue;
            }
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
                ActionOutcome::Invoked { action, result } => {
                    self.after_action(core, &action, &result)
                }
                ActionOutcome::Failed { action, fault } => core.notify_text(
                    NoticeLevel::Error,
                    format!("action {} failed: {fault:?}", action.action_name),
                ),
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
        Span::new("⚠ ", Token::new(tokens::ERROR)),
        Span::new(
            "ui status unavailable — showing plain status",
            Token::new(tokens::TEXT_MUTED),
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
    #[test]
    fn phase_projection_formats_typed_phases_and_active_idle_as_working() {
        use super::phase_label;
        use crate::contracts::Phase;

        assert_eq!(phase_label(Phase::Idle, false), "idle");
        assert_eq!(phase_label(Phase::Idle, true), "working");
        assert_eq!(phase_label(Phase::Preparing, false), "preparing");
        assert_eq!(phase_label(Phase::Executing, false), "executing");
        assert_eq!(phase_label(Phase::Cancelling, false), "cancelling");
        assert_eq!(phase_label(Phase::Running, false), "running");
        assert_eq!(phase_label(Phase::Closing, false), "closing");
    }

    #[test]
    fn footer_clipping_keeps_joined_emoji_whole_and_sanitizes_controls() {
        use super::super::styled::{Alignment, StyledLine, Token};
        use super::{Span, clip_footer_line};

        let line = StyledLine::new(vec![
            Span::new("👩‍", Token::new("text.primary")),
            Span::new("💻x\u{1b}[31m", Token::new("accent")),
        ])
        .with_alignment(Alignment::Right);
        let clipped = clip_footer_line(line, 2);
        assert_eq!(clipped.plain_text(), "👩‍💻");
        assert_eq!(clipped.alignment, Alignment::Right);

        let clipped = clip_footer_line(StyledLine::new(vec![Span::plain("a\u{1b}[31mb")]), 2);
        assert_eq!(clipped.plain_text(), "ab");
        assert_eq!(super::super::styled::spans_width(&clipped.spans), 2);
    }

    #[test]
    fn footer_clipping_at_zero_and_one_width_keeps_right_status_bounded() {
        use super::{
            StatusDisplay, StatusField, StatusItem, StatusPresentation, render_status_frame,
        };

        let presentation = StatusPresentation {
            left: vec![StatusItem::new(StatusField::Cwd)],
            right: vec![StatusItem::new(StatusField::Model)],
            ..StatusPresentation::default()
        };
        let display = StatusDisplay {
            cwd: Some("👩‍💻working-directory".to_string()),
            model: Some("right-status".to_string()),
            ..StatusDisplay::default()
        };
        for (width, expected) in [(0, " "), (1, " "), (4, " rig")] {
            let rows = render_status_frame(&presentation, &display, width);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].plain_text(), expected);
        }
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
    fn footer_of_mote_ui_status_cuts_the_left_side_first_with_a_gutter() {
        use super::super::session_port::EffortDisplay;
        use super::{StatusDisplay, StatusPresentation, render_status_frame};
        // The footer `mote` registers: directory and branch on the
        // left, model, effort and context on the right.
        let footer = StatusPresentation::from_json(&serde_json::json!({
            "left": ["cwd", "branch"],
            "right": ["model", "effort", "context"],
        }))
        .unwrap();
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
        let wide = render_status_frame(&footer.clone(), &display, 80);
        assert_eq!(wide.len(), 1, "one footer row");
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

        let narrow = render_status_frame(&footer.clone(), &display, 30);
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

        let blank = render_status_frame(&footer.clone(), &StatusDisplay::default(), 80);
        assert!(blank.is_empty(), "nothing known, nothing drawn");
    }

    #[test]
    fn context_field_warns_as_it_fills() {
        use super::{StatusDisplay, StatusField, StatusItem, status_item_spans};
        let shown = |used: Option<u64>, unknown, item: &StatusItem| {
            let display = StatusDisplay {
                context_window: Some(100_000),
                context_used: used,
                context_unknown: unknown,
                ..StatusDisplay::default()
            };
            status_item_spans(item, &display)
                .first()
                .map(|span| (span.text.clone(), span.token.as_str().to_string()))
                .expect("shown")
        };
        let item = StatusItem::new(StatusField::Context);
        for (used, text, token) in [
            (0, "0% context", "text.muted"),
            (79_999, "79% context", "text.muted"),
            (80_000, "80% context", "warning"),
            (89_999, "89% context", "warning"),
            (90_000, "90% context · /compact", "error"),
            (130_000, "130% context · /compact", "error"),
        ] {
            assert_eq!(
                shown(Some(used), None, &item),
                (text.to_string(), token.to_string())
            );
        }
        assert_eq!(shown(None, None, &item).0, "100k window");
        assert_eq!(shown(None, Some("compacted"), &item).0, "context compacted");
        assert_eq!(shown(None, Some("uncounted"), &item).0, "context unknown");
        // A colour the look chose stays.
        let mut chosen = item.clone();
        chosen.token = super::SemanticToken::Accent;
        assert_eq!(shown(Some(95_000), None, &chosen).1, "accent");
        // Without a window there is a count and no share.
        let display = StatusDisplay {
            context_used: Some(12_500),
            ..StatusDisplay::default()
        };
        assert_eq!(status_item_spans(&item, &display)[0].text, "12.5k used");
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

    #[test]
    fn status_field_wire_names_round_trip_without_changing_default_order() {
        use super::{StatusField, StatusPresentation};

        for (name, field) in StatusField::NAMES {
            assert_eq!(field.as_str(), name);
            assert_eq!(StatusField::parse(name), Some(field));
        }
        assert_eq!(StatusField::parse("custom"), None);
        let default = StatusPresentation::default();
        assert_eq!(
            default
                .left
                .iter()
                .map(|item| item.field)
                .collect::<Vec<_>>(),
            [StatusField::Cwd, StatusField::Branch]
        );
        assert_eq!(
            default
                .right
                .iter()
                .map(|item| item.field)
                .collect::<Vec<_>>(),
            [
                StatusField::Provider,
                StatusField::Model,
                StatusField::Effort,
                StatusField::Context,
                StatusField::Elapsed,
                StatusField::Queued,
            ]
        );
    }
}
