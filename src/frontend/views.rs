//! Declarative extension views (Phase 6B, decisions 0020/0024/0025/
//! 0048/0049/0052).
//!
//! Rust owns registration order, layout (wrap/clip), focus, pointer
//! and shortcut routing, and the cache of each view's last output.
//! Luau owns widget state: on refresh it returns one declarative
//! description (the `tree` of a [`ViewSnapshot`]) and Rust snapshots,
//! lays out, clips and caches it. Render callbacks are invoked only
//! through the 6A host (`Loaded::refresh_view` / `invoke_action`),
//! always with **one table argument** (a JSON object):
//!
//! - render: `{width, height, theme, focused, owner, view, data}`
//!   where `data` is the caller-supplied per-view value (last frame's
//!   entry for the view in [`ViewFrameInput::data`], `{}` when absent).
//!   `height` is 0 when the caller imposed no row cap.
//! - action: `{key, owner, action, view, target_id, selected}` where
//!   `target_id`/`selected` are the *displayed* selection validated
//!   against the rows currently on screen (never a retargeted row),
//!   or `null` when there is none.
//!
//! Refresh rules (decision 0048): a view renders on first display,
//! when a host input changes (width, row cap, theme, focus, or its
//! `data`), or when it requests a refresh itself
//! (`mote.request_refresh`, drained via `Loaded` each frame).
//! Otherwise the cached rows are reused and the Luau callback is not
//! called — a spinner tick re-renders only the spinner. Retiring a
//! registration or a generation bump releases the cache.
//!
//! Trees are interpreted leniently so bundled and third-party views
//! can mix shapes (decision 0021): a string is one block of lines; an
//! array is a vertical stack; an object may carry `lines` /
//! `children` / `items` / `rows` / `content` containers, a
//! `text`/`label`/`title`/`heading` line (with an optional `status`
//! suffix), `type` hints (`heading`, `row`, `blank`, ...), a
//! `selected` key, an inherited `activate`/`action` name, and
//! per-node `id`/`key`/`target_id` identity. A node with identity
//! that produces rows becomes a pointer target on its first row.
//!
//! Real loop wiring is a later step: the loop owns a
//! [`ViewManager`], calls [`ViewManager::update`] once per frame with
//! the live `Loaded` and a [`ViewFrameInput`], splices
//! [`ViewFrame::rows`] into its live area, commits any rows returned
//! by the tool-group methods before the text that closed the group,
//! and routes keys through [`ViewManager::invoke_for_key`] (the
//! composer delegates resolution to `frontend::composer`
//! (`resolve_local_shortcut`/`resolve_global_shortcut`); this module
//! supplies the focus owner/view and invokes the selected
//! [`ViewActionRegistration`]).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value as JsonValue, json};

use super::composer::{
    ShortcutResolution, ViewFocus, resolve_global_shortcut, resolve_local_shortcut,
};
use super::render::{render_call, wrap_line};
use crate::contracts::{CallActivity, Fault};
use crate::extensions::host::Loaded;

pub use crate::contracts::{
    ActionScope, RefreshRequest, ViewActionRegistration, ViewRegistration, ViewSnapshot,
};

// ---------------------------------------------------------------------
// Identity and focus
// ---------------------------------------------------------------------

/// Stable identity of one registered view (decision 0024):
/// owner + view id. Reordering or content updates preserve it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ViewKey {
    pub owner: String,
    pub view_id: String,
}

impl ViewKey {
    pub fn new(owner: impl Into<String>, view_id: impl Into<String>) -> ViewKey {
        ViewKey {
            owner: owner.into(),
            view_id: view_id.into(),
        }
    }

    pub fn from_registration(registration: &ViewRegistration) -> ViewKey {
        ViewKey::new(registration.owner.clone(), registration.view_id.clone())
    }
}

impl std::fmt::Display for ViewKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.owner, self.view_id)
    }
}

/// Who receives direct input (decision 0052). The composer is the
/// fallback owner; a view focus names the owner+view for the
/// composer's shortcut routing; a component focus additionally names
/// the displayed target and its surviving parent chain.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FocusOwner {
    #[default]
    Composer,
    View(ViewKey),
    Component {
        view: ViewKey,
        target_id: String,
        parent_view: Option<ViewKey>,
        parent_target: Option<String>,
    },
}

impl FocusOwner {
    pub fn view_key(&self) -> Option<&ViewKey> {
        match self {
            FocusOwner::Composer => None,
            FocusOwner::View(key) => Some(key),
            FocusOwner::Component { view, .. } => Some(view),
        }
    }

    pub fn target_id(&self) -> Option<&str> {
        match self {
            FocusOwner::Component { target_id, .. } => Some(target_id),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------
// Frame input / output
// ---------------------------------------------------------------------

/// One frame's host inputs. Any change to a view's width, row cap,
/// theme, focus state or `data` invalidates only that view's cache.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewFrameInput {
    pub width: usize,
    /// Row cap per view; `None` = unbounded (inside the live area the
    /// loop may still drop older rows to fit the terminal height).
    pub max_height: Option<usize>,
    pub theme: String,
    /// Caller-supplied data per view, passed as the render table's
    /// `data` field. Missing views receive `{}`.
    pub data: BTreeMap<ViewKey, JsonValue>,
}

impl ViewFrameInput {
    pub fn new(width: usize) -> ViewFrameInput {
        ViewFrameInput {
            width: width.max(1),
            max_height: None,
            theme: String::new(),
            data: BTreeMap::new(),
        }
    }

    pub fn with_data(mut self, key: impl Into<ViewKey>, data: JsonValue) -> ViewFrameInput {
        self.data.insert(key.into(), data);
        self
    }
}

/// A clickable row of a displayed view, extracted from the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PointerTarget {
    pub view: ViewKey,
    pub target_id: String,
    /// Named action the row activates (`activate`/`action`), if any.
    pub action: Option<String>,
    /// Row index within the view's displayed (wrapped/clipped) rows.
    pub row: usize,
    pub label: String,
    /// Enclosing node identity, for focus fallback.
    pub parent_id: Option<String>,
}

/// One view's displayed output for a frame.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayedView {
    pub key: ViewKey,
    pub area: String,
    pub rows: Vec<String>,
    pub revision: Option<u64>,
    /// Displayed selection validated against the pointer targets
    /// actually on screen; `None` when the selected target is gone
    /// (never silently retargeted to a surviving row).
    pub selected_target: Option<String>,
    pub pointer_targets: Vec<PointerTarget>,
    pub focused: bool,
}

/// The result of one [`ViewManager::update`] frame: practical live
/// rows for the real frontend plus bookkeeping. `rows` is tool-group
/// live rows followed by each view's rows in layout order — splice
/// it into the live area above the composer. `committed_rows` is
/// always empty here: views never commit scrollback (that is the
/// tool group's job, via its close return values), so an unaffected
/// widget refresh redraws zero committed rows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ViewFrame {
    pub views: Vec<DisplayedView>,
    pub rows: Vec<String>,
    pub committed_rows: Vec<String>,
    /// Views whose Luau render callback ran this frame.
    pub rendered: Vec<ViewKey>,
    /// Views served unchanged from cache (zero callbacks).
    pub reused: Vec<ViewKey>,
    pub warnings: Vec<String>,
}

impl ViewFrame {
    pub fn view(&self, key: &ViewKey) -> Option<&DisplayedView> {
        self.views.iter().find(|view| view.key == *key)
    }

    pub fn rows_for_area(&self, area: &str) -> Vec<String> {
        self.views
            .iter()
            .filter(|view| view.area == area)
            .flat_map(|view| view.rows.iter().cloned())
            .collect()
    }

    pub fn pointer_targets(&self) -> Vec<PointerTarget> {
        self.views
            .iter()
            .flat_map(|view| view.pointer_targets.iter().cloned())
            .collect()
    }
}

// ---------------------------------------------------------------------
// Shortcut routing (decisions 0023/0052). Binding resolution (matching,
// priority, tie detection) is owned by `frontend::composer`
// (`resolve_local_shortcut` / `resolve_global_shortcut`); this module
// only supplies the focused view and invokes the resolved registration.
// ---------------------------------------------------------------------

/// Outcome of a shortcut/pointer/named-action dispatch.
#[derive(Clone, Debug, PartialEq)]
pub enum ActionOutcome {
    Invoked {
        action: ViewActionRegistration,
        result: JsonValue,
    },
    /// No binding matched; the caller applies its next stage
    /// (direct input, global, or default behavior).
    Unhandled,
    /// A tie at the offered stage: warn, invoke nothing, and do not
    /// fall through to a later stage (decisions 0023/0052).
    Tie {
        stage: ActionScope,
        actions: Vec<ViewActionRegistration>,
    },
    /// The displayed target is gone; nothing was invoked and no
    /// other row was substituted.
    TargetGone { view: ViewKey, target_id: String },
    Failed {
        action: ViewActionRegistration,
        fault: Fault,
    },
}

// ---------------------------------------------------------------------
// Live tool groups (decision 0020)
// ---------------------------------------------------------------------

/// One inspectable call inside a [`ToolGroup`].
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCallSnapshot {
    pub call: CallActivity,
    /// Child activities (`parent == call.id`) plus compact outcome
    /// children not represented as activities.
    pub children: Vec<CallActivity>,
    pub child_records: Vec<crate::contracts::ChildCallRecord>,
}

/// One live or closed group of adjacent top-level calls.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolGroup {
    pub calls: Vec<ToolCallSnapshot>,
    pub closed: bool,
}

impl ToolGroup {
    pub fn top_level(&self) -> Vec<&CallActivity> {
        self.calls.iter().map(|call| &call.call).collect()
    }

    /// Wrapped lines for this group at `width` (header when grouped).
    pub fn rows(&self, width: usize) -> Vec<String> {
        let width = width.max(1);
        let mut logical: Vec<String> = Vec::new();
        if self.calls.len() > 1 {
            logical.push(format!("⚙ {} tool calls", self.calls.len()));
        }
        for entry in &self.calls {
            logical.push(render_call(&entry.call));
            let activity_ids: BTreeSet<&str> = entry
                .children
                .iter()
                .map(|child| child.id.as_str())
                .collect();
            for child in &entry.children {
                logical.push(format!("  {}", render_call(child)));
            }
            if let Some(outcome) = &entry.call.outcome {
                for record in &outcome.children {
                    if !activity_ids.contains(record.id.as_str()) {
                        logical.push(format!(
                            "  ↳ {} · {} · {:?}",
                            record.id, record.name, record.status
                        ));
                    }
                }
            }
        }
        logical
            .iter()
            .flat_map(|line| wrap_line(line, width))
            .collect()
    }
}

struct OpenGroup {
    /// Every activity in arrival order, children included.
    calls: Vec<CallActivity>,
}

impl OpenGroup {
    fn upsert(&mut self, call: CallActivity) {
        if let Some(existing) = self.calls.iter_mut().find(|c| c.id == call.id) {
            *existing = call;
        } else {
            self.calls.push(call);
        }
    }

    fn snapshot(&self, closed: bool) -> ToolGroup {
        let top: Vec<&CallActivity> = self.calls.iter().filter(|c| c.parent.is_none()).collect();
        let calls = top
            .iter()
            .map(|call| {
                let children: Vec<CallActivity> = self
                    .calls
                    .iter()
                    .filter(|c| c.parent.as_deref() == Some(call.id.as_str()))
                    .cloned()
                    .collect();
                let child_records = call
                    .outcome
                    .as_ref()
                    .map(|outcome| outcome.children.clone())
                    .unwrap_or_default();
                ToolCallSnapshot {
                    call: (*call).clone(),
                    children,
                    child_records,
                }
            })
            .collect();
        ToolGroup { calls, closed }
    }

    fn rows(&self, width: usize) -> Vec<String> {
        self.snapshot(false).rows(width)
    }
}

/// Groups consecutive top-level tool calls within a turn. A response
/// ending or a tool finishing does not close the group; visible
/// assistant text, a separately presented call, or turn end does —
/// and the close returns the summary rows to commit **once**, in
/// order, before that text (decisions 0020/0047).
#[derive(Default)]
pub struct ToolGroupTracker {
    width: usize,
    open: Option<OpenGroup>,
    closed: Vec<OpenGroup>,
}

impl ToolGroupTracker {
    pub fn new(width: usize) -> ToolGroupTracker {
        ToolGroupTracker {
            width: width.max(1),
            open: None,
            closed: Vec::new(),
        }
    }

    pub fn set_width(&mut self, width: usize) {
        self.width = width.max(1);
    }

    /// Record one call activity. Returns rows committed by closing
    /// the previous group (empty unless this call is presented
    /// separately — use [`Self::on_separate_call`] for that).
    pub fn on_call(&mut self, call: CallActivity) -> Vec<String> {
        self.open
            .get_or_insert_with(|| OpenGroup { calls: Vec::new() })
            .upsert(call);
        Vec::new()
    }

    /// A call the extension presents separately: closes the open
    /// group first (returned rows commit before this call's rows).
    pub fn on_separate_call(&mut self, call: CallActivity) -> Vec<String> {
        let committed = self.close_open();
        let _ = self.on_call(call);
        committed
    }

    /// Visible assistant text closes the group before the text is
    /// shown; returns the rows to commit first. Blank text is not
    /// visible and does not close.
    pub fn on_assistant_text(&mut self, text: &str) -> Vec<String> {
        if text.trim().is_empty() {
            return Vec::new();
        }
        self.close_open()
    }

    pub fn on_turn_end(&mut self) -> Vec<String> {
        self.close_open()
    }

    fn close_open(&mut self) -> Vec<String> {
        match self.open.take() {
            Some(group) if !group.calls.is_empty() => {
                let rows = group.rows(self.width);
                self.closed.push(group);
                rows
            }
            _ => Vec::new(),
        }
    }

    pub fn live_rows(&self) -> Vec<String> {
        self.open
            .as_ref()
            .map(|group| group.rows(self.width))
            .unwrap_or_default()
    }

    /// All groups (closed first, then the open one) with inspectable
    /// calls and children.
    pub fn groups(&self) -> Vec<ToolGroup> {
        let mut groups: Vec<ToolGroup> = self
            .closed
            .iter()
            .map(|group| group.snapshot(true))
            .collect();
        if let Some(open) = &self.open {
            groups.push(open.snapshot(false));
        }
        groups
    }

    pub fn call_rows(&self, width: usize, call_id: &str) -> Option<Vec<String>> {
        for group in self.groups() {
            for entry in &group.calls {
                if entry.call.id == call_id {
                    let mut rows = wrap_line(&render_call(&entry.call), width.max(1));
                    for child in &entry.children {
                        rows.extend(wrap_line(
                            &format!("  {}", render_call(child)),
                            width.max(1),
                        ));
                    }
                    return Some(rows);
                }
                if entry.children.iter().any(|child| child.id == call_id) {
                    let child = entry.children.iter().find(|c| c.id == call_id).unwrap();
                    return Some(wrap_line(&render_call(child), width.max(1)));
                }
            }
        }
        None
    }
}

// ---------------------------------------------------------------------
// Tree interpretation
// ---------------------------------------------------------------------

#[derive(Clone)]
struct RawTarget {
    target_id: String,
    action: Option<String>,
    label: String,
    parent_id: Option<String>,
}

struct LogicalLine {
    text: String,
    targets: Vec<RawTarget>,
}

#[derive(Default)]
struct Interpreted {
    lines: Vec<LogicalLine>,
    selected: Option<String>,
}

fn object_str<'a>(
    object: &'a serde_json::Map<String, JsonValue>,
    keys: &[&str],
) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| object.get(*key).and_then(JsonValue::as_str))
}

fn action_name(value: &JsonValue) -> Option<String> {
    match value {
        JsonValue::String(text) => Some(text.clone()),
        JsonValue::Object(object) => {
            object_str(object, &["name", "action", "id"]).map(str::to_string)
        }
        _ => None,
    }
}

fn interpret(tree: &JsonValue) -> Interpreted {
    let mut out = Interpreted::default();
    walk(tree, None, None, &mut out);
    out
}

fn walk(
    value: &JsonValue,
    inherited_action: Option<String>,
    parent_id: Option<&str>,
    out: &mut Interpreted,
) {
    match value {
        JsonValue::Null | JsonValue::Bool(_) => {}
        JsonValue::Number(number) => out.lines.push(LogicalLine {
            text: number.to_string(),
            targets: Vec::new(),
        }),
        JsonValue::String(text) => {
            for line in text.split('\n') {
                out.lines.push(LogicalLine {
                    text: line.to_string(),
                    targets: Vec::new(),
                });
            }
        }
        JsonValue::Array(items) => {
            for item in items {
                walk(item, inherited_action.clone(), parent_id, out);
            }
        }
        JsonValue::Object(object) => {
            if out.selected.is_none() {
                out.selected = object_str(
                    object,
                    &["selected", "selected_key", "selected_id", "selected_target"],
                )
                .map(str::to_string);
            }
            let own_id = object_str(object, &["target_id", "key", "id"]).map(str::to_string);
            let own_action = ["action", "activate", "on_activate", "onActivate"]
                .iter()
                .find_map(|key| object.get(*key).and_then(action_name));
            let action_ctx = own_action.clone().or_else(|| inherited_action.clone());
            let child_parent = own_id.as_deref().or(parent_id);
            let kind = object_str(object, &["type", "kind"]).unwrap_or_default();
            let start = out.lines.len();

            if kind == "blank" || kind == "spacer" {
                out.lines.push(LogicalLine {
                    text: String::new(),
                    targets: Vec::new(),
                });
            }
            if let Some(label) = object_str(object, &["text", "label", "title", "heading"]) {
                let mut line = label.to_string();
                if let Some(status) = object_str(object, &["status"]) {
                    if !line.contains(status) {
                        line.push_str("  ");
                        line.push_str(status);
                    }
                }
                for part in label.split('\n') {
                    out.lines.push(LogicalLine {
                        text: if part == label {
                            line.clone()
                        } else {
                            part.to_string()
                        },
                        targets: Vec::new(),
                    });
                }
            }
            for container in ["lines", "children", "items", "rows", "content"] {
                match object.get(container) {
                    Some(JsonValue::Array(items)) => {
                        for item in items {
                            walk(item, action_ctx.clone(), child_parent, out);
                        }
                    }
                    Some(other) if container == "content" => {
                        walk(other, action_ctx.clone(), child_parent, out);
                    }
                    _ => {}
                }
            }
            if out.lines.len() == start {
                if let Some(field_value) = object.get("value") {
                    let text = match field_value {
                        JsonValue::String(text) => Some(text.clone()),
                        JsonValue::Number(number) => Some(number.to_string()),
                        _ => None,
                    };
                    if let Some(text) = text {
                        out.lines.push(LogicalLine {
                            text,
                            targets: Vec::new(),
                        });
                    }
                }
            }
            if let Some(id) = own_id {
                if out.lines.len() > start {
                    let label = out.lines[start].text.clone();
                    out.lines[start].targets.push(RawTarget {
                        target_id: id,
                        action: own_action.or(action_ctx),
                        label,
                        parent_id: parent_id.map(str::to_string),
                    });
                }
            }
        }
    }
}

/// Wrap + clip interpreted lines into displayed rows and targets.
fn lay_out(
    key: &ViewKey,
    interpreted: Interpreted,
    width: usize,
    max_height: Option<usize>,
) -> (Vec<String>, Vec<PointerTarget>, Option<String>) {
    let width = width.max(1);
    let mut rows: Vec<String> = Vec::new();
    let mut targets: Vec<PointerTarget> = Vec::new();
    for line in &interpreted.lines {
        let row = rows.len();
        for (index, wrapped) in wrap_line(&line.text, width).into_iter().enumerate() {
            if let Some(cap) = max_height {
                if rows.len() >= cap {
                    break;
                }
            }
            if index == 0 {
                for target in &line.targets {
                    targets.push(PointerTarget {
                        view: key.clone(),
                        target_id: target.target_id.clone(),
                        action: target.action.clone(),
                        row,
                        label: target.label.clone(),
                        parent_id: target.parent_id.clone(),
                    });
                }
            }
            rows.push(wrapped);
        }
        if max_height.is_some_and(|cap| rows.len() >= cap) {
            break;
        }
    }
    let selected = interpreted
        .selected
        .filter(|selected| targets.iter().any(|t| &t.target_id == selected));
    (rows, targets, selected)
}

// ---------------------------------------------------------------------
// The manager
// ---------------------------------------------------------------------

#[derive(Clone, PartialEq)]
struct CacheKey {
    generation: crate::contracts::Generation,
    width: usize,
    max_height: Option<usize>,
    theme: String,
    focused: bool,
    data: JsonValue,
}

struct CacheEntry {
    key: CacheKey,
    snapshot: ViewSnapshot,
    rows: Vec<String>,
    targets: Vec<PointerTarget>,
    selected: Option<String>,
}

/// Owns extension-view registrations (in layout order), cached
/// output, focus, and the live tool group. See module docs for the
/// frame contract the (later) loop wiring drives.
#[derive(Default)]
pub struct ViewManager {
    registrations: BTreeMap<ViewKey, ViewRegistration>,
    order: Vec<ViewKey>,
    cache: BTreeMap<ViewKey, CacheEntry>,
    displayed: BTreeMap<ViewKey, DisplayedView>,
    focus: FocusOwner,
    tools: ToolGroupTracker,
}

impl ViewManager {
    pub fn new() -> ViewManager {
        ViewManager {
            tools: ToolGroupTracker::new(80),
            ..ViewManager::default()
        }
    }

    // -- registrations / ordering -------------------------------------

    /// Reconcile with the host's live registrations (call after every
    /// load/reload, or let [`Self::update`] do it): survivors keep
    /// their cached output and position, new views append in
    /// registration order, retired views release their cache.
    /// Returns the retired keys. Focus on a retired view falls back
    /// to its surviving parent, else the composer.
    pub fn sync_registrations(&mut self, registrations: &[ViewRegistration]) -> Vec<ViewKey> {
        let incoming: BTreeMap<ViewKey, ViewRegistration> = registrations
            .iter()
            .map(|r| (ViewKey::from_registration(r), r.clone()))
            .collect();
        let retired: Vec<ViewKey> = self
            .order
            .iter()
            .filter(|key| !incoming.contains_key(*key))
            .cloned()
            .collect();
        for key in &retired {
            self.cache.remove(key);
            self.displayed.remove(key);
        }
        self.order.retain(|key| incoming.contains_key(key));
        for registration in registrations {
            let key = ViewKey::from_registration(registration);
            if !self.order.contains(&key) {
                self.order.push(key);
            }
        }
        self.registrations = incoming;
        if !retired.is_empty() {
            self.repair_focus_after_retire(&retired);
        }
        retired
    }

    fn repair_focus_after_retire(&mut self, retired: &[ViewKey]) {
        let surviving = |registrations: &BTreeMap<ViewKey, ViewRegistration>, key: &ViewKey| {
            registrations.contains_key(key)
        };
        self.focus = match self.focus.clone() {
            FocusOwner::Composer => FocusOwner::Composer,
            FocusOwner::View(key) if retired.contains(&key) => FocusOwner::Composer,
            FocusOwner::Component {
                view,
                parent_view,
                parent_target,
                ..
            } if retired.contains(&view) => match (&parent_view, &parent_target) {
                (Some(parent), Some(target)) if surviving(&self.registrations, parent) => {
                    FocusOwner::Component {
                        view: parent.clone(),
                        target_id: target.clone(),
                        parent_view: None,
                        parent_target: None,
                    }
                }
                (Some(parent), _) if surviving(&self.registrations, parent) => {
                    FocusOwner::View(parent.clone())
                }
                _ => FocusOwner::Composer,
            },
            other => other,
        };
    }

    /// Release every cached view (reload with a fresh `Loaded`:
    /// its generation counter restarts, so the loop must call this
    /// rather than trusting cache keys across VM instances. A
    /// generation bump within one `Loaded` invalidates by itself.)
    pub fn invalidate_all(&mut self) {
        self.cache.clear();
        self.displayed.clear();
    }

    /// Layout-extension ordering (decision 0024): the named views of
    /// `area` come first in the given order; unknown keys are ignored
    /// and the rest keep their relative order. Identity and cache are
    /// preserved — reordering alone renders nothing.
    pub fn reorder(&mut self, area: &str, desired: &[ViewKey]) {
        let in_area: BTreeSet<ViewKey> = self
            .order
            .iter()
            .filter(|key| self.registrations.get(*key).is_some_and(|r| r.area == area))
            .cloned()
            .collect();
        if in_area.is_empty() {
            return;
        }
        let first = self
            .order
            .iter()
            .position(|key| in_area.contains(key))
            .unwrap();
        let mut block: Vec<ViewKey> = desired
            .iter()
            .filter(|key| in_area.contains(*key))
            .cloned()
            .collect();
        block.dedup();
        for key in self.order.iter().filter(|key| in_area.contains(*key)) {
            if !block.contains(key) {
                block.push(key.clone());
            }
        }
        self.order.retain(|key| !in_area.contains(key));
        for (offset, key) in block.into_iter().enumerate() {
            self.order.insert(first + offset, key);
        }
    }

    pub fn registrations(&self) -> Vec<ViewRegistration> {
        self.order
            .iter()
            .filter_map(|key| self.registrations.get(key).cloned())
            .collect()
    }

    pub fn view_keys(&self) -> Vec<ViewKey> {
        self.order.clone()
    }

    // -- focus ---------------------------------------------------------

    pub fn focus(&self) -> &FocusOwner {
        &self.focus
    }

    /// The focused view's key (the composer's routing input), if a
    /// view/component — not the composer — has focus.
    pub fn focused_view(&self) -> Option<ViewKey> {
        self.focus.view_key().cloned()
    }

    pub fn focus_target_id(&self) -> Option<&str> {
        self.focus.target_id()
    }

    pub fn set_focus_composer(&mut self) {
        self.focus = FocusOwner::Composer;
    }

    /// Focus a registered focusable view. Returns false (focus
    /// unchanged) for unknown or non-focusable views.
    pub fn set_focus_view(&mut self, key: ViewKey) -> bool {
        match self.registrations.get(&key) {
            Some(registration) if registration.focusable => {
                self.focus = FocusOwner::View(key);
                true
            }
            _ => false,
        }
    }

    /// Focus one displayed component target inside a view, with an
    /// optional surviving parent for fallback. The target is
    /// re-validated after every render; a vanished target falls back
    /// parent-target → parent view → own view → composer.
    pub fn set_focus_component(
        &mut self,
        view: ViewKey,
        target_id: impl Into<String>,
        parent_view: Option<ViewKey>,
        parent_target: Option<String>,
    ) -> bool {
        if !self.registrations.contains_key(&view) {
            return false;
        }
        self.focus = FocusOwner::Component {
            view,
            target_id: target_id.into(),
            parent_view,
            parent_target,
        };
        true
    }

    fn repair_focus_after_render(&mut self) {
        let FocusOwner::Component {
            view,
            parent_view,
            parent_target,
            ..
        } = self.focus.clone()
        else {
            return;
        };
        let present =
            |key: &ViewKey, target: &str, displayed: &BTreeMap<ViewKey, DisplayedView>| {
                displayed
                    .get(key)
                    .is_some_and(|v| v.pointer_targets.iter().any(|t| t.target_id == target))
            };
        let target_id = self.focus.target_id().unwrap_or_default().to_string();
        if present(&view, &target_id, &self.displayed) {
            return;
        }
        if !self.displayed.contains_key(&view) && !self.cache.contains_key(&view) {
            // View never rendered / retired: sync already repaired.
            return;
        }
        self.focus = match (&parent_view, &parent_target) {
            (Some(parent), Some(target)) if present(parent, target, &self.displayed) => {
                FocusOwner::Component {
                    view: parent.clone(),
                    target_id: target.clone(),
                    parent_view: None,
                    parent_target: None,
                }
            }
            (Some(parent), _) if self.registrations.contains_key(parent) => {
                FocusOwner::View(parent.clone())
            }
            _ if self.registrations.contains_key(&view) => FocusOwner::View(view),
            _ => FocusOwner::Composer,
        };
    }

    // -- frame update ---------------------------------------------------

    /// Render one frame. Drains the host's coalesced refresh
    /// requests, reuses cache for unaffected views (zero callbacks),
    /// and returns live rows for the real frontend.
    pub async fn update(&mut self, loaded: &Loaded, input: &ViewFrameInput) -> ViewFrame {
        self.tools.set_width(input.width);
        self.sync_registrations(&loaded.view_registrations());
        let forced: BTreeSet<ViewKey> = loaded
            .drain_refresh_requests()
            .iter()
            .map(|req| ViewKey::new(req.owner.clone(), req.view_id.clone()))
            .collect();
        let generation = loaded.host.generation();

        let mut frame = ViewFrame::default();
        let mut new_displayed: BTreeMap<ViewKey, DisplayedView> = BTreeMap::new();
        for key in self.order.clone() {
            let registration = self.registrations.get(&key).unwrap().clone();
            let focused = self.focus.view_key() == Some(&key);
            let data = input.data.get(&key).cloned().unwrap_or_else(|| json!({}));
            let cache_key = CacheKey {
                generation,
                width: input.width.max(1),
                max_height: input.max_height,
                theme: input.theme.clone(),
                focused,
                data: data.clone(),
            };
            let cached = self.cache.get(&key);
            let reuse =
                cached.is_some_and(|entry| entry.key == cache_key) && !forced.contains(&key);
            let (rows, targets, selected, revision) = if reuse {
                let entry = self.cache.get(&key).unwrap();
                frame.reused.push(key.clone());
                (
                    entry.rows.clone(),
                    entry.targets.clone(),
                    entry.selected.clone(),
                    Some(entry.snapshot.revision),
                )
            } else {
                let arg = json!({
                    "width": input.width.max(1),
                    "height": input.max_height.unwrap_or(0),
                    "theme": input.theme,
                    "focused": focused,
                    "owner": key.owner,
                    "view": key.view_id,
                    "data": data,
                });
                match loaded
                    .refresh_view(&key.owner, &key.view_id, vec![arg], None)
                    .await
                {
                    Ok(snapshot) => {
                        frame.rendered.push(key.clone());
                        let interpreted = interpret(&snapshot.tree);
                        let (rows, targets, selected) =
                            lay_out(&key, interpreted, input.width.max(1), input.max_height);
                        self.cache.insert(
                            key.clone(),
                            CacheEntry {
                                key: cache_key,
                                snapshot: snapshot.clone(),
                                rows: rows.clone(),
                                targets: targets.clone(),
                                selected: selected.clone(),
                            },
                        );
                        (rows, targets, selected, Some(snapshot.revision))
                    }
                    Err(fault) => {
                        frame
                            .warnings
                            .push(format!("view {key} failed to render: {fault:?}"));
                        match self.cache.get(&key) {
                            Some(entry) if !matches!(fault, Fault::Invalid(_)) => {
                                frame.reused.push(key.clone());
                                (
                                    entry.rows.clone(),
                                    entry.targets.clone(),
                                    entry.selected.clone(),
                                    Some(entry.snapshot.revision),
                                )
                            }
                            _ => {
                                self.cache.remove(&key);
                                (Vec::new(), Vec::new(), None, None)
                            }
                        }
                    }
                }
            };
            // Pointers carry their view; cached targets already do.
            let targets: Vec<PointerTarget> = targets
                .into_iter()
                .map(|mut target| {
                    target.view = key.clone();
                    target
                })
                .collect();
            let displayed = DisplayedView {
                key: key.clone(),
                area: registration.area.clone(),
                rows,
                revision,
                selected_target: selected,
                pointer_targets: targets,
                focused,
            };
            frame.rows.extend(displayed.rows.iter().cloned());
            frame.views.push(displayed.clone());
            new_displayed.insert(key, displayed);
        }
        self.displayed = new_displayed;
        self.repair_focus_after_render();

        // Tool-group live rows precede the widgets (where the core
        // puts calls) in the flattened live area.
        let mut rows = self.tools.live_rows();
        rows.extend(frame.rows.iter().cloned());
        frame.rows = rows;
        frame
    }

    // -- actions ----------------------------------------------------------

    fn displayed_arg(&self, key: &ViewKey, action_name: &str, key_text: Option<&str>) -> JsonValue {
        // Validate against the rows displayed by the LAST completed
        // frame. If a refresh changed (or removed) the selection,
        // `selected_target` already reflects the new display; a
        // stale component-focus target no longer displayed is dropped
        // to the validated selection (or null), never passed through
        // and never retargeted to another row.
        let displayed = self.displayed.get(key);
        let still_displayed = |target_id: &str| {
            displayed.is_some_and(|view| {
                view.pointer_targets
                    .iter()
                    .any(|target| target.target_id == target_id)
            })
        };
        let selected = displayed
            .and_then(|view| view.selected_target.clone())
            .filter(|selected| still_displayed(selected));
        let target_id = match &self.focus {
            FocusOwner::Component {
                view, target_id, ..
            } if view == key && still_displayed(target_id) => Some(target_id.clone()),
            _ => selected.clone(),
        };
        json!({
            "key": key_text,
            "owner": key.owner,
            "action": action_name,
            "view": key.view_id,
            "target_id": target_id,
            "selected": selected,
        })
    }

    async fn invoke_registration(
        &self,
        loaded: &Loaded,
        action: &ViewActionRegistration,
        arg: JsonValue,
    ) -> ActionOutcome {
        match loaded
            .invoke_action(&action.owner, &action.action_name, vec![arg], None)
            .await
        {
            Ok(result) => ActionOutcome::Invoked {
                action: action.clone(),
                result,
            },
            Err(fault) => ActionOutcome::Failed {
                action: action.clone(),
                fault,
            },
        }
    }

    /// Invoke one named action by owner+name, passing the displayed
    /// selection of its view (validated at invoke time by the host's
    /// live registration check, and by the displayed rows here).
    pub async fn invoke_named_action(
        &self,
        loaded: &Loaded,
        owner: &str,
        action_name: &str,
    ) -> ActionOutcome {
        let Some(action) = loaded
            .action_registrations()
            .into_iter()
            .find(|a| a.owner == owner && a.action_name == action_name)
        else {
            return ActionOutcome::Unhandled;
        };
        let arg = match &action.view_id {
            Some(view_id) => {
                let key = ViewKey::new(owner, view_id.clone());
                self.displayed_arg(&key, action_name, None)
            }
            None => {
                json!({"owner": owner, "action": action_name, "target_id": null, "selected": null})
            }
        };
        self.invoke_registration(loaded, &action, arg).await
    }

    /// Invoke the action bound to a displayed pointer target (a
    /// click). The target is re-validated against the rows currently
    /// displayed: a stale target invokes nothing.
    pub async fn invoke_pointer_target(
        &self,
        loaded: &Loaded,
        target: &PointerTarget,
    ) -> ActionOutcome {
        let Some(displayed) = self.displayed.get(&target.view) else {
            return ActionOutcome::TargetGone {
                view: target.view.clone(),
                target_id: target.target_id.clone(),
            };
        };
        // Stable displayed identity is the target id (row and label
        // may move/change across refreshes; identity may not). A
        // target whose id is absent from the displayed rows is gone:
        // invoke nothing, and never fall back to another row (the
        // first displayed target or the current selection).
        let Some(current) = displayed
            .pointer_targets
            .iter()
            .find(|displayed_target| displayed_target.target_id == target.target_id)
            .filter(|displayed_target| {
                target
                    .action
                    .as_ref()
                    .is_none_or(|action| displayed_target.action.as_ref() == Some(action))
            })
        else {
            return ActionOutcome::TargetGone {
                view: target.view.clone(),
                target_id: target.target_id.clone(),
            };
        };
        let Some(action_name) = current.action.clone().or_else(|| target.action.clone()) else {
            return ActionOutcome::Unhandled;
        };
        let Some(action) = loaded
            .action_registrations()
            .into_iter()
            .find(|a| a.owner == target.view.owner && a.action_name == action_name)
        else {
            return ActionOutcome::Unhandled;
        };
        let mut arg = self.displayed_arg(&target.view, &action_name, None);
        // The clicked target, not whatever is selected, is the arg.
        arg["target_id"] = json!(current.target_id);
        self.invoke_registration(loaded, &action, arg).await
    }

    /// The pointer target displayed at (`view`, `row`), for mouse
    /// routing in the loop.
    pub fn pointer_target_at(&self, view: &ViewKey, row: usize) -> Option<PointerTarget> {
        self.displayed
            .get(view)?
            .pointer_targets
            .iter()
            .find(|target| target.row == row)
            .cloned()
    }

    pub fn displayed_targets(&self, view: &ViewKey) -> Vec<PointerTarget> {
        self.displayed
            .get(view)
            .map(|view| view.pointer_targets.clone())
            .unwrap_or_default()
    }

    pub fn displayed_selected(&self, view: &ViewKey) -> Option<String> {
        self.displayed
            .get(view)
            .and_then(|view| view.selected_target.clone())
    }

    /// The focused view in the composer's identity terms, for
    /// `composer::resolve_shortcut` / its `RouteContext`. `None`
    /// when the composer itself has focus.
    pub fn view_focus(&self) -> Option<ViewFocus> {
        self.focused_view()
            .map(|key| ViewFocus::new(key.owner, key.view_id))
    }

    /// Local-shortcut stage (decision 0052 stage 1): delegate
    /// matching/priority/tie detection to the composer, invoke the
    /// resolved registration with the displayed target. Returns
    /// `Unhandled` on a miss so the caller can offer focused direct
    /// input next; a tie stops dispatch (no fall-through).
    pub async fn invoke_for_key(&self, loaded: &Loaded, key: &str) -> ActionOutcome {
        let Some(focus_view) = self.focused_view() else {
            return ActionOutcome::Unhandled;
        };
        let actions = loaded.action_registrations();
        let focused = ViewFocus::new(focus_view.owner.clone(), focus_view.view_id.clone());
        match resolve_local_shortcut(&actions, key, &focused) {
            ShortcutResolution::Action(action) => {
                let arg = self.displayed_arg(&focus_view, &action.action_name, Some(key));
                self.invoke_registration(loaded, &action, arg).await
            }
            ShortcutResolution::Tie { candidates, .. } => ActionOutcome::Tie {
                stage: ActionScope::Local,
                actions: candidates,
            },
            ShortcutResolution::Miss => ActionOutcome::Unhandled,
        }
    }

    /// Global-shortcut stage (decision 0052 stage 3), after the
    /// caller's focused-direct-input stage has deferred. Delegates
    /// resolution to the composer.
    pub async fn invoke_global_for_key(&self, loaded: &Loaded, key: &str) -> ActionOutcome {
        let actions = loaded.action_registrations();
        match resolve_global_shortcut(&actions, key) {
            ShortcutResolution::Action(action) => {
                let arg = match &action.view_id {
                    Some(view_id) => {
                        let view = ViewKey::new(action.owner.clone(), view_id.clone());
                        self.displayed_arg(&view, &action.action_name, Some(key))
                    }
                    None => json!({
                        "key": key, "owner": action.owner, "action": action.action_name,
                        "target_id": null, "selected": null,
                    }),
                };
                self.invoke_registration(loaded, &action, arg).await
            }
            ShortcutResolution::Tie { candidates, .. } => ActionOutcome::Tie {
                stage: ActionScope::Global,
                actions: candidates,
            },
            ShortcutResolution::Miss => ActionOutcome::Unhandled,
        }
    }

    // -- tool groups (proxied; see ToolGroupTracker) -------------------

    pub fn tool_tracker(&self) -> &ToolGroupTracker {
        &self.tools
    }

    pub fn tool_tracker_mut(&mut self) -> &mut ToolGroupTracker {
        &mut self.tools
    }

    /// Record a call; returns any rows committed by closing the
    /// previous group (none for ordinary adjacent calls).
    pub fn on_tool_call(&mut self, call: CallActivity) -> Vec<String> {
        self.tools.on_call(call)
    }

    pub fn on_tool_call_separate(&mut self, call: CallActivity) -> Vec<String> {
        self.tools.on_separate_call(call)
    }

    /// Visible assistant text: commit the returned group rows
    /// before showing the text.
    pub fn on_assistant_text(&mut self, text: &str) -> Vec<String> {
        self.tools.on_assistant_text(text)
    }

    pub fn on_turn_end(&mut self) -> Vec<String> {
        self.tools.on_turn_end()
    }

    pub fn tool_live_rows(&self) -> Vec<String> {
        self.tools.live_rows()
    }

    pub fn tool_groups(&self) -> Vec<ToolGroup> {
        self.tools.groups()
    }
}

// Keep the host's refresh DTO reachable from this module's docs.
#[allow(dead_code)]
fn _refresh_request_shape(req: &RefreshRequest) -> (String, String) {
    (req.owner.clone(), req.view_id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{CallState, Outcome, Status};
    use crate::extensions::host::load;

    fn key(owner: &str, view: &str) -> ViewKey {
        ViewKey::new(owner, view)
    }

    fn input(width: usize) -> ViewFrameInput {
        ViewFrameInput::new(width)
    }

    const TWO_WIDGETS: &str = r#"return { setup = function()
        local chart_renders, spin_renders = 0, 0
        mote.register_view({ id = "chart", area = "main", focusable = true,
            render = function(arg)
                chart_renders = chart_renders + 1
                local d = arg.data or {}
                return { lines = { "chart#" .. chart_renders .. " v=" .. tostring(d.value)
                    .. " w=" .. tostring(arg.width) .. " th=" .. tostring(arg.theme)
                    .. " f=" .. tostring(arg.focused) } }
            end })
        mote.register_view({ id = "spinner", area = "main", focusable = false,
            render = function(arg)
                spin_renders = spin_renders + 1
                local d = arg.data or {}
                return { lines = { "spin#" .. spin_renders .. " frame=" .. tostring(d.frame) } }
            end })
        mote.register_action("tick", function()
            mote.request_refresh("spinner")
            return "ticked"
        end, { scope = "global" })
    end }"#;

    #[tokio::test]
    async fn spinner_tick_rerenders_only_spinner_and_cached_callbacks_stay_zero() {
        let loaded = load(None, vec![("test.two".into(), TWO_WIDGETS.into())])
            .await
            .unwrap();
        let mut manager = ViewManager::new();
        let chart = key("test.two", "chart");
        let spinner = key("test.two", "spinner");
        let frame1 = input(80)
            .with_data(chart.clone(), json!({"value": 1}))
            .with_data(spinner.clone(), json!({"frame": 1}));
        let out = manager.update(&loaded, &frame1).await;
        assert_eq!(out.rendered.len(), 2, "{out:?}");
        assert!(
            out.rows.iter().any(|r| r.starts_with("chart#1")),
            "{:?}",
            out.rows
        );
        assert!(
            out.rows.iter().any(|r| r.starts_with("spin#1")),
            "{:?}",
            out.rows
        );
        assert!(out.committed_rows.is_empty());

        // Spinner tick: only spinner data changes.
        let frame2 = input(80)
            .with_data(chart.clone(), json!({"value": 1}))
            .with_data(spinner.clone(), json!({"frame": 2}));
        let out = manager.update(&loaded, &frame2).await;
        assert_eq!(out.rendered, vec![spinner.clone()], "{out:?}");
        assert_eq!(out.reused, vec![chart.clone()]);
        assert!(
            out.rows.iter().any(|r| r.starts_with("chart#1")),
            "chart callback reran: {:?}",
            out.rows
        );
        assert!(
            out.rows.iter().any(|r| r.starts_with("spin#2")),
            "{:?}",
            out.rows
        );
        assert!(
            out.committed_rows.is_empty(),
            "spinner tick redrew committed rows"
        );

        // Identical frame: zero callbacks anywhere.
        let out = manager.update(&loaded, &frame2).await;
        assert!(out.rendered.is_empty(), "{out:?}");
        assert_eq!(out.reused.len(), 2);

        // Self-requested refresh hits only the named view.
        assert!(matches!(
            loaded.invoke_action("test.two", "tick", vec![json!({})], None).await,
            Ok(v) if v == json!("ticked")
        ));
        let out = manager.update(&loaded, &frame2).await;
        assert_eq!(out.rendered, vec![spinner.clone()]);
        assert!(
            out.rows.iter().any(|r| r.starts_with("spin#3")),
            "{:?}",
            out.rows
        );
        assert!(
            out.rows.iter().any(|r| r.starts_with("chart#1")),
            "{:?}",
            out.rows
        );

        // Size invalidates; theme invalidates; focus invalidates.
        let wide = input(40)
            .with_data(chart.clone(), json!({"value": 1}))
            .with_data(spinner.clone(), json!({"frame": 2}));
        let out = manager.update(&loaded, &wide).await;
        assert_eq!(out.rendered.len(), 2, "width change: {out:?}");
        assert!(
            out.rows.iter().any(|r| r.contains("w=40")),
            "{:?}",
            out.rows
        );

        let mut themed = wide.clone();
        themed.theme = "light".into();
        let out = manager.update(&loaded, &themed).await;
        assert_eq!(out.rendered.len(), 2, "theme change: {out:?}");
        assert!(
            out.rows.iter().any(|r| r.contains("th=light")),
            "{:?}",
            out.rows
        );

        assert!(manager.set_focus_view(chart.clone()));
        let out = manager.update(&loaded, &themed).await;
        // Only chart's focused flag changed (spinner was and stays
        // unfocused), so only chart re-renders.
        assert_eq!(out.rendered, vec![chart.clone()], "focus change: {out:?}");
        assert_eq!(out.reused, vec![spinner.clone()]);
        assert!(
            out.rows.iter().any(|r| r.contains("f=true")),
            "{:?}",
            out.rows
        );
        assert!(out.view(&chart).unwrap().focused);
    }

    #[tokio::test]
    async fn reorder_preserves_identity_and_retire_falls_back_focus() {
        let loaded = load(None, vec![("test.two".into(), TWO_WIDGETS.into())])
            .await
            .unwrap();
        let mut manager = ViewManager::new();
        let chart = key("test.two", "chart");
        let spinner = key("test.two", "spinner");
        let inp = input(80);
        let out = manager.update(&loaded, &inp).await;
        assert_eq!(
            out.views.iter().map(|v| v.key.clone()).collect::<Vec<_>>(),
            vec![chart.clone(), spinner.clone()]
        );

        manager.reorder("main", &[spinner.clone(), chart.clone()]);
        let out = manager.update(&loaded, &inp).await;
        assert_eq!(
            out.views.iter().map(|v| v.key.clone()).collect::<Vec<_>>(),
            vec![spinner.clone(), chart.clone()]
        );
        assert!(out.rendered.is_empty(), "reorder alone rerendered: {out:?}");
        assert!(out.rows[0].starts_with("spin#"), "{:?}", out.rows);

        // Focus a component in spinner with parent chart; retire spinner.
        assert!(manager.set_focus_component(
            spinner.clone(),
            "anything",
            Some(chart.clone()),
            None
        ));
        let retired = manager.sync_registrations(
            &loaded
                .view_registrations()
                .into_iter()
                .filter(|r| r.view_id == "chart")
                .collect::<Vec<_>>(),
        );
        assert_eq!(retired, vec![spinner.clone()]);
        assert_eq!(manager.focus(), &FocusOwner::View(chart.clone()));

        // Retiring the focused view itself falls back to composer.
        manager.sync_registrations(&[]);
        assert_eq!(manager.focus(), &FocusOwner::Composer);

        // Re-added view renders fresh (cache was released).
        let out = manager.update(&loaded, &inp).await;
        assert_eq!(out.rendered.len(), 2, "{out:?}");
    }

    const DOCK: &str = r#"return { setup = function()
        local inspected, inspect_calls, last_arg = {}, 0, nil
        local function jobs(arg)
            return (arg.data or {}).jobs or {}
        end
        mote.register_view({ id = "dock", area = "main", focusable = true,
            render = function(arg)
                local rows = {}
                for _, job in ipairs(jobs(arg)) do
                    rows[#rows + 1] = { key = job.key, label = job.label, status = job.status }
                end
                return { type = "column", heading = "Work Dock",
                    selected = (arg.data or {}).selected, activate = "inspect", rows = rows }
            end })
        mote.register_action("inspect", function(arg)
            inspect_calls = inspect_calls + 1
            last_arg = arg
            local wanted = arg and arg.target_id
            if type(wanted) ~= "string" then return "none" end
            for _, job in ipairs(jobs(arg)) do end
            inspected[#inspected + 1] = wanted
            return wanted
        end, { view = "dock", shortcut = "enter", priority = 1 })
        mote.register_action("open-dock", function(arg)
            inspected[#inspected + 1] = "opened"
            return "opened"
        end, { scope = "global", shortcut = "enter", priority = 1 })
        mote.register_action("state", function()
            return { inspected = inspected, calls = inspect_calls, last_target = last_arg and last_arg.target_id }
        end, { scope = "global" })
    end }"#;

    async fn dock_state(loaded: &Loaded) -> JsonValue {
        loaded
            .invoke_action("test.dock", "state", vec![json!({})], None)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn displayed_selection_validated_no_retarget_and_shortcut_stages() {
        let loaded = load(None, vec![("test.dock".into(), DOCK.into())])
            .await
            .unwrap();
        let mut manager = ViewManager::new();
        let dock = key("test.dock", "dock");
        let jobs = json!([
            {"key": "ci/build", "label": "Build", "status": "running"},
            {"key": "ci/tests", "label": "Run tests", "status": "running"},
        ]);
        let inp = input(80).with_data(dock.clone(), json!({"jobs": jobs, "selected": "ci/tests"}));
        let out = manager.update(&loaded, &inp).await;
        let view = out.view(&dock).unwrap();
        assert_eq!(view.selected_target.as_deref(), Some("ci/tests"));
        assert_eq!(view.pointer_targets.len(), 2);
        assert_eq!(view.pointer_targets[1].row, 2, "{view:?}"); // heading row 0

        // Composer focus: local stage misses (no focused view);
        // the global stage opens the dock.
        assert!(matches!(
            manager.invoke_for_key(&loaded, "enter").await,
            ActionOutcome::Unhandled
        ));
        assert!(matches!(
            manager.invoke_global_for_key(&loaded, "Enter").await,
            ActionOutcome::Invoked { .. }
        ));
        assert_eq!(dock_state(&loaded).await["inspected"], json!(["opened"]));

        // Dock focus: local Enter inspects the displayed selection.
        assert!(manager.set_focus_view(dock.clone()));
        let _ = manager.update(&loaded, &inp).await;
        assert!(matches!(
            manager.invoke_for_key(&loaded, "enter").await,
            ActionOutcome::Invoked { .. }
        ));
        assert_eq!(
            dock_state(&loaded).await["inspected"],
            json!(["opened", "ci/tests"])
        );

        // Selected job removed: displayed selection clears (no
        // retarget to Build) and Enter inspects nothing.
        let inp2 = input(80).with_data(
            dock.clone(),
            json!({"jobs": [{"key": "ci/build", "label": "Build", "status": "running"}],
                   "selected": "ci/tests"}),
        );
        let out = manager.update(&loaded, &inp2).await;
        assert_eq!(out.view(&dock).unwrap().selected_target, None);
        assert!(matches!(
            manager.invoke_for_key(&loaded, "enter").await,
            ActionOutcome::Invoked { .. }
        ));
        let state = dock_state(&loaded).await;
        assert_eq!(
            state["inspected"],
            json!(["opened", "ci/tests"]),
            "retargeted: {state}"
        );
        assert_eq!(state["last_target"], JsonValue::Null);

        // Pointer activation of the surviving row still works.
        let target = manager.pointer_target_at(&dock, 1).unwrap();
        assert_eq!(target.target_id, "ci/build");
        assert!(matches!(
            manager.invoke_pointer_target(&loaded, &target).await,
            ActionOutcome::Invoked { .. }
        ));
        assert_eq!(
            dock_state(&loaded).await["inspected"],
            json!(["opened", "ci/tests", "ci/build"])
        );

        // Stale pointer target (job gone) invokes nothing.
        let stale = PointerTarget {
            view: dock.clone(),
            target_id: "ci/tests".into(),
            action: Some("inspect".into()),
            row: 2,
            label: "Run tests".into(),
            parent_id: None,
        };
        assert!(matches!(
            manager.invoke_pointer_target(&loaded, &stale).await,
            ActionOutcome::TargetGone { .. }
        ));
        assert_eq!(
            dock_state(&loaded).await["inspected"],
            json!(["opened", "ci/tests", "ci/build"])
        );
    }

    #[tokio::test]
    async fn selection_change_during_refresh_is_what_enter_uses() {
        let loaded = load(None, vec![("test.dock".into(), DOCK.into())])
            .await
            .unwrap();
        let mut manager = ViewManager::new();
        let dock = key("test.dock", "dock");
        let jobs = json!([
            {"key": "ci/build", "label": "Build", "status": "running"},
            {"key": "ci/tests", "label": "Run tests", "status": "running"},
        ]);
        let inp = input(80).with_data(
            dock.clone(),
            json!({"jobs": jobs.clone(), "selected": "ci/tests"}),
        );
        let _ = manager.update(&loaded, &inp).await;
        assert!(manager.set_focus_view(dock.clone()));
        let _ = manager.update(&loaded, &inp).await;
        // Enter against the first displayed selection.
        assert!(matches!(
            manager.invoke_for_key(&loaded, "enter").await,
            ActionOutcome::Invoked { .. }
        ));
        assert_eq!(dock_state(&loaded).await["inspected"], json!(["ci/tests"]));
        // Refresh changes the selection to Build BEFORE the next
        // Enter: the new displayed selection must be used, not the
        // previously displayed one.
        let inp2 = input(80).with_data(dock.clone(), json!({"jobs": jobs, "selected": "ci/build"}));
        let out = manager.update(&loaded, &inp2).await;
        assert_eq!(
            out.view(&dock).unwrap().selected_target.as_deref(),
            Some("ci/build")
        );
        assert!(matches!(
            manager.invoke_for_key(&loaded, "enter").await,
            ActionOutcome::Invoked { .. }
        ));
        let state = dock_state(&loaded).await;
        assert_eq!(
            state["inspected"],
            json!(["ci/tests", "ci/build"]),
            "{state}"
        );
        assert_eq!(state["last_target"], json!("ci/build"));
    }

    #[tokio::test]
    async fn shortcut_tie_stops_dispatch_without_invoking() {
        let src = DOCK.replace(
            "mote.register_action(\"state\"",
            r#"mote.register_action("inspect-again", function(arg) return "again" end,
                { view = "dock", shortcut = "Enter", priority = 1 })
            mote.register_action("state""#,
        );
        let loaded = load(None, vec![("test.dock".into(), src)]).await.unwrap();
        let mut manager = ViewManager::new();
        let dock = key("test.dock", "dock");
        let inp = input(80).with_data(dock.clone(), json!({"jobs": [], "selected": null}));
        let _ = manager.update(&loaded, &inp).await;
        assert!(manager.set_focus_view(dock.clone()));
        let _ = manager.update(&loaded, &inp).await;
        match manager.invoke_for_key(&loaded, "enter").await {
            ActionOutcome::Tie { stage, actions } => {
                assert_eq!(stage, ActionScope::Local);
                assert_eq!(actions.len(), 2);
            }
            other => panic!("expected tie, got {other:?}"),
        }
        // Neither the local actions nor the global fell through.
        assert_eq!(dock_state(&loaded).await["calls"], json!(0));
    }

    fn call(id: &str, name: &str, state: CallState) -> CallActivity {
        CallActivity {
            id: id.into(),
            name: name.into(),
            parent: None,
            state,
            preview: None,
            outcome: None,
        }
    }

    #[test]
    fn adjacent_tools_form_one_group_closing_before_assistant_text() {
        let mut manager = ViewManager::new();
        let mut first = call("c1", "read", CallState::Settled);
        first.outcome = Some(Outcome::new("c1", Status::Succeeded, "contents"));
        let mut second = call("c2", "edit", CallState::Settled);
        second.outcome = Some(Outcome::new("c2", Status::Succeeded, "patched"));
        let mut child = call("k1", "grep", CallState::Settled);
        child.parent = Some("c2".into());
        child.outcome = Some(Outcome::new("k1", Status::Succeeded, "3 hits"));

        assert!(manager.on_tool_call(first).is_empty());
        assert!(manager.on_tool_call(second).is_empty());
        assert!(manager.on_tool_call(child).is_empty());
        let live = manager.tool_live_rows();
        assert!(live[0].contains("2 tool calls"), "{live:?}");
        assert!(live.iter().any(|r| r.contains("read")), "{live:?}");
        assert!(
            live.iter().any(|r| r.contains("grep")),
            "child not inspectable in live rows: {live:?}"
        );

        // Blank assistant preview does not close.
        assert!(manager.on_assistant_text("  \n").is_empty());
        assert_eq!(manager.tool_groups().len(), 1);

        // Visible text closes before the text: returned rows are the
        // single committed summary, live group is gone.
        let committed = manager.on_assistant_text("Here is the explanation.");
        assert!(committed[0].contains("2 tool calls"), "{committed:?}");
        assert!(committed.iter().any(|r| r.contains("read")));
        assert!(manager.tool_live_rows().is_empty());
        let groups = manager.tool_groups();
        assert_eq!(groups.len(), 1);
        assert!(groups[0].closed);
        assert_eq!(groups[0].calls.len(), 2);
        assert_eq!(groups[0].calls[1].children.len(), 1);
        assert_eq!(groups[0].calls[1].children[0].id, "k1");
        assert!(
            manager
                .tool_tracker()
                .call_rows(80, "k1")
                .unwrap()
                .iter()
                .any(|r| r.contains("grep"))
        );

        // Later calls cannot join the committed group.
        assert!(
            manager
                .on_tool_call(call("c3", "bash", CallState::Provisional))
                .is_empty()
        );
        assert_eq!(manager.tool_groups().len(), 2);
        let committed = manager.on_turn_end();
        assert!(
            committed.iter().any(|r| r.contains("bash")),
            "{committed:?}"
        );
        assert!(manager.on_turn_end().is_empty(), "summary committed twice");
    }

    #[tokio::test]
    async fn bundled_status_widget_renders_spinner_and_queue_from_data() {
        let source = include_str!("../../bundled/ui/status.luau");
        let loaded = load(None, vec![("bundled.status".into(), source.to_string())])
            .await
            .unwrap();
        let registrations = loaded.view_registrations();
        assert_eq!(registrations.len(), 2, "{registrations:?}");
        assert!(
            registrations
                .iter()
                .all(|r| r.owner == "bundled.status" && r.area == "above-composer")
        );
        assert!(registrations.iter().any(|r| r.view_id == "spinner"));
        assert!(registrations.iter().any(|r| r.view_id == "queue"));

        let mut manager = ViewManager::new();
        let spinner = key("bundled.status", "spinner");
        let queue = key("bundled.status", "queue");
        let inp = input(80)
            .with_data(
                spinner.clone(),
                json!({"active": true, "label": "working", "frame": 0, "step": 2}),
            )
            .with_data(
                queue.clone(),
                json!({"pending_input": ["run the tests", "ship it"]}),
            );
        let out = manager.update(&loaded, &inp).await;
        assert!(
            out.rows
                .iter()
                .any(|r| r.contains("working") && r.contains("step 2")),
            "{:?}",
            out.rows
        );
        assert!(
            out.rows.iter().any(|r| r.contains("run the tests")),
            "{:?}",
            out.rows
        );
        assert!(
            out.rows.iter().any(|r| r.contains("ship it")),
            "{:?}",
            out.rows
        );

        // Idle + empty queue renders nothing, and a spinner tick
        // (frame advance via its own data) leaves queue cached.
        let tick = input(80)
            .with_data(
                spinner.clone(),
                json!({"active": true, "label": "working", "frame": 1, "step": 2}),
            )
            .with_data(
                queue.clone(),
                json!({"pending_input": ["run the tests", "ship it"]}),
            );
        let out = manager.update(&loaded, &tick).await;
        assert_eq!(out.rendered, vec![spinner.clone()], "{out:?}");
        assert_eq!(out.reused, vec![queue.clone()]);
        let idle = input(80)
            .with_data(spinner.clone(), json!({"active": false}))
            .with_data(queue.clone(), json!({"pending_input": []}));
        let out = manager.update(&loaded, &idle).await;
        assert!(out.rows.is_empty(), "{:?}", out.rows);
    }

    #[tokio::test]
    async fn generation_bump_releases_cache() {
        let loaded_v1 = load(None, vec![("test.two".into(), TWO_WIDGETS.into())])
            .await
            .unwrap();
        let mut manager = ViewManager::new();
        let inp = input(80);
        let out = manager.update(&loaded_v1, &inp).await;
        assert!(
            out.rows.iter().any(|r| r.starts_with("chart#1")),
            "{:?}",
            out.rows
        );
        // Generation bump within the same Loaded invalidates by key.
        loaded_v1.host.bump_generation();
        let out = manager.update(&loaded_v1, &inp).await;
        assert_eq!(out.rendered.len(), 2, "generation bump: {out:?}");
        assert!(
            out.rows.iter().any(|r| r.starts_with("chart#2")),
            "{:?}",
            out.rows
        );
        // Fresh VM (reload): generation restarts at 1, so the loop
        // invalidates explicitly; counters reset in the new VM.
        let loaded_v2 = load(None, vec![("test.two".into(), TWO_WIDGETS.into())])
            .await
            .unwrap();
        manager.invalidate_all();
        let out = manager.update(&loaded_v2, &inp).await;
        assert_eq!(out.rendered.len(), 2, "{out:?}");
        assert!(
            out.rows.iter().any(|r| r.starts_with("chart#1")),
            "{:?}",
            out.rows
        );
    }

    #[tokio::test]
    async fn focus_component_falls_back_when_target_disappears() {
        let loaded = load(None, vec![("test.dock".into(), DOCK.into())])
            .await
            .unwrap();
        let mut manager = ViewManager::new();
        let dock = key("test.dock", "dock");
        let jobs = json!([{"key": "ci/build", "label": "Build", "status": "running"}]);
        let inp = input(80).with_data(
            dock.clone(),
            json!({"jobs": jobs.clone(), "selected": "ci/build"}),
        );
        let _ = manager.update(&loaded, &inp).await;
        assert!(manager.set_focus_component(dock.clone(), "ci/build", None, None));
        let inp2 = input(80).with_data(dock.clone(), json!({"jobs": [], "selected": null}));
        let _ = manager.update(&loaded, &inp2).await;
        assert_eq!(manager.focus(), &FocusOwner::View(dock.clone()));
    }
}
