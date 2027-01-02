//! Declarative extension views (Phase 6B, decisions 0020/0024/0025/
//! 0048/0049/0052).
//!
//! Rust owns registration order, layout (wrap/clip), focus, pointer
//! and shortcut routing, and the cache of each view's last output.
//! Lua owns widget state: on refresh it returns one declarative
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
//! (`mote.ui.request_refresh`, drained via `Loaded` each frame).
//! Otherwise the cached rows are reused and the Lua callback is not
//! called — a spinner tick re-renders only the spinner. Retiring a
//! registration or a generation bump releases the cache.
//!
//! Trees are interpreted leniently so bundled and third-party views
//! can mix shapes (decision 0021): a string is one block of lines; an
//! array is a vertical stack; an object may carry `lines` /
//! `children` / `items` / `rows` / `content` containers, a
//! `text`/`label`/`title`/`heading` line (with an optional `status`
//! suffix), `type` hints (`heading`, `row`, `blank`, ...), a
//! `selected` key, an inherited `action` name, and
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

use anyhow::Context as _;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Instant;

use serde_json::{Value as JsonValue, json};

use super::clock::Clock;
use super::composer::{
    ComposerPresentation, ShortcutResolution, ViewFocus, applicable_actions,
    resolve_global_shortcut, resolve_local_shortcut,
};
use super::link::Link;
use super::native;
use super::render::wrap_line_capped;
use super::spacing::DEFAULT_GAP;
use super::styled::{
    Alignment, Attributes, Padding, Span, StyledLine, Token, tokens, wrap_styled_line,
    wrap_styled_line_capped,
};
use super::tool_presentation::{
    GroupRows, PresentationLimits, ToolChild, ToolDetailLevel, ToolKind, ToolPresentation,
    ToolState, ToolStyleCache, present, render_timed_tool_group, tool_image_rows,
    tools_hook_registered,
};
use crate::contracts::{Call, CallActivity, Entry, Fault, NATIVE_OWNER, Outcome, Record, ViewWhen};
use crate::extensions::host::Loaded;
use crate::sanitize::sanitize_text;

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

/// Where one view goes: after the ones before it in the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewPlacement {
    pub key: ViewKey,
    /// Blank rows between it and the view drawn above it.
    pub gap: usize,
    /// Blank rows between it and the text when it is the first one drawn above
    /// the composer. Those it starts with itself count.
    pub top: usize,
    /// It gets this as `height`, and what it draws beyond is cut off.
    pub max_rows: Option<usize>,
}

impl ViewPlacement {
    fn plain(key: ViewKey) -> ViewPlacement {
        ViewPlacement {
            key,
            gap: 0,
            top: 0,
            max_rows: None,
        }
    }

    /// Read what the `views` hook returned. `None` keeps the native order.
    pub fn parse(value: &JsonValue) -> anyhow::Result<Option<Vec<ViewPlacement>>> {
        const MAX_GAP: u64 = 8;
        let items = match value {
            JsonValue::Null => return Ok(None),
            JsonValue::Array(items) => items.as_slice(),
            // An empty Lua table.
            JsonValue::Object(fields) if fields.is_empty() => &[],
            _ => anyhow::bail!("it must return a list of views"),
        };
        let one = |item: &JsonValue| {
            let name = |field: &str| {
                let text = item.get(field).and_then(JsonValue::as_str);
                text.with_context(|| format!("a view needs a string '{field}'"))
            };
            let count = |field: &str| match item.get(field) {
                None | Some(JsonValue::Null) => Ok(None),
                Some(value) => match value.as_u64() {
                    Some(count) => Ok(Some(count)),
                    None => Err(anyhow::anyhow!("'{field}' must be a whole number")),
                },
            };
            let blank = |field: &str| match count(field)?.unwrap_or(0) {
                rows if rows > MAX_GAP => {
                    Err(anyhow::anyhow!("'{field}' must be at most {MAX_GAP}"))
                }
                rows => Ok(rows as usize),
            };
            let max_rows = count("max_rows")?;
            if max_rows == Some(0) {
                anyhow::bail!("'max_rows' must be at least 1; leave a view out to hide it");
            }
            Ok(ViewPlacement {
                key: ViewKey::new(name("owner")?, name("id")?),
                gap: blank("gap")?,
                top: blank("top")?,
                max_rows: max_rows.map(|rows| rows as usize),
            })
        };
        items.iter().map(one).collect::<Result<_, _>>().map(Some)
    }
}

/// One frame's host inputs. Any change to a view's width, row cap,
/// theme, focus state or `data` invalidates only that view's cache.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewFrameInput {
    pub width: usize,
    /// Blank rows between blocks and inside a native tool group, from the
    /// configured transcript style.
    pub gap: usize,
    /// Row cap per view; `None` = unbounded (inside the live area the
    /// loop may still drop older rows to fit the terminal height).
    pub max_height: Option<usize>,
    /// The same for a view in place of the composer.
    pub max_height_in_place: Option<usize>,
    pub theme: String,
    /// Frontend clock, passed as `now_ms`. It never causes a redraw by itself.
    pub now_ms: u64,
    /// Caller-supplied data per view, passed as the render table's
    /// `data` field. Missing views receive `{}`.
    pub data: BTreeMap<ViewKey, JsonValue>,
    /// What the session shown in place of the open one does, passed as
    /// `shown`.
    pub shown: Option<JsonValue>,
    /// The views to draw, in order. `None` draws all of them as registered,
    /// except for those that start hidden.
    pub placements: Option<Vec<ViewPlacement>>,
    /// Views that start hidden, as `owner/id`.
    pub hidden: BTreeSet<String>,
    /// The views Mote draws itself, by ID, with their rows now.
    pub native: Vec<(&'static str, Vec<StyledLine>)>,
}

impl ViewFrameInput {
    pub fn new(width: usize) -> ViewFrameInput {
        ViewFrameInput {
            width: width.max(1),
            gap: DEFAULT_GAP,
            max_height: None,
            max_height_in_place: None,
            theme: String::new(),
            now_ms: 0,
            data: BTreeMap::new(),
            shown: None,
            placements: None,
            hidden: BTreeSet::new(),
            native: Vec::new(),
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
    /// Named action the row runs, if any.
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
    /// Structured semantic rows (same count as `rows`), preserved for
    /// the live sink and committed closing rows.
    pub styled_rows: Vec<StyledLine>,
    pub revision: Option<u64>,
    /// Displayed selection validated against the pointer targets
    /// actually on screen; `None` when the selected target is gone
    /// (never silently retargeted to a surviving row).
    pub selected_target: Option<String>,
    pub pointer_targets: Vec<PointerTarget>,
    pub focused: bool,
    /// Its text field, for a view in place of the composer.
    pub input: Option<ViewInput>,
}

/// The area between the composer and the footer.
pub const BELOW_COMPOSER: &str = "below-composer";
/// A view of this area is drawn in place of the composer while it has rows.
/// The composer keeps the keys. One view can have the place at a time.
pub const IN_PLACE: &str = "composer";

/// Where a view is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Above,
    InPlace,
    Below,
}

impl Place {
    pub fn of(area: &str) -> Place {
        match area {
            BELOW_COMPOSER => Place::Below,
            IN_PLACE => Place::InPlace,
            _ => Place::Above,
        }
    }
}

/// Where a view that is drawn in place of the composer has its text field.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewInput {
    /// After this many of its rows.
    pub after: usize,
    pub look: ComposerPresentation,
}

impl ViewInput {
    /// Read `input` of what the view returned: `after` and any field of
    /// `mote.ui.register_composer`. Without a frame unless it asks for one.
    fn parse(tree: &JsonValue) -> anyhow::Result<Option<ViewInput>> {
        let Some(given) = tree.get("input").filter(|input| !input.is_null()) else {
            return Ok(None);
        };
        let given = given.as_object().context("'input' must be a table")?;
        let after = match given.get("after") {
            None => usize::MAX,
            Some(after) => after
                .as_u64()
                .context("'after' of 'input' must be a whole number")?
                as usize,
        };
        let mut look = json!({
            "prompt": "", "placeholder": "", "border": false,
        });
        for (field, value) in given {
            look[field] = value.clone();
        }
        let look = ComposerPresentation::from_json(&look)?;
        Ok(Some(ViewInput { after, look }))
    }
}

impl DisplayedView {
    pub fn place(&self) -> Place {
        Place::of(&self.area)
    }
}

/// The result of one [`ViewManager::update`] frame: practical live
/// rows for the real frontend plus bookkeeping. `rows` is tool-group
/// live rows followed by the rows of each view above the composer in
/// layout order — splice
/// it into the live area above the composer. `committed_rows` is
/// always empty here: views never commit scrollback (that is the
/// tool group's job, via its close return values), so an unaffected
/// widget refresh redraws zero committed rows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ViewFrame {
    pub views: Vec<DisplayedView>,
    pub rows: Vec<String>,
    /// Structured projection of `rows` (tool groups then views).
    pub styled_rows: Vec<StyledLine>,
    pub committed_rows: Vec<String>,
    /// Structured projection of committed tool-group rows.
    pub styled_committed_rows: Vec<StyledLine>,
    /// Views whose Lua render callback ran this frame.
    pub rendered: Vec<ViewKey>,
    /// Views served unchanged from cache (zero callbacks).
    pub reused: Vec<ViewKey>,
    pub warnings: Vec<String>,
}

impl ViewFrame {
    pub fn view(&self, key: &ViewKey) -> Option<&DisplayedView> {
        self.views.iter().find(|view| view.key == *key)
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

struct OpenGroup {
    /// Every activity in arrival order, children included.
    calls: Vec<CallActivity>,
    /// Accepted assistant calls by ID (recorded arguments only).
    accepted_calls: HashMap<String, Call>,
    /// Recorded tool outcomes in this turn, by call ID.
    outcomes: HashMap<String, Outcome>,
    /// Call IDs observed in this group (live events or seeded history).
    seen_calls: BTreeSet<String>,
    /// Live-observed start times for calls that have not settled yet.
    starts: HashMap<String, Instant>,
    /// Observed live start-to-settlement durations by call ID.
    elapsed_ms: HashMap<String, u64>,
    #[cfg(test)]
    snapshot_calls: std::cell::Cell<usize>,
    /// Lets a test see that a closed group is gone.
    #[cfg(test)]
    alive: Arc<()>,
}

impl OpenGroup {
    fn new() -> OpenGroup {
        OpenGroup {
            calls: Vec::new(),
            accepted_calls: HashMap::new(),
            outcomes: HashMap::new(),
            seen_calls: BTreeSet::new(),
            starts: HashMap::new(),
            elapsed_ms: HashMap::new(),
            #[cfg(test)]
            snapshot_calls: std::cell::Cell::new(0),
            #[cfg(test)]
            alive: Arc::new(()),
        }
    }

    fn upsert(&mut self, call: CallActivity) {
        if let Some(existing) = self.calls.iter_mut().find(|c| c.id == call.id) {
            *existing = call;
        } else {
            self.calls.push(call);
        }
    }

    fn observe_live_start(&mut self, id: &str, now: Option<Instant>) {
        if self.seen_calls.insert(id.to_string())
            && let Some(now) = now
        {
            self.starts.insert(id.to_string(), now);
        }
    }

    fn observe_settled(&mut self, id: &str, now: Option<Instant>) {
        self.seen_calls.insert(id.to_string());
        let Some(start) = self.starts.remove(id) else {
            return;
        };
        if let Some(now) = now {
            let elapsed = now.saturating_duration_since(start).as_millis();
            self.elapsed_ms
                .insert(id.to_string(), u64::try_from(elapsed).unwrap_or(u64::MAX));
        }
    }

    fn upsert_live(&mut self, call: CallActivity, now: Option<Instant>) {
        if call.outcome().is_some() {
            self.observe_settled(&call.id, now);
        } else {
            self.observe_live_start(&call.id, now);
        }
        self.upsert(call);
    }

    fn upsert_seeded(&mut self, call: CallActivity) {
        self.seen_calls.insert(call.id.clone());
        self.upsert(call);
    }

    /// The part of this group whose calls have no outcome yet, or `None`
    /// when every call has one.
    fn unresolved(&self) -> Option<OpenGroup> {
        let accepted_calls: HashMap<String, Call> = self
            .accepted_calls
            .iter()
            .filter(|(id, _)| !self.outcomes.contains_key(*id))
            .map(|(id, call)| (id.clone(), call.clone()))
            .collect();
        let open = |call: &&CallActivity| call.outcome().is_none();
        let top: BTreeSet<&str> = self
            .calls
            .iter()
            .filter(open)
            .filter(|call| call.parent.is_none())
            .map(|call| call.id.as_str())
            .collect();
        let calls: Vec<CallActivity> = self
            .calls
            .iter()
            .filter(|call| match &call.parent {
                Some(parent) => {
                    top.contains(parent.as_str()) || accepted_calls.contains_key(parent)
                }
                None => call.outcome().is_none(),
            })
            .cloned()
            .collect();
        if calls.is_empty() && accepted_calls.is_empty() {
            return None;
        }
        let mut carried = OpenGroup::new();
        carried.seen_calls = calls
            .iter()
            .map(|call| call.id.clone())
            .chain(accepted_calls.keys().cloned())
            .collect();
        carried.starts = self.starts.clone();
        carried.calls = calls;
        carried.accepted_calls = accepted_calls;
        Some(carried)
    }

    fn feed_record(&mut self, record: &Record, now: Option<Instant>) -> bool {
        match &record.entry {
            Entry::Assistant(reply) => {
                if reply.calls.is_empty() {
                    return false;
                }
                for call in &reply.calls {
                    self.observe_live_start(&call.id, now);
                    self.accepted_calls.insert(call.id.clone(), call.clone());
                    // A top-level call is named by the accepted reply before
                    // it runs, so it gets its row now (waiting, no outcome).
                    // Its outcome later fills this row in place.
                    let known = self.calls.iter().any(|known| known.id == call.id);
                    if !known {
                        self.calls.push(CallActivity {
                            id: call.id.clone(),
                            name: call.name.clone(),
                            parent: None,
                            state: crate::contracts::CallState::Accepted,
                            preview: None,
                        });
                    }
                }
                true
            }
            Entry::Tool(outcome) => {
                if let Some(activity) = self.calls.iter_mut().find(|call| call.id == outcome.id) {
                    self.outcomes.insert(outcome.id.clone(), outcome.clone());
                    activity.state = crate::contracts::CallState::Settled(outcome.clone());
                    self.observe_settled(&outcome.id, now);
                    return true;
                }
                let Some(call) = self.accepted_calls.get(&outcome.id).cloned() else {
                    return false;
                };
                self.outcomes.insert(outcome.id.clone(), outcome.clone());
                self.calls.push(CallActivity {
                    id: call.id,
                    name: call.name,
                    parent: None,
                    state: crate::contracts::CallState::Settled(outcome.clone()),
                    preview: None,
                });
                self.observe_settled(&outcome.id, now);
                true
            }
            Entry::User(_) | Entry::Message(_) | Entry::Extension(_) => false,
        }
    }

    fn presentation_for(
        &self,
        call: &CallActivity,
        child_activities: &[CallActivity],
    ) -> ToolPresentation {
        let recorded_call = self
            .accepted_calls
            .get(&call.id)
            .cloned()
            .unwrap_or_else(|| Call {
                id: call.id.clone(),
                name: call.name.clone(),
                args: String::new(),
            });
        let outcome = self.outcomes.get(&call.id).or(call.outcome());
        let mut presentation = ToolPresentation::from_recorded(&recorded_call, outcome);
        let mut seen: BTreeSet<String> = presentation
            .children
            .iter()
            .map(|child| child.call_id.clone())
            .collect();
        for child in child_activities {
            if !seen.insert(child.id.clone()) {
                continue;
            }
            let state = child
                .outcome()
                .map(|outcome| ToolState::from_status(&outcome.status))
                .unwrap_or(ToolState::Running);
            presentation.children.push(ToolChild {
                call_id: child.id.clone(),
                name: child.name.clone(),
                parent: child.parent.clone().unwrap_or_else(|| call.id.clone()),
                kind: ToolKind::from_name(&child.name),
                state,
            });
        }
        presentation
    }

    /// The top-level calls in order, each with its children, as a look draws
    /// them.
    fn presentations(&self) -> Vec<ToolPresentation> {
        #[cfg(test)]
        self.snapshot_calls
            .set(self.snapshot_calls.get().saturating_add(1));
        self.calls
            .iter()
            .filter(|call| call.parent.is_none())
            .map(|call| {
                let children: Vec<CallActivity> = self
                    .calls
                    .iter()
                    .filter(|c| c.parent.as_deref() == Some(call.id.as_str()))
                    .cloned()
                    .collect();
                self.presentation_for(call, &children)
            })
            .collect()
    }

    /// Wrapped plain rows at `width`, in the native look.
    fn rows(&self, width: usize) -> Vec<String> {
        self.styled_rows(width, DEFAULT_GAP, false)
            .iter()
            .map(StyledLine::plain_text)
            .collect()
    }

    /// Native rows in the transcript's current mode (Ctrl+O).
    fn styled_rows(&self, width: usize, gap: usize, expanded: bool) -> Vec<StyledLine> {
        native::render_tool_group_with_gap(
            &self.presentations(),
            &HashMap::new(),
            width.max(1),
            expanded,
            gap,
        )
    }

    async fn render_styled(
        &self,
        loaded: &Loaded,
        cache: &mut ToolStyleCache,
        width: usize,
        gap: usize,
        expanded: bool,
    ) -> Vec<StyledLine> {
        let width = width.max(1);
        let presentations = self.presentations();
        let calls: Vec<&ToolPresentation> = presentations.iter().collect();
        let mut rows = self
            .render_block(&calls, loaded, cache, width, gap, expanded)
            .await;
        rows.extend(tool_image_rows(loaded, &calls, width, expanded).await);
        rows
    }

    /// The calls themselves, as the look draws them.
    async fn render_block(
        &self,
        calls: &[&ToolPresentation],
        loaded: &Loaded,
        cache: &mut ToolStyleCache,
        width: usize,
        gap: usize,
        expanded: bool,
    ) -> Vec<StyledLine> {
        // Expanded calls with a registered detail renderer show that
        // renderer's full detail, as replayed rows do.
        if expanded
            && calls
                .iter()
                .any(|call| !loaded.tool_detail_components(&call.name).is_empty())
        {
            let mut rows = Vec::new();
            for call in calls {
                rows.extend(
                    cache
                        .render_tool_mode(
                            loaded,
                            call,
                            ToolDetailLevel::Full,
                            width,
                            &PresentationLimits::default(),
                            false,
                        )
                        .await,
                );
            }
            return rows;
        }
        let drawn = render_timed_tool_group(loaded, calls, width, &self.elapsed_ms, expanded).await;
        if let GroupRows::Drawn(lines) = drawn {
            return lines;
        }
        if matches!(drawn, GroupRows::Native) || !tools_hook_registered(loaded) {
            let mut presentations = Vec::with_capacity(calls.len());
            for call in calls {
                presentations.push(present(loaded, call, expanded).await);
            }
            return native::render_tool_group_with_gap(
                &presentations,
                &self.elapsed_ms,
                width,
                expanded,
                gap,
            );
        }
        let mut out = Vec::new();
        if calls.len() > 1 {
            let header = StyledLine::new(vec![Span::new(
                format!("⚙ {} tool calls", calls.len()),
                Token::new(tokens::ACCENT),
            )]);
            out.extend(wrap_styled_line(&header, width));
        }
        let limits = PresentationLimits::default();
        for call in calls {
            out.extend(
                cache
                    .render_tool(loaded, call, ToolDetailLevel::Summary, width, &limits)
                    .await,
            );
        }
        out
    }
}

/// Groups consecutive top-level tool calls within a turn. A response
/// ending or a tool finishing does not close the group; visible
/// assistant text, a user or agent message, a separately presented
/// call, or turn end does — and the close returns the summary rows to
/// commit **once**, in order, before what closed it (decisions
/// 0020/0047). Only the open group is held: a closed one is dropped, with
/// the arguments and outcomes of its calls.
#[derive(Default)]
pub struct ToolGroupTracker {
    width: usize,
    gap: usize,
    open: Option<OpenGroup>,
    style_cache: ToolStyleCache,
    cached_open: Option<Vec<StyledLine>>,
    clock: Option<Arc<dyn Clock>>,
    /// Ctrl+O: the open group renders with full detail.
    expanded: bool,
}

impl ToolGroupTracker {
    pub fn new(width: usize) -> ToolGroupTracker {
        ToolGroupTracker {
            width: width.max(1),
            gap: DEFAULT_GAP,
            open: None,
            style_cache: ToolStyleCache::default(),
            cached_open: None,
            clock: None,
            expanded: false,
        }
    }

    /// Whether calls are waiting in a group that is not printed yet.
    pub fn is_open(&self) -> bool {
        self.open
            .as_ref()
            .is_some_and(|group| !group.calls.is_empty())
    }

    /// Follow the transcript's mode: a change re-renders the open group.
    pub fn set_expanded(&mut self, expanded: bool) {
        if self.expanded != expanded {
            self.expanded = expanded;
            self.reset_style_cache();
        }
    }

    /// Use the terminal loop's clock for live call timing. Timers start and
    /// settle only on observed live events, never on refresh or replay.
    pub fn set_clock(&mut self, clock: Arc<dyn Clock>) {
        self.clock = Some(clock);
    }

    pub fn set_width(&mut self, width: usize) {
        let width = width.max(1);
        if self.width != width {
            self.width = width;
            self.cached_open = None;
        }
    }

    /// Blank rows inside a native group, from the configured transcript gap.
    pub fn set_gap(&mut self, gap: usize) {
        if self.gap != gap {
            self.gap = gap;
            self.cached_open = None;
        }
    }

    /// Continue the calls `previous` was still waiting for. A transcript
    /// replacement has printed the others.
    pub fn carry_unresolved(&mut self, previous: &ToolGroupTracker) {
        self.open = previous.open.as_ref().and_then(OpenGroup::unresolved);
        self.cached_open = None;
    }

    /// Drop hook-derived header and live caches while retaining active
    /// recorded calls and groups. Call after swapping or reloading the host.
    pub fn reset_style_cache(&mut self) {
        self.style_cache = ToolStyleCache::default();
        self.cached_open = None;
    }

    /// Record one call activity. Returns rows committed by closing
    /// the previous group (empty unless this call is presented
    /// separately — use [`Self::on_separate_call`] for that).
    pub fn on_call(&mut self, call: CallActivity) -> Vec<String> {
        let now = self.clock.as_ref().map(|clock| clock.now());
        self.open
            .get_or_insert_with(OpenGroup::new)
            .upsert_live(call, now);
        self.cached_open = None;
        Vec::new()
    }

    pub fn on_call_styled(&mut self, call: CallActivity) -> Vec<StyledLine> {
        let _ = self.on_call(call);
        Vec::new()
    }

    /// Seed recorded or resumed activities without starting live timers.
    pub fn seed_calls(&mut self, calls: &[CallActivity]) {
        if calls.is_empty() {
            return;
        }
        let open = self.open.get_or_insert_with(OpenGroup::new);
        for call in calls {
            open.upsert_seeded(call.clone());
        }
        self.cached_open = None;
    }

    /// Feed one recorded entry. Accepted assistant call arguments and
    /// recorded outcomes are paired by call ID within the open group.
    /// Recorded data is stored as-is for presentation and never
    /// dispatched or rewritten.
    pub fn feed_record(&mut self, record: &Record) -> bool {
        let open = match &record.entry {
            Entry::Assistant(reply) if !reply.calls.is_empty() => {
                self.open.get_or_insert_with(OpenGroup::new)
            }
            Entry::Tool(_) => match self.open.as_mut() {
                Some(open) => open,
                None => return false,
            },
            Entry::User(_) | Entry::Message(_) | Entry::Assistant(_) | Entry::Extension(_) => {
                return false;
            }
        };
        let now = self.clock.as_ref().map(|clock| clock.now());
        let changed = open.feed_record(record, now);
        if changed {
            self.cached_open = None;
        }
        changed
    }

    /// Re-render the open group's styled rows from cached UI hook headers and
    /// current recorded data. Invokes the `tools` hook only for a
    /// changed call/context, never for resize or repeated frames.
    pub async fn refresh_style(&mut self, loaded: &Loaded) {
        if self.open.is_none() {
            self.cached_open = None;
            return;
        }
        let source_changed = self.style_cache.source_changed(loaded);
        if self.cached_open.is_some() && !source_changed {
            return;
        }
        let open = self.open.as_ref().expect("checked open above");
        let rows = open
            .render_styled(
                loaded,
                &mut self.style_cache,
                self.width,
                self.gap,
                self.expanded,
            )
            .await;
        self.cached_open = Some(rows);
    }

    /// Style, close, and return the open group's rows. A no-op for blank
    /// visible-text checks unless the caller calls a close method.
    pub async fn on_assistant_text_styled_loaded(
        &mut self,
        loaded: &Loaded,
        text: &str,
    ) -> Vec<StyledLine> {
        if text.trim().is_empty() {
            return Vec::new();
        }
        self.close_open_loaded(loaded).await
    }

    pub async fn on_turn_end_styled_loaded(&mut self, loaded: &Loaded) -> Vec<StyledLine> {
        self.close_open_loaded(loaded).await
    }

    pub async fn on_separate_call_styled_loaded(
        &mut self,
        loaded: &Loaded,
        call: CallActivity,
    ) -> Vec<StyledLine> {
        let committed = self.close_open_loaded(loaded).await;
        let _ = self.on_call(call);
        committed
    }

    /// Render current live rows directly from `loaded` without consuming
    /// them. Used by `ViewManager::update` and frame drains.
    pub async fn drain_live_rows_styled(&mut self, loaded: &Loaded) -> Vec<StyledLine> {
        self.refresh_style(loaded).await;
        self.live_rows_styled()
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

    pub fn on_assistant_text_styled(&mut self, text: &str) -> Vec<StyledLine> {
        if text.trim().is_empty() {
            return Vec::new();
        }
        self.close_open_styled()
    }

    pub fn on_turn_end(&mut self) -> Vec<String> {
        self.close_open()
    }

    pub fn on_turn_end_styled(&mut self) -> Vec<StyledLine> {
        self.close_open_styled()
    }

    fn close_open(&mut self) -> Vec<String> {
        self.cached_open = None;
        match self.open.take() {
            Some(group) if !group.calls.is_empty() => {
                let rows = group.rows(self.width);
                self.release(group);
                rows
            }
            _ => Vec::new(),
        }
    }

    fn close_open_styled(&mut self) -> Vec<StyledLine> {
        let cached = self.cached_open.take();
        match self.open.take() {
            Some(group) if !group.calls.is_empty() => {
                let rows = cached
                    .unwrap_or_else(|| group.styled_rows(self.width, self.gap, self.expanded));
                self.release(group);
                rows
            }
            _ => Vec::new(),
        }
    }

    async fn close_open_loaded(&mut self, loaded: &Loaded) -> Vec<StyledLine> {
        self.cached_open = None;
        let Some(group) = self.open.take() else {
            return Vec::new();
        };
        if group.calls.is_empty() {
            return Vec::new();
        }
        let rows = group
            .render_styled(
                loaded,
                &mut self.style_cache,
                self.width,
                self.gap,
                self.expanded,
            )
            .await;
        self.release(group);
        rows
    }

    /// Drop a group whose rows are returned, and the headers cached for it.
    fn release(&mut self, group: OpenGroup) {
        self.style_cache
            .discard_calls(group.calls.iter().map(|call| call.id.as_str()));
    }

    pub fn live_rows(&self) -> Vec<String> {
        self.open
            .as_ref()
            .map(|group| group.rows(self.width))
            .unwrap_or_default()
    }

    pub fn live_rows_styled(&self) -> Vec<StyledLine> {
        if let Some(cached) = &self.cached_open {
            return cached.clone();
        }
        self.open
            .as_ref()
            .map(|group| group.styled_rows(self.width, self.gap, self.expanded))
            .unwrap_or_default()
    }
}

// ---------------------------------------------------------------------
// Tree interpretation
// ---------------------------------------------------------------------

#[derive(Default)]
struct Interpreted {
    rows: Vec<String>,
    styled_rows: Vec<StyledLine>,
    labels: Vec<Option<String>>,
    targets: Vec<PointerTarget>,
    selected: Option<String>,
}

/// What a row, or a group of rows, can have.
const NODE_FIELDS: [&str; 19] = [
    "spans",
    "text",
    "lines",
    "token",
    "background",
    "alignment",
    "padding",
    "attributes",
    "bold",
    "dim",
    "italic",
    "underline",
    "status",
    "value",
    "type",
    "id",
    "action",
    "selected",
    "input",
];

fn known_fields(
    object: &serde_json::Map<String, JsonValue>,
    what: impl std::fmt::Display,
    known: &[&str],
) -> anyhow::Result<()> {
    crate::fields::only(object.keys().map(String::as_str), what, known)
}

fn object_str<'a>(object: &'a serde_json::Map<String, JsonValue>, key: &str) -> Option<&'a str> {
    object.get(key).and_then(JsonValue::as_str)
}

fn action_name(value: &JsonValue) -> Option<String> {
    match value {
        JsonValue::String(text) => Some(text.clone()),
        JsonValue::Object(object) => object_str(object, "name").map(str::to_string),
        _ => None,
    }
}

fn parse_attributes(value: &JsonValue) -> Attributes {
    let Some(object) = value.as_object() else {
        return Attributes::NONE;
    };
    let nested = object
        .get("attributes")
        .and_then(JsonValue::as_object)
        .unwrap_or(object);
    let flag = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| nested.get(*key).and_then(JsonValue::as_bool))
            .unwrap_or(false)
            || keys
                .iter()
                .find_map(|key| object.get(*key).and_then(JsonValue::as_bool))
                .unwrap_or(false)
    };
    Attributes {
        bold: flag(&["bold"]),
        dim: flag(&["dim"]),
        italic: flag(&["italic"]),
        underline: flag(&["underline"]),
        reverse: false,
        caret: None,
    }
}

/// `what` names the span in an error.
fn parse_span(value: &JsonValue, what: impl std::fmt::Display) -> anyhow::Result<Span> {
    match value {
        JsonValue::String(text) => Ok(Span::plain(text.clone())),
        JsonValue::Object(object) => {
            let known = [
                "text",
                "token",
                "background",
                "attributes",
                "bold",
                "dim",
                "italic",
                "underline",
                "url",
                // In a row of a diff.
                "changed",
            ];
            known_fields(object, &what, &known)?;
            let text = object_str(object, "text")
                .with_context(|| format!("{what} needs text or a string"))?;
            let token = object_str(object, "token")
                .map(Token::new)
                .unwrap_or_default();
            let mut span = Span::new(text, token).with_attributes(parse_attributes(value));
            if let Some(background) = object_str(object, "background") {
                span.background = Some(Token::new(background));
            }
            match object.get("url") {
                None | Some(JsonValue::Null) => {}
                Some(JsonValue::String(url)) => {
                    let link = Link::try_from(url.clone())
                        .with_context(|| format!("{what} has a bad url"))?;
                    span.url = Some(link);
                }
                Some(_) => anyhow::bail!("{what} needs url to be a string"),
            }
            Ok(span)
        }
        _ => anyhow::bail!("{what} needs text or a string"),
    }
}

fn parse_alignment(value: Option<&str>) -> Alignment {
    match value.unwrap_or_default() {
        "center" => Alignment::Center,
        "right" => Alignment::Right,
        _ => Alignment::Left,
    }
}

fn parse_padding(object: &serde_json::Map<String, JsonValue>) -> Padding {
    let Some(padding) = object.get("padding").and_then(JsonValue::as_object) else {
        return Padding::default();
    };
    let number = |key: &str| padding.get(key).and_then(JsonValue::as_u64).unwrap_or(0) as usize;
    Padding {
        top: number("top"),
        right: number("right"),
        bottom: number("bottom"),
        left: number("left"),
    }
}

/// The list in `field`. An empty Lua table can arrive as an object.
fn list_field<'a>(
    object: &'a serde_json::Map<String, JsonValue>,
    field: &str,
) -> anyhow::Result<Option<&'a [JsonValue]>> {
    match object.get(field) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::Array(items)) => Ok(Some(items)),
        Some(JsonValue::Object(items)) if items.is_empty() => Ok(Some(&[])),
        Some(_) => anyhow::bail!("styled line '{field}' must be an array"),
    }
}

/// Parse styled-row spans, or return `None` when the object has no spans.
fn parse_styled_line_spans(
    object: &serde_json::Map<String, JsonValue>,
) -> anyhow::Result<Option<Vec<Span>>> {
    let Some(spans) = list_field(object, "spans")? else {
        return Ok(None);
    };
    spans
        .iter()
        .enumerate()
        .map(|(index, span)| parse_span(span, format_args!("styled line span {index}")))
        .collect::<anyhow::Result<Vec<_>>>()
        .map(Some)
}

fn finish_styled_line(object: &serde_json::Map<String, JsonValue>, spans: Vec<Span>) -> StyledLine {
    let mut line = StyledLine::new(spans)
        .with_alignment(parse_alignment(object_str(object, "alignment")))
        .with_padding(parse_padding(object));
    if let Some(background) = object_str(object, "background") {
        line.background = Some(Token::new(background));
    }
    line
}

fn styled_label(object: &serde_json::Map<String, JsonValue>, text: &str) -> Option<StyledLine> {
    let token = object_str(object, "token");
    let attributes = parse_attributes(&JsonValue::Object(object.clone()));
    let background = object_str(object, "background");
    let has_style = token.is_some()
        || background.is_some()
        || attributes != Attributes::NONE
        || object.contains_key("alignment")
        || object.contains_key("padding");
    if !has_style {
        return None;
    }
    let mut span = Span::new(text.to_string(), token.map(Token::new).unwrap_or_default())
        .with_attributes(attributes);
    if let Some(background) = background {
        span.background = Some(Token::new(background));
    }
    let mut line = StyledLine::new(vec![span])
        .with_alignment(parse_alignment(object_str(object, "alignment")))
        .with_padding(parse_padding(object));
    if let Some(background) = background {
        line.background = Some(Token::new(background));
    }
    Some(line)
}

/// The registered views after those Mote draws itself.
pub fn with_native_views<'a>(
    ids: impl Iterator<Item = &'a str>,
    registered: Vec<ViewRegistration>,
) -> Vec<ViewRegistration> {
    let native = ids.map(|id| ViewRegistration {
        owner: NATIVE_OWNER.to_string(),
        view_id: id.to_string(),
        area: "above-composer".to_string(),
        focusable: false,
        when: ViewWhen::Always,
        data: Vec::new(),
        export: String::new(),
    });
    native.chain(registered).collect()
}

/// What stands in the place of a view that failed to draw.
fn failure_row(key: &ViewKey, fault: &Fault, width: usize) -> StyledLine {
    let reason = match fault {
        Fault::Extension { message, .. } | Fault::Invalid(message) => message.clone(),
        fault => format!("{fault:?}"),
    };
    let reason = reason.lines().next().unwrap_or_default();
    let reason = reason.strip_prefix("runtime error: ").unwrap_or(reason);
    // Of the place in a file, its name is enough here.
    let reason = match reason.split_once(": ") {
        Some((place, _)) => match place.rfind('/') {
            Some(slash) if place.contains(':') => &reason[slash + 1..],
            _ => reason,
        },
        None => reason,
    };
    let text = sanitize_text(&format!(" {key} failed to draw: {reason}"));
    let text = super::styled::truncate_text(&text, width.max(1), true);
    StyledLine::new(vec![Span::new(text, Token::new(tokens::ERROR))])
}

fn interpret(
    tree: &JsonValue,
    key: &ViewKey,
    width: usize,
    max_height: Option<usize>,
) -> anyhow::Result<Interpreted> {
    let mut out = Interpreted::default();
    walk(
        tree,
        None,
        None,
        false,
        key,
        width.max(1),
        max_height,
        &mut out,
    )?;
    out.targets.sort_by_key(|target| target.row);
    out.selected = out.selected.filter(|selected| {
        out.targets
            .iter()
            .any(|target| &target.target_id == selected)
    });
    Ok(out)
}

fn row_capacity(max_height: Option<usize>, out: &Interpreted) -> usize {
    max_height.map_or(usize::MAX, |cap| cap.saturating_sub(out.rows.len()))
}

fn emit_line(
    text: &str,
    styled: Option<StyledLine>,
    width: usize,
    max_height: Option<usize>,
    capture_label: bool,
    out: &mut Interpreted,
) {
    let remaining = row_capacity(max_height, out);
    if remaining == 0 {
        return;
    }
    match styled {
        Some(line) => {
            for (index, row) in wrap_styled_line_capped(&line, width, remaining)
                .into_iter()
                .enumerate()
            {
                out.rows.push(row.plain_text());
                out.styled_rows.push(row);
                out.labels
                    .push((index == 0 && capture_label).then(|| text.to_string()));
            }
        }
        None => {
            for (index, row) in wrap_line_capped(text, width, remaining)
                .into_iter()
                .enumerate()
            {
                out.styled_rows.push(StyledLine::plain(row.clone()));
                out.rows.push(row);
                out.labels
                    .push((index == 0 && capture_label).then(|| text.to_string()));
            }
        }
    }
}

/// Parsed UI rows and their complete measured size. `lines` contains only
/// materialized rows when a bounded parse is requested.
pub(crate) struct ParsedUiLines {
    pub lines: Vec<StyledLine>,
    pub total_lines: usize,
    pub text_bytes: usize,
}

/// Parse a UI hook's structured return value into typed [`StyledLine`]s.
/// Malformed data is reported so the bridge can emit a diagnostic and show a
/// readable fallback instead of silently dropping part of the interface.
pub fn parse_ui_lines(value: &JsonValue) -> anyhow::Result<Vec<StyledLine>> {
    Ok(parse_ui_lines_bounded(value, usize::MAX, usize::MAX)?.lines)
}

pub(crate) fn parse_ui_lines_bounded(
    value: &JsonValue,
    max_lines: usize,
    max_bytes: usize,
) -> anyhow::Result<ParsedUiLines> {
    let mut parsed = ParsedUiLines {
        lines: Vec::new(),
        total_lines: 0,
        text_bytes: 0,
    };
    collect_style_lines(value, &mut parsed, max_lines, max_bytes)?;
    Ok(parsed)
}

/// Parse a public helper's span list input: a span object, styled line
/// wrapper, plain string, or array of spans.
pub(crate) fn parse_spans_input(value: &JsonValue) -> anyhow::Result<Vec<Span>> {
    match value {
        JsonValue::Null => Ok(Vec::new()),
        JsonValue::String(text) => Ok(vec![Span::plain(text.clone())]),
        JsonValue::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| parse_span(item, format_args!("styled span {index}")))
            .collect(),
        JsonValue::Object(object) => {
            if let Some(spans) = object.get("spans") {
                parse_spans_input(spans)
            } else if object.is_empty() {
                Ok(Vec::new())
            } else {
                parse_span(value, "styled span").map(|span| vec![span])
            }
        }
        _ => Err(anyhow::anyhow!(
            "styled spans must be a span, string, or array of spans"
        )),
    }
}

/// Parse diff rows for `mote.ui.format_diff_rows`.
pub(crate) fn parse_diff_row_formats(
    value: &JsonValue,
) -> anyhow::Result<Vec<super::styled::DiffRowFormat>> {
    let rows = value.as_array().context("diff rows must be an array")?;
    let mut parsed = Vec::with_capacity(rows.len());
    for (row_index, row) in rows.iter().enumerate() {
        let object = row
            .as_object()
            .with_context(|| format!("diff row {row_index} must be an object"))?;
        let number = match object.get("number") {
            Some(JsonValue::Number(number)) => number
                .as_i64()
                .or_else(|| number.as_u64().map(|value| value as i64))
                .or_else(|| number.as_f64().map(|value| value.floor() as i64))
                .unwrap_or(1),
            _ => 1,
        }
        .max(0) as usize;
        let sign = object
            .get("sign")
            .and_then(JsonValue::as_str)
            .and_then(|text| text.chars().next())
            .unwrap_or(' ');
        let mut spans = Vec::new();
        let mut changed = Vec::new();
        match object.get("spans") {
            Some(JsonValue::Array(items)) => {
                for (span_index, item) in items.iter().enumerate() {
                    let span =
                        parse_span(item, format_args!("diff row {row_index} span {span_index}"))?;
                    changed.push(
                        item.get("changed")
                            .and_then(JsonValue::as_bool)
                            .unwrap_or(false),
                    );
                    spans.push(span);
                }
            }
            Some(other) if !other.is_null() => {
                spans = parse_spans_input(other)?;
                changed.resize(spans.len(), false);
            }
            _ => {
                if let Some(text) = object_str(object, "text") {
                    spans.push(Span::plain(text.to_string()));
                    changed.push(false);
                }
            }
        }
        parsed.push(super::styled::DiffRowFormat {
            number,
            sign,
            spans,
            changed,
        });
    }
    Ok(parsed)
}

fn push_style_line(
    parsed: &mut ParsedUiLines,
    text_bytes: usize,
    max_lines: usize,
    max_bytes: usize,
    make: impl FnOnce() -> StyledLine,
) {
    parsed.total_lines = parsed.total_lines.saturating_add(1);
    parsed.text_bytes = parsed.text_bytes.saturating_add(text_bytes);
    if parsed.total_lines <= max_lines && parsed.text_bytes <= max_bytes {
        parsed.lines.push(make());
    }
}

fn collect_style_lines(
    value: &JsonValue,
    parsed: &mut ParsedUiLines,
    max_lines: usize,
    max_bytes: usize,
) -> anyhow::Result<()> {
    match value {
        JsonValue::Null => Err(anyhow::anyhow!("ui component returned nil")),
        JsonValue::Bool(_) => Err(anyhow::anyhow!("ui component returned a boolean")),
        JsonValue::Number(number) => {
            let text = number.to_string();
            push_style_line(parsed, text.len(), max_lines, max_bytes, || {
                StyledLine::plain(text)
            });
            Ok(())
        }
        JsonValue::String(text) => {
            for line in text.split('\n') {
                push_style_line(parsed, line.len(), max_lines, max_bytes, || {
                    StyledLine::plain(line)
                });
            }
            Ok(())
        }
        JsonValue::Array(items) => {
            for item in items {
                collect_style_lines(item, parsed, max_lines, max_bytes)?;
            }
            Ok(())
        }
        JsonValue::Object(object) => {
            known_fields(object, "a row", &NODE_FIELDS)?;
            if let Some(spans) = parse_styled_line_spans(object)? {
                let text_bytes = spans.iter().map(|span| span.text.len()).sum();
                push_style_line(parsed, text_bytes, max_lines, max_bytes, || {
                    finish_styled_line(object, spans)
                });
                return Ok(());
            }
            if let Some(lines) = list_field(object, "lines")? {
                for line in lines {
                    collect_style_lines(line, parsed, max_lines, max_bytes)?;
                }
                return Ok(());
            }
            let kind = object_str(object, "type").unwrap_or_default();
            if kind == "blank" {
                push_style_line(parsed, 0, max_lines, max_bytes, || {
                    StyledLine::plain(String::new())
                });
                return Ok(());
            }
            if let Some(label) = object_str(object, "text") {
                let mut text = label.to_string();
                if let Some(status) = object_str(object, "status")
                    && !text.contains(status)
                {
                    text.push_str("  ");
                    text.push_str(status);
                }
                for part in text.split('\n') {
                    push_style_line(parsed, part.len(), max_lines, max_bytes, || {
                        styled_label(object, part).unwrap_or_else(|| StyledLine::plain(part))
                    });
                }
                return Ok(());
            }
            if object.is_empty() || kind == "empty" {
                return Ok(());
            }
            Err(anyhow::anyhow!(
                "styled line object needs spans, text, lines or the type blank"
            ))
        }
    }
}

fn walk(
    value: &JsonValue,
    inherited_action: Option<String>,
    parent_id: Option<&str>,
    has_target_ancestor: bool,
    key: &ViewKey,
    width: usize,
    max_height: Option<usize>,
    out: &mut Interpreted,
) -> anyhow::Result<()> {
    match value {
        JsonValue::Null | JsonValue::Bool(_) => {}
        JsonValue::Number(number) => {
            if row_capacity(max_height, out) > 0 {
                emit_line(
                    &number.to_string(),
                    None,
                    width,
                    max_height,
                    has_target_ancestor,
                    out,
                );
            }
        }
        JsonValue::String(text) => {
            for line in text.split('\n') {
                emit_line(line, None, width, max_height, has_target_ancestor, out);
            }
        }
        JsonValue::Array(items) => {
            for item in items {
                walk(
                    item,
                    inherited_action.clone(),
                    parent_id,
                    has_target_ancestor,
                    key,
                    width,
                    max_height,
                    out,
                )?;
            }
        }
        JsonValue::Object(object) => {
            known_fields(object, "a row", &NODE_FIELDS)?;
            if out.selected.is_none() {
                out.selected = object_str(object, "selected").map(str::to_string);
            }
            let own_id = object_str(object, "id").map(str::to_string);
            let own_action = object.get("action").and_then(action_name);
            let action_ctx = own_action.clone().or_else(|| inherited_action.clone());
            let child_parent = own_id.as_deref().or(parent_id);
            let capture_label = has_target_ancestor || own_id.is_some();
            let kind = object_str(object, "type").unwrap_or_default();
            let start = out.rows.len();

            if let Some(spans) = parse_styled_line_spans(object)? {
                if row_capacity(max_height, out) > 0 {
                    let styled = finish_styled_line(object, spans);
                    let label = styled.plain_text();
                    emit_line(&label, Some(styled), width, max_height, capture_label, out);
                    if let Some(id) = own_id
                        && out.rows.len() > start
                    {
                        out.targets.push(PointerTarget {
                            view: key.clone(),
                            target_id: id,
                            action: own_action.or(action_ctx),
                            row: start,
                            label,
                            parent_id: parent_id.map(str::to_string),
                        });
                    }
                }
                return Ok(());
            }

            if kind == "blank" {
                emit_line("", None, width, max_height, capture_label, out);
            }
            if let Some(label) = object_str(object, "text")
                && row_capacity(max_height, out) > 0
            {
                let mut line = label.to_string();
                if let Some(status) = object_str(object, "status")
                    && !line.contains(status)
                {
                    line.push_str("  ");
                    line.push_str(status);
                }
                let label_style = styled_label(object, &line);
                for part in label.split('\n') {
                    if row_capacity(max_height, out) == 0 {
                        break;
                    }
                    let plain = if part == label { &line } else { part };
                    let styled = if part == label {
                        label_style.clone()
                    } else {
                        styled_label(object, part)
                    };
                    emit_line(plain, styled, width, max_height, capture_label, out);
                }
            }
            if let Some(lines) = list_field(object, "lines")? {
                for item in lines {
                    walk(
                        item,
                        action_ctx.clone(),
                        child_parent,
                        capture_label,
                        key,
                        width,
                        max_height,
                        out,
                    )?;
                }
            }
            if out.rows.len() == start
                && let Some(field_value) = object.get("value")
            {
                match field_value {
                    JsonValue::String(text) => {
                        emit_line(text, None, width, max_height, capture_label, out);
                    }
                    JsonValue::Number(number) if row_capacity(max_height, out) > 0 => {
                        emit_line(
                            &number.to_string(),
                            None,
                            width,
                            max_height,
                            capture_label,
                            out,
                        );
                    }
                    _ => {}
                }
            }
            if let Some(id) = own_id
                && out.rows.len() > start
            {
                out.targets.push(PointerTarget {
                    view: key.clone(),
                    target_id: id,
                    action: own_action.or(action_ctx),
                    row: start,
                    label: out.labels[start].clone().unwrap_or_default(),
                    parent_id: parent_id.map(str::to_string),
                });
            }
        }
    }
    Ok(())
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
    shown: Option<JsonValue>,
}

struct CacheEntry {
    key: CacheKey,
    snapshot: ViewSnapshot,
    rows: Vec<String>,
    styled_rows: Vec<StyledLine>,
    targets: Vec<PointerTarget>,
    selected: Option<String>,
}

/// Owns extension-view registrations (in layout order), cached
/// output, focus, and the live tool group. See module docs for the
/// frame contract the (later) loop wiring drives.
#[derive(Default)]
pub struct ViewManager {
    /// Set by `mote.ui.request_refresh("<status>")` until the frontend
    /// reads it with [`ViewManager::take_status_refresh`].
    status_refresh: bool,
    registrations: BTreeMap<ViewKey, ViewRegistration>,
    order: Vec<ViewKey>,
    cache: BTreeMap<ViewKey, CacheEntry>,
    displayed: BTreeMap<ViewKey, DisplayedView>,
    focus: FocusOwner,
    action_state: crate::contracts::ActionState,
    /// The composer's text, which every action is told.
    draft: String,
    tools: ToolGroupTracker,
}

impl ViewManager {
    /// Whether the footer was asked to refresh since the last call.
    pub fn take_status_refresh(&mut self) -> bool {
        std::mem::take(&mut self.status_refresh)
    }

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

    /// The registrations were swapped by `mote.ui.set_look`: every cached row
    /// is stale, even under a view ID both looks use, and the views draw in
    /// registration order again.
    pub fn restyle(&mut self, registrations: &[ViewRegistration]) {
        self.invalidate_all();
        self.reset_tool_style_cache();
        self.sync_registrations(registrations);
        self.order.sort_by_key(|key| {
            registrations
                .iter()
                .position(|view| ViewKey::from_registration(view) == *key)
        });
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

    // -- focus ---------------------------------------------------------

    pub fn focus(&self) -> &FocusOwner {
        &self.focus
    }

    /// The focused view's key (the composer's routing input), if a
    /// view/component — not the composer — has focus.
    pub fn focused_view(&self) -> Option<ViewKey> {
        self.focus.view_key().cloned()
    }

    /// The state that shortcut conditions are checked against.
    pub fn set_action_state(&mut self, state: crate::contracts::ActionState) {
        self.action_state = state;
    }

    pub fn set_draft(&mut self, draft: &str) {
        if self.draft != draft {
            self.draft = draft.to_string();
        }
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
        // A view that draws nothing cannot be seen to have the keys.
        if let FocusOwner::View(key) = &self.focus
            && self
                .displayed
                .get(key)
                .is_none_or(|view| view.rows.is_empty())
        {
            self.focus = FocusOwner::Composer;
        }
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
            // Retired: sync already repaired. Hidden: nothing to have the keys.
            if self.registrations.contains_key(&view) {
                self.focus = FocusOwner::Composer;
            }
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
        self.tools.set_gap(input.gap);
        self.tools.refresh_style(loaded).await;
        let native_ids = input.native.iter().map(|(id, _)| *id);
        self.sync_registrations(&with_native_views(native_ids, loaded.view_registrations()));
        let requests = loaded.drain_refresh_requests();
        if requests
            .iter()
            .any(|req| req.view_id == crate::extensions::host::STATUS_REFRESH_TARGET)
        {
            self.status_refresh = true;
        }
        let forced: BTreeSet<ViewKey> = requests
            .iter()
            .map(|req| ViewKey::new(req.owner.clone(), req.view_id.clone()))
            .collect();
        let generation = loaded.host.generation();

        // Tool rows precede the widgets. Both formats follow the active look.
        let styled_rows = self.tools.live_rows_styled();
        let mut frame = ViewFrame {
            rows: styled_rows.iter().map(StyledLine::plain_text).collect(),
            styled_rows,
            ..ViewFrame::default()
        };
        let mut new_displayed: BTreeMap<ViewKey, DisplayedView> = BTreeMap::new();
        let mut placements = match &input.placements {
            Some(placements) => placements.clone(),
            None => {
                let shown = |key: &&ViewKey| !input.hidden.contains(&key.to_string());
                let place = |key: &ViewKey| ViewPlacement {
                    // Mote's own rows keep the distance of any other block.
                    top: if key.owner == NATIVE_OWNER {
                        input.gap
                    } else {
                        0
                    },
                    ..ViewPlacement::plain(key.clone())
                };
                self.order.iter().filter(shown).map(place).collect()
            }
        };
        let mut placed = BTreeSet::new();
        let another = input.shown.is_some();
        placements.retain(|placement| {
            let registered = self.registrations.get(&placement.key);
            registered.is_some_and(|view| view.when.holds(another))
                && placed.insert(placement.key.clone())
        });
        // The refresh requests of a hidden view are gone, so what it drew
        // before would never change again. It starts over when it is back.
        self.cache.retain(|key, _| placed.contains(key));
        for ViewPlacement {
            key,
            gap,
            top,
            max_rows,
        } in placements
        {
            let registration = self.registrations.get(&key).unwrap().clone();
            let max_height = match Place::of(&registration.area) {
                Place::InPlace => (max_rows.into_iter())
                    .chain(input.max_height_in_place)
                    .min(),
                _ => max_rows.or(input.max_height),
            };
            let focused = self.focus.view_key() == Some(&key);
            let data = input.data.get(&key).cloned().unwrap_or_else(|| json!({}));
            let cache_key = CacheKey {
                generation,
                width: input.width.max(1),
                max_height,
                theme: input.theme.clone(),
                focused,
                data: data.clone(),
                shown: input.shown.clone(),
            };
            let cached = self.cache.get(&key);
            let reuse =
                cached.is_some_and(|entry| entry.key == cache_key) && !forced.contains(&key);
            let own = (key.owner == NATIVE_OWNER)
                .then(|| input.native.iter().find(|(id, _)| *id == key.view_id))
                .flatten();
            let (mut rows, mut styled_rows, targets, selected, revision) =
                if let Some((_, own)) = own {
                    let own = own.iter().take(max_height.unwrap_or(usize::MAX));
                    let own: Vec<StyledLine> = own.cloned().collect();
                    let plain = own.iter().map(StyledLine::plain_text).collect();
                    (plain, own, Vec::new(), None, None)
                } else if reuse {
                    let entry = self.cache.get(&key).unwrap();
                    frame.reused.push(key.clone());
                    (
                        entry.rows.clone(),
                        entry.styled_rows.clone(),
                        entry.targets.clone(),
                        entry.selected.clone(),
                        Some(entry.snapshot.revision),
                    )
                } else {
                    let mut arg = json!({
                        "width": input.width.max(1),
                        "height": max_height.unwrap_or(0),
                        "theme": input.theme,
                        "now_ms": input.now_ms,
                        "focused": focused,
                        "owner": key.owner,
                        "view": key.view_id,
                        "data": data,
                    });
                    if let Some(shown) = &input.shown {
                        arg["shown"] = shown.clone();
                    }
                    let drawn = loaded
                        .refresh_view(&key.owner, &key.view_id, vec![arg], None)
                        .await
                        .and_then(|snapshot| {
                            let interpreted =
                                interpret(&snapshot.tree, &key, input.width.max(1), max_height)
                                    .map_err(|error| {
                                        Fault::extension(&key.owner, format!("{error:#}"))
                                    })?;
                            Ok((snapshot, interpreted))
                        });
                    match drawn {
                        Ok((snapshot, interpreted)) => {
                            frame.rendered.push(key.clone());
                            let Interpreted {
                                rows,
                                styled_rows,
                                targets,
                                selected,
                                ..
                            } = interpreted;
                            self.cache.insert(
                                key.clone(),
                                CacheEntry {
                                    key: cache_key,
                                    snapshot: snapshot.clone(),
                                    rows: rows.clone(),
                                    styled_rows: styled_rows.clone(),
                                    targets: targets.clone(),
                                    selected: selected.clone(),
                                },
                            );
                            (
                                rows,
                                styled_rows,
                                targets,
                                selected,
                                Some(snapshot.revision),
                            )
                        }
                        Err(fault) => {
                            if !matches!(fault, Fault::Cancelled) {
                                frame
                                    .warnings
                                    .push(format!("view {key} failed to render: {fault:?}"));
                            }
                            match self.cache.get(&key) {
                                // It was stopped, by a reload for example.
                                Some(entry) if matches!(fault, Fault::Cancelled) => {
                                    frame.reused.push(key.clone());
                                    (
                                        entry.rows.clone(),
                                        entry.styled_rows.clone(),
                                        entry.targets.clone(),
                                        entry.selected.clone(),
                                        Some(entry.snapshot.revision),
                                    )
                                }
                                _ => {
                                    self.cache.remove(&key);
                                    // A row in its place says so until it draws
                                    // again. The composer stays usable.
                                    let failed = match Place::of(&registration.area) {
                                        Place::InPlace => Vec::new(),
                                        _ => vec![failure_row(&key, &fault, input.width)],
                                    };
                                    let plain = failed.iter().map(StyledLine::plain_text).collect();
                                    (plain, failed, Vec::new(), None, None)
                                }
                            }
                        }
                    }
                };
            let place = Place::of(&registration.area);
            let first = frame
                .views
                .iter()
                .all(|view| view.rows.is_empty() || view.place() != place);
            let mut targets = targets;
            let mut input_field = None;
            if place == Place::InPlace && !first {
                rows.clear();
                styled_rows.clear();
                targets.clear();
            } else if place == Place::InPlace && !rows.is_empty() {
                let tree = self.cache.get(&key).map(|entry| &entry.snapshot.tree);
                match tree.map_or(Ok(None), ViewInput::parse) {
                    Ok(found) => input_field = found,
                    Err(problem) => frame.warnings.push(format!("view {key}: {problem:#}")),
                }
            }
            let gap = if rows.is_empty() || (first && place != Place::Above) {
                0
            } else if first {
                let blank = rows.iter().take_while(|row| row.is_empty()).count();
                top.saturating_sub(blank)
            } else {
                gap
            };
            rows.splice(0..0, vec![String::new(); gap]);
            styled_rows.splice(0..0, vec![StyledLine::default(); gap]);
            // Pointers carry their view; cached targets already do.
            let targets: Vec<PointerTarget> = targets
                .into_iter()
                .map(|mut target| {
                    target.view = key.clone();
                    target.row += gap;
                    target
                })
                .collect();
            let displayed = DisplayedView {
                key: key.clone(),
                area: registration.area.clone(),
                rows,
                styled_rows,
                revision,
                selected_target: selected,
                pointer_targets: targets,
                focused,
                input: input_field,
            };
            if displayed.place() == Place::Above {
                frame.rows.extend(displayed.rows.iter().cloned());
                frame
                    .styled_rows
                    .extend(displayed.styled_rows.iter().cloned());
            }
            frame.views.push(displayed.clone());
            new_displayed.insert(key, displayed);
        }
        self.displayed = new_displayed;
        self.repair_focus_after_render();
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
        mut arg: JsonValue,
    ) -> ActionOutcome {
        arg["draft"] = json!(self.draft);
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
        let actions = applicable_actions(loaded, &self.action_state);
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
        let actions = applicable_actions(loaded, &self.action_state);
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

    pub fn set_clock(&mut self, clock: Arc<dyn Clock>) {
        self.tools.set_clock(clock);
    }

    /// Ctrl+O: the open tool group and later live output follow the mode.
    pub fn set_expanded(&mut self, expanded: bool) {
        self.tools.set_expanded(expanded);
        self.invalidate_all();
    }

    /// Continue the tool calls `previous` was still waiting for.
    pub fn carry_unresolved(&mut self, previous: &ViewManager) {
        self.tools.carry_unresolved(&previous.tools);
    }

    /// Retain active calls/groups but discard hook headers for a changed host.
    pub fn reset_tool_style_cache(&mut self) {
        self.tools.reset_style_cache();
    }

    pub fn feed_tool_record(&mut self, record: &Record) -> bool {
        self.tools.feed_record(record)
    }

    pub async fn refresh_tool_style(&mut self, loaded: &Loaded) {
        self.tools.refresh_style(loaded).await;
    }

    pub async fn on_tool_separate_styled_loaded(
        &mut self,
        loaded: &Loaded,
        call: CallActivity,
    ) -> Vec<crate::terminal::frontend::styled::StyledLine> {
        self.tools
            .on_separate_call_styled_loaded(loaded, call)
            .await
    }

    pub async fn on_assistant_text_styled_loaded(
        &mut self,
        loaded: &Loaded,
        text: &str,
    ) -> Vec<crate::terminal::frontend::styled::StyledLine> {
        self.tools
            .on_assistant_text_styled_loaded(loaded, text)
            .await
    }

    pub async fn on_turn_end_styled_loaded(
        &mut self,
        loaded: &Loaded,
    ) -> Vec<crate::terminal::frontend::styled::StyledLine> {
        self.tools.on_turn_end_styled_loaded(loaded).await
    }

    pub async fn drain_tool_live_rows_styled(
        &mut self,
        loaded: &Loaded,
    ) -> Vec<crate::terminal::frontend::styled::StyledLine> {
        self.tools.drain_live_rows_styled(loaded).await
    }

    /// Record a call; returns any rows committed by closing the
    /// previous group (none for ordinary adjacent calls).
    pub fn on_tool_call(&mut self, call: CallActivity) -> Vec<String> {
        self.tools.on_call(call)
    }

    pub fn on_tool_call_styled(
        &mut self,
        call: CallActivity,
    ) -> Vec<crate::terminal::frontend::styled::StyledLine> {
        self.tools.on_call_styled(call)
    }

    pub fn seed_tool_calls(&mut self, calls: &[CallActivity]) {
        self.tools.seed_calls(calls);
    }

    /// Visible assistant text: commit the returned group rows
    /// before showing the text.
    pub fn on_assistant_text(&mut self, text: &str) -> Vec<String> {
        self.tools.on_assistant_text(text)
    }

    pub fn on_assistant_text_styled(
        &mut self,
        text: &str,
    ) -> Vec<crate::terminal::frontend::styled::StyledLine> {
        self.tools.on_assistant_text_styled(text)
    }

    pub fn on_turn_end(&mut self) -> Vec<String> {
        self.tools.on_turn_end()
    }

    pub fn on_turn_end_styled(&mut self) -> Vec<crate::terminal::frontend::styled::StyledLine> {
        self.tools.on_turn_end_styled()
    }

    pub fn tool_live_rows(&self) -> Vec<String> {
        self.tools.live_rows()
    }

    pub fn tool_live_rows_styled(&self) -> Vec<crate::terminal::frontend::styled::StyledLine> {
        self.tools.live_rows_styled()
    }
}

// Keep the host's refresh DTO reachable from this module's docs.
fn _refresh_request_shape(req: &RefreshRequest) -> (String, String) {
    (req.owner.clone(), req.view_id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{CallState, Outcome, Reply, Status};
    use crate::extensions::host::load;

    fn key(owner: &str, view: &str) -> ViewKey {
        ViewKey::new(owner, view)
    }

    fn input(width: usize) -> ViewFrameInput {
        ViewFrameInput::new(width)
    }

    #[test]
    fn bounded_ui_rows_keep_exact_totals_without_materializing_overflow() {
        let rows = json!(["first", {"spans": [{"text": "second", "token": "accent"}]}, "third"]);
        let parsed = parse_ui_lines_bounded(&rows, 1, 100).unwrap();
        assert_eq!(parsed.total_lines, 3);
        assert_eq!(parsed.text_bytes, 16);
        assert_eq!(parsed.lines.len(), 1);
        assert_eq!(parsed.lines[0].plain_text(), "first");

        let parsed = parse_ui_lines_bounded(&json!(["aa", "bb"]), 10, 3).unwrap();
        assert_eq!(parsed.total_lines, 2);
        assert_eq!(parsed.text_bytes, 4);
        assert_eq!(parsed.lines.len(), 1);
    }

    #[test]
    fn bounded_ui_rows_still_report_invalid_data_after_overflow() {
        let value = json!(["first", "second", {"spans": [{"token": "accent"}]}]);
        let error = match parse_ui_lines_bounded(&value, 1, 100) {
            Ok(_) => panic!("invalid row after overflow should fail validation"),
            Err(error) => error,
        };
        assert!(
            error
                .to_string()
                .contains("styled line span 0 needs text or a string")
        );
    }

    const TWO_WIDGETS: &str = r#"return { setup = function()
        local chart_renders, spin_renders = 0, 0
        mote.ui.register_view({ id = "chart", area = "main", focusable = true,
            render = function(arg)
                chart_renders = chart_renders + 1
                local d = arg.data or {}
                return { lines = { "chart#" .. chart_renders .. " v=" .. tostring(d.value)
                    .. " w=" .. tostring(arg.width) .. " th=" .. tostring(arg.theme)
                    .. " f=" .. tostring(arg.focused) } }
            end })
        mote.ui.register_view({ id = "spinner", area = "main", focusable = false,
            render = function(arg)
                spin_renders = spin_renders + 1
                local d = arg.data or {}
                return { lines = { "spin#" .. spin_renders .. " frame=" .. tostring(d.frame) } }
            end })
        mote.ui.register_action("tick", function()
            mote.ui.request_refresh("spinner")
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
        mote.ui.register_view({ id = "dock", area = "main", focusable = true,
            render = function(arg)
                local rows = {}
                for _, job in ipairs(jobs(arg)) do
                    rows[#rows + 1] = { id = job.key, text = job.label, status = job.status }
                end
                return { text = "Work Dock",
                    selected = (arg.data or {}).selected, action = "inspect", lines = rows }
            end })
        mote.ui.register_action("inspect", function(arg)
            inspect_calls = inspect_calls + 1
            last_arg = arg
            local wanted = arg and arg.target_id
            if type(wanted) ~= "string" then return "none" end
            for _, job in ipairs(jobs(arg)) do end
            inspected[#inspected + 1] = wanted
            return wanted
        end, { view = "dock", shortcut = "enter", priority = 1 })
        mote.ui.register_action("open-dock", function(arg)
            inspected[#inspected + 1] = "opened"
            return "opened"
        end, { scope = "global", shortcut = "enter", priority = 1 })
        mote.ui.register_action("state", function()
            return { inspected = inspected, calls = inspect_calls, last_target = last_arg and last_arg.target_id }
        end, { scope = "global" })
    end }"#;

    #[test]
    fn bounded_view_interpretation_skips_hidden_rows_but_validates_them() {
        let mut items = vec![json!({"id": "visible", "text": "shown"})];
        items.extend((0..10_000).map(|index| json!({"text": format!("hidden {index}")})));
        let tree = json!({"selected": "visible", "lines": items});
        let interpreted = interpret(&tree, &key("test", "view"), 80, Some(1)).unwrap();
        assert_eq!(interpreted.rows, ["shown"]);
        assert_eq!(interpreted.styled_rows.len(), 1, "constructed rows");
        assert_eq!(interpreted.targets.len(), 1);
        assert_eq!(interpreted.targets[0].target_id, "visible");
        assert_eq!(interpreted.selected.as_deref(), Some("visible"));

        let hidden_selection = json!({
            "selected": "hidden-0",
            "lines": [{"id": "visible", "text": "shown"}, {"id": "hidden-0", "text": "hidden"}]
        });
        let interpreted = interpret(&hidden_selection, &key("test", "view"), 80, Some(1)).unwrap();
        assert_eq!(interpreted.targets.len(), 1);
        assert_eq!(interpreted.selected, None);

        let malformed = json!(["shown", {"unknown": true}]);
        assert!(interpret(&malformed, &key("test", "view"), 80, Some(1)).is_err());
    }

    #[test]
    fn bounded_view_interpretation_caps_plain_and_styled_wrapping() {
        let plain = "x".repeat(100_000);
        let plain_tree = json!({"id": "plain", "text": plain});
        let plain_rows = interpret(&plain_tree, &key("test", "view"), 4, Some(2)).unwrap();
        assert_eq!(plain_rows.rows.len(), 2, "constructed plain rows");
        assert_eq!(plain_rows.targets[0].row, 0);

        let styled_tree =
            json!({"id": "styled", "spans": [{"text": "y".repeat(100_000), "token": "accent"}]});
        let styled_rows = interpret(&styled_tree, &key("test", "view"), 4, Some(2)).unwrap();
        assert_eq!(styled_rows.rows.len(), 2, "constructed styled rows");
        assert_eq!(styled_rows.styled_rows.len(), 2, "materialized styled rows");
        assert_eq!(styled_rows.targets[0].row, 0);
    }

    #[test]
    fn ancestor_targets_attach_after_descendants_to_their_first_displayed_row() {
        let tree = json!({
            "id": "parent", "action": "open", "selected": "parent",
            "lines": [{"id": "child", "text": "child", "action": "choose"}]
        });
        let interpreted = interpret(&tree, &key("test", "view"), 2, Some(1)).unwrap();
        assert_eq!(
            interpreted
                .targets
                .iter()
                .map(|target| target.target_id.as_str())
                .collect::<Vec<_>>(),
            ["child", "parent"]
        );
        assert_eq!(interpreted.targets[0].action.as_deref(), Some("choose"));
        assert_eq!(interpreted.targets[1].action.as_deref(), Some("open"));
        assert_eq!(interpreted.targets[0].label, "child");
        assert_eq!(interpreted.targets[1].label, "child");
        assert_eq!(interpreted.selected.as_deref(), Some("parent"));
    }

    #[test]
    fn a_row_runs_only_what_its_action_field_names() {
        let row = |field: &str| {
            let tree = json!({ field: "inspect", "lines": [{ "id": "a", "text": "A" }] });
            let interpreted = interpret(&tree, &key("test", "view"), 80, None)?;
            anyhow::Ok(
                interpreted
                    .targets
                    .iter()
                    .map(|target| target.action.clone())
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(row("action").unwrap(), [Some("inspect".to_string())]);
        for field in ["activate", "on_activate", "rows", "key"] {
            let error = row(field).unwrap_err().to_string();
            assert!(
                error.contains(&format!("unknown field \"{field}\"")),
                "{error}"
            );
        }
    }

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
            "mote.ui.register_action(\"state\"",
            r#"mote.ui.register_action("inspect-again", function(arg) return "again" end,
                { view = "dock", shortcut = "Enter", priority = 1 })
            mote.ui.register_action("state""#,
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

    /// Session effort control double: counts cycles and walks a fixed
    /// route (low, medium, high) so the bundled action can be driven
    /// without a provider.
    struct FakeEffort {
        cycles: std::sync::atomic::AtomicUsize,
        selected: std::sync::Mutex<crate::effort::EffortLevel>,
    }

    impl FakeEffort {
        fn levels() -> Vec<crate::effort::EffortLevel> {
            use crate::effort::EffortLevel::*;
            vec![Low, Medium, High]
        }
        fn status_value(&self) -> crate::contracts::EffortStatus {
            let selected = *self.selected.lock().unwrap();
            crate::contracts::EffortStatus {
                state: crate::contracts::EffortState {
                    selected: crate::effort::EffortChoice::Level(selected),
                    pending: None,
                    active: None,
                },
                support: crate::effort::EffortSupport::validated(Self::levels()).unwrap(),
                next: crate::effort::ResolvedEffort {
                    requested: crate::effort::EffortChoice::Level(selected),
                    effective: Some(selected),
                    native: crate::effort::NativeEffort::Level(selected),
                    output_reserve: 0,
                    adjustment: None,
                },
            }
        }
    }

    impl crate::contracts::EffortControl for FakeEffort {
        fn status(
            &self,
        ) -> crate::contracts::Pending<'_, crate::contracts::ResultOf<crate::contracts::EffortStatus>>
        {
            Box::pin(async move { Ok(self.status_value()) })
        }
        fn set(
            &self,
            _choice: crate::effort::EffortChoice,
        ) -> crate::contracts::Pending<'_, crate::contracts::ResultOf<crate::contracts::EffortChange>>
        {
            Box::pin(async move { Ok(crate::contracts::EffortChange::Unchanged) })
        }
        fn cycle(
            &self,
        ) -> crate::contracts::Pending<'_, crate::contracts::ResultOf<crate::contracts::EffortChange>>
        {
            Box::pin(async move {
                self.cycles
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut selected = self.selected.lock().unwrap();
                let levels = Self::levels();
                let index = levels
                    .iter()
                    .position(|level| level == &*selected)
                    .unwrap_or(0);
                *selected = levels[(index + 1) % levels.len()];
                Ok(crate::contracts::EffortChange::Recorded(1))
            })
        }
    }

    #[tokio::test]
    async fn bundled_shift_tab_cycles_exactly_once_through_the_global_action_path() {
        let source = include_str!("../../bundled/effort/init.lua");
        let loaded = load(None, vec![("bundled.effort".into(), source.into())])
            .await
            .unwrap();
        let fake = Arc::new(FakeEffort {
            cycles: std::sync::atomic::AtomicUsize::new(0),
            selected: std::sync::Mutex::new(crate::effort::EffortLevel::Medium),
        });
        let factory_fake = fake.clone();
        loaded.set_action_services(Arc::new(move || {
            let mut services = crate::runtime::HostServices::new(
                1,
                crate::contracts::CancelToken::new(),
                Arc::new(crate::contracts::CharEstimator),
            );
            services.effort = Some(factory_fake.clone());
            services
        }));
        let actions = loaded.action_registrations();
        let shift_tab: Vec<_> = actions
            .iter()
            .filter(|action| action.shortcut.as_deref() == Some("shift+tab"))
            .collect();
        assert_eq!(shift_tab.len(), 1, "one bundled Shift+Tab binding");
        assert_eq!(shift_tab[0].owner, "bundled.effort");
        assert_eq!(shift_tab[0].scope, ActionScope::Global);

        let manager = ViewManager::new();
        match manager.invoke_global_for_key(&loaded, "shift+tab").await {
            ActionOutcome::Invoked { result, .. } => {
                assert_eq!(result, json!(null), "the plugin returns nothing");
            }
            other => panic!("expected the bundled action to run, got {other:?}"),
        }
        assert_eq!(fake.cycles.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            *fake.selected.lock().unwrap(),
            crate::effort::EffortLevel::High
        );
        // The notice waits for the settle timer, then posts once.
        let timers = loaded.take_after_requests();
        assert_eq!(timers.len(), 1, "one settle timer per press");
        assert_eq!(timers[0].key, "effort");
        assert_eq!(timers[0].delay_ms, 400);
        assert!(
            loaded.take_notices().is_empty(),
            "nothing before the settle"
        );
        loaded.run_after(&timers[0]).await.unwrap();
        let notices = loaded.take_notices();
        assert_eq!(notices.len(), 1, "one settled notice");
        assert_eq!(notices[0].text, "effort high");
    }

    #[tokio::test]
    async fn bundled_shift_tab_explains_a_fixed_route_and_changes_nothing() {
        let source = include_str!("../../bundled/effort/init.lua");
        let loaded = load(None, vec![("bundled.effort".into(), source.into())])
            .await
            .unwrap();
        struct Fixed;
        impl crate::contracts::EffortControl for Fixed {
            fn status(
                &self,
            ) -> crate::contracts::Pending<
                '_,
                crate::contracts::ResultOf<crate::contracts::EffortStatus>,
            > {
                Box::pin(async move {
                    Ok(crate::contracts::EffortStatus {
                        state: crate::contracts::EffortState::default(),
                        support: crate::effort::EffortSupport::validated(vec![
                            crate::effort::EffortLevel::High,
                        ])
                        .unwrap(),
                        next: crate::effort::ResolvedEffort::default(),
                    })
                })
            }
            fn set(
                &self,
                _choice: crate::effort::EffortChoice,
            ) -> crate::contracts::Pending<
                '_,
                crate::contracts::ResultOf<crate::contracts::EffortChange>,
            > {
                Box::pin(async move { panic!("a fixed route must not be set") })
            }
            fn cycle(
                &self,
            ) -> crate::contracts::Pending<
                '_,
                crate::contracts::ResultOf<crate::contracts::EffortChange>,
            > {
                Box::pin(async move { panic!("a fixed route must not be cycled") })
            }
        }
        loaded.set_action_services(Arc::new(|| {
            let mut services = crate::runtime::HostServices::new(
                1,
                crate::contracts::CancelToken::new(),
                Arc::new(crate::contracts::CharEstimator),
            );
            services.effort = Some(Arc::new(Fixed));
            services
        }));
        let manager = ViewManager::new();
        match manager.invoke_global_for_key(&loaded, "shift+tab").await {
            ActionOutcome::Invoked { result, .. } => {
                assert!(
                    result.is_null(),
                    "the explanation is a notice, not a result"
                );
            }
            other => panic!("expected an explanation, got {other:?}"),
        }
        let notices = loaded.take_notices();
        assert_eq!(notices.len(), 1, "one explanation: {notices:?}");
        assert_eq!(notices[0].level, crate::contracts::NoticeLevel::Warning);
        assert!(notices[0].text.contains("available: high"), "{notices:?}");
    }

    fn call(id: &str, name: &str, state: CallState) -> CallActivity {
        CallActivity {
            id: id.into(),
            name: name.into(),
            parent: None,
            state,
            preview: None,
        }
    }

    #[test]
    fn adjacent_tools_form_one_group_closing_before_assistant_text() {
        let mut manager = ViewManager::new();
        let first = call(
            "c1",
            "read",
            CallState::Settled(Outcome::new("c1", Status::Succeeded, "contents")),
        );
        let second = call(
            "c2",
            "edit",
            CallState::Settled(Outcome::new("c2", Status::Succeeded, "patched")),
        );
        let mut child = call(
            "k1",
            "grep",
            CallState::Settled(Outcome::new("k1", Status::Succeeded, "3 hits")),
        );
        child.parent = Some("c2".into());

        assert!(manager.on_tool_call(first).is_empty());
        assert!(manager.on_tool_call(second).is_empty());
        assert!(manager.on_tool_call(child).is_empty());
        let live = manager.tool_live_rows();
        assert!(
            !live.iter().any(|r| r.contains("tool calls")),
            "native look has no group header: {live:?}"
        );
        assert!(live.iter().any(|r| r.contains("read")), "{live:?}");
        assert!(
            live.iter().any(|r| r.contains("grep")),
            "child not inspectable in live rows: {live:?}"
        );

        // Blank assistant preview does not close.
        assert!(manager.on_assistant_text("  \n").is_empty());
        assert_eq!(manager.tool_live_rows(), live);

        // Visible text closes before the text: returned rows are the
        // single committed summary, live group is gone.
        let committed = manager.on_assistant_text("Here is the explanation.");
        assert!(committed[0].contains(" • read"), "{committed:?}");
        assert!(committed.iter().any(|r| r.contains("read")));
        assert!(
            committed.iter().any(|r| r.contains("grep")),
            "{committed:?}"
        );
        assert!(manager.tool_live_rows().is_empty());

        // Later calls cannot join the committed group.
        assert!(
            manager
                .on_tool_call(call("c3", "bash", CallState::Provisional))
                .is_empty()
        );
        let live = manager.tool_live_rows();
        assert_eq!(live.len(), 1, "{live:?}");
        let committed = manager.on_turn_end();
        assert!(
            committed.iter().any(|r| r.contains("bash")),
            "{committed:?}"
        );
        assert!(manager.on_turn_end().is_empty(), "summary committed twice");
    }

    #[tokio::test]
    async fn views_render_from_their_data() {
        const OWNER: &str = "test.activity";
        let source = include_str!("../../tests/fixtures/activity_views.lua");
        let loaded = load(None, vec![(OWNER.to_string(), source.to_string())])
            .await
            .unwrap();

        let mut manager = ViewManager::new();
        let spinner = key(OWNER, "spinner");
        let queue = key(OWNER, "queue");
        let inp = input(80)
            .with_data(
                spinner.clone(),
                json!({"turn": {"active": true, "phase": "working", "step": 2}}),
            )
            .with_data(
                queue.clone(),
                json!({"queue": [{"kind": "follow_up", "text": "run the tests", "number": 1, "held": false}, {"kind": "follow_up", "text": "ship it", "number": 2, "held": false}]}),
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

        // Another step of the turn leaves the queue cached.
        let tick = input(80)
            .with_data(
                spinner.clone(),
                json!({"turn": {"active": true, "phase": "working", "step": 3}}),
            )
            .with_data(
                queue.clone(),
                json!({"queue": [{"kind": "follow_up", "text": "run the tests", "number": 1, "held": false}, {"kind": "follow_up", "text": "ship it", "number": 2, "held": false}]}),
            );
        let out = manager.update(&loaded, &tick).await;
        assert_eq!(out.rendered, vec![spinner.clone()], "{out:?}");
        assert_eq!(out.reused, vec![queue.clone()]);
        let idle = input(80)
            .with_data(spinner.clone(), json!({"turn": {"active": false}}))
            .with_data(queue.clone(), json!({"queue": []}));
        let out = manager.update(&loaded, &idle).await;
        // An idle spinner keeps its row as a blank line, so the composer
        // does not move when a turn ends. An empty queue draws nothing.
        assert_eq!(out.rows, vec![String::new()], "{:?}", out.rows);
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

    #[tokio::test]
    async fn live_group_uses_tool_group_hook_and_falls_back_when_missing() {
        const LIVE_TOOL_GROUP: &str = r#"return { setup = function()
            mote.ui.register_tool_group(function(ctx)
                local names = {}
                for _, call in ipairs(ctx.calls or {}) do
                    names[#names + 1] = call.kind .. ":" .. call.name
                end
                return { lines = {
                    { spans = { {
                        text = "group " .. tostring(#names) .. " w=" .. tostring(ctx.width)
                            .. " " .. table.concat(names, ","),
                        token = "accent"
                    } } }
                } }
            end)
        end }"#;
        let loaded = load(None, vec![("test.group".into(), LIVE_TOOL_GROUP.into())])
            .await
            .unwrap();
        let call = |id: &str, name: &str, args: JsonValue| Call {
            id: id.into(),
            name: name.into(),
            args: args.to_string(),
        };
        let mut tracker = ToolGroupTracker::new(80);
        for (id, name) in [("live-read", "read"), ("live-edit", "edit")] {
            tracker.on_call(CallActivity {
                id: id.into(),
                name: name.into(),
                parent: None,
                state: CallState::Accepted,
                preview: None,
            });
        }
        assert!(tracker.feed_record(&Record {
            pos: 1,
            entry: Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,
                text: String::new(),
                calls: vec![
                    call("live-read", "read", json!({"path": "src/a.rs"})),
                    call(
                        "live-edit",
                        "edit",
                        json!({"path": "src/b.rs", "old": "a", "new": "b"}),
                    ),
                ],
                usage: None,
                metadata: None,
            }),
        }));
        let rows = tracker.drain_live_rows_styled(&loaded).await;
        assert_eq!(
            rows.iter()
                .map(|line| line.plain_text())
                .collect::<Vec<_>>(),
            vec!["group 2 w=80 read:read,edit:edit"]
        );
        tracker.set_width(12);
        let wrapped = tracker.drain_live_rows_styled(&loaded).await;
        assert!(
            wrapped.len() > 1,
            "tool_group rows wrap to width: {wrapped:?}"
        );
        assert!(
            wrapped
                .iter()
                .all(|line| line.plain_text().trim_end().chars().count() <= 12),
            "wrapped rows fit width: {wrapped:?}"
        );

        let fallback = load(None, vec![]).await.unwrap();
        let mut tracker = ToolGroupTracker::new(80);
        tracker.on_call(CallActivity {
            id: "fallback-1".into(),
            name: "read".into(),
            parent: None,
            state: CallState::Accepted,
            preview: None,
        });
        let rows = tracker.drain_live_rows_styled(&fallback).await;
        assert_eq!(rows[0].plain_text(), " · read");
    }

    #[tokio::test]
    async fn unchanged_frames_reuse_the_open_group_for_both_row_formats() {
        let loaded = load(None, vec![]).await.unwrap();
        let mut manager = ViewManager::new();
        let shell = call(
            "s",
            "shell",
            CallState::Settled(Outcome::new("s", Status::Succeeded, "line\n".repeat(20))),
        );
        manager.on_tool_call(shell);
        let input = ViewFrameInput::new(80);
        for (expanded, expected_snapshots) in [(false, 1), (true, 2)] {
            manager.set_expanded(expanded);
            for _ in 0..2 {
                let frame = manager.update(&loaded, &input).await;
                assert_eq!(
                    frame.rows,
                    frame
                        .styled_rows
                        .iter()
                        .map(StyledLine::plain_text)
                        .collect::<Vec<_>>()
                );
                let group = manager.tools.open.as_ref().unwrap();
                assert_eq!(group.snapshot_calls.get(), expected_snapshots);
            }
        }
    }

    #[tokio::test]
    async fn clean_style_refresh_reuses_cached_open_without_rebuilding_presentations() {
        let loaded = load(None, vec![]).await.unwrap();
        let other = load(None, vec![]).await.unwrap();
        let call = Call {
            id: "clean-1".into(),
            name: "read".into(),
            args: json!({"path": "src/a.rs"}).to_string(),
        };
        let mut tracker = ToolGroupTracker::new(80);
        tracker.on_call(CallActivity {
            id: "clean-1".into(),
            name: "read".into(),
            parent: None,
            state: CallState::Accepted,
            preview: None,
        });
        assert!(tracker.feed_record(&Record {
            pos: 1,
            entry: Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,
                text: String::new(),
                calls: vec![call.clone()],
                usage: None,
                metadata: None,
            }),
        }));
        let snapshots = |tracker: &ToolGroupTracker| {
            tracker
                .open
                .as_ref()
                .expect("open group")
                .snapshot_calls
                .get()
        };

        let rows = tracker.drain_live_rows_styled(&loaded).await;
        assert_eq!(rows[0].plain_text(), " · read src/a.rs");
        let first = snapshots(&tracker);
        assert_eq!(first, 1);

        for _ in 0..4 {
            assert_eq!(
                tracker.drain_live_rows_styled(&loaded).await[0].plain_text(),
                " · read src/a.rs"
            );
        }
        assert_eq!(
            snapshots(&tracker),
            first,
            "identical clean refreshes reuse the cached styled group"
        );

        tracker.set_width(40);
        let _ = tracker.drain_live_rows_styled(&loaded).await;
        assert_eq!(snapshots(&tracker), first + 1, "width change rerenders");

        tracker.on_call(CallActivity {
            id: "clean-1".into(),
            name: "read".into(),
            parent: None,
            state: CallState::Accepted,
            preview: Some("running".into()),
        });
        let _ = tracker.drain_live_rows_styled(&loaded).await;
        assert_eq!(snapshots(&tracker), first + 2, "call change rerenders");

        let outcome = Outcome::new("clean-1", Status::Succeeded, "one\ntwo\n");
        assert!(tracker.feed_record(&Record {
            pos: 2,
            entry: Entry::Tool(outcome),
        }));
        let _ = tracker.drain_live_rows_styled(&loaded).await;
        assert_eq!(snapshots(&tracker), first + 3, "outcome change rerenders");

        let _ = tracker.drain_live_rows_styled(&other).await;
        assert_eq!(snapshots(&tracker), first + 4, "host switch rerenders");
    }

    #[test]
    fn recorded_outcome_materializes_only_linked_skipped_calls_once() {
        let call = Call {
            id: "skipped-1".into(),
            name: "read".into(),
            args: json!({"path": "src/a.rs"}).to_string(),
        };
        let assistant = Record {
            pos: 1,
            entry: Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,
                text: String::new(),
                calls: vec![call],
                usage: None,
                metadata: None,
            }),
        };

        let mut tracker = ToolGroupTracker::new(80);
        assert!(tracker.feed_record(&assistant));
        assert!(tracker.feed_record(&Record {
            pos: 2,
            entry: Entry::Tool(Outcome::new("skipped-1", Status::Cancelled, "skipped")),
        }));
        let rows = tracker.live_rows();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows[0].contains("cancelled"), "{rows:?}");
        assert!(rows[1].contains("skipped"), "{rows:?}");

        let mut tracker = ToolGroupTracker::new(80);
        tracker.on_call(CallActivity {
            id: "skipped-1".into(),
            name: "read".into(),
            parent: None,
            state: CallState::Accepted,
            preview: None,
        });
        assert!(tracker.feed_record(&assistant));
        assert!(tracker.feed_record(&Record {
            pos: 2,
            entry: Entry::Tool(Outcome::new("skipped-1", Status::Succeeded, "done")),
        }));
        assert_eq!(
            tracker
                .on_turn_end()
                .iter()
                .filter(|row| row.contains("read"))
                .count(),
            1,
            "existing activity is not duplicated"
        );

        let mut tracker = ToolGroupTracker::new(80);
        assert!(!tracker.feed_record(&Record {
            pos: 1,
            entry: Entry::Tool(Outcome::new("ghost", Status::Succeeded, "orphan")),
        }));
        assert!(tracker.on_turn_end().is_empty());
    }

    #[tokio::test]
    async fn settled_live_calls_report_injected_elapsed_without_tick_refresh() {
        use crate::terminal::frontend::clock::ManualClock;
        use crate::terminal::frontend::ui::UiBridge;
        use std::time::Duration;

        const TIMED_TOOL_GROUP: &str = r#"return { setup = function()
            local renders = 0
            mote.ui.register_tool_group(function(ctx)
                renders = renders + 1
                local parts = { "render#" .. tostring(renders) }
                for _, call in ipairs(ctx.calls or {}) do
                    parts[#parts + 1] = call.name .. "=" .. tostring(call.elapsed_ms)
                end
                return { lines = { { spans = { {
                    text = table.concat(parts, " "), token = "accent"
                } } } } }
            end)
        end }"#;
        let loaded = load(
            None,
            vec![("test.timed-group".into(), TIMED_TOOL_GROUP.into())],
        )
        .await
        .unwrap();
        let clock = Arc::new(ManualClock::new());
        let mut bridge = UiBridge::new();
        bridge.set_clock(clock.clone());
        let activity = |id: &str, name: &str, state| CallActivity {
            id: id.into(),
            name: name.into(),
            parent: None,
            state,
            preview: None,
        };
        let seeded = activity("seeded-1", "read", CallState::Accepted);
        bridge.seed_tool_calls(std::slice::from_ref(&seeded));
        assert!(bridge.feed_tool_record(&Record {
            pos: 1,
            entry: Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,
                text: String::new(),
                calls: vec![
                    Call {
                        id: "live-read".into(),
                        name: "read".into(),
                        args: json!({"path": "src/a.rs"}).to_string(),
                    },
                    Call {
                        id: "live-edit".into(),
                        name: "edit".into(),
                        args: json!({"path": "src/b.rs"}).to_string(),
                    },
                    Call {
                        id: "seeded-1".into(),
                        name: "read".into(),
                        args: json!({"path": "src/c.rs"}).to_string(),
                    },
                ],
                usage: None,
                metadata: None,
            }),
        }));
        bridge.on_tool_call(activity("live-running", "shell", CallState::Accepted));
        clock.advance(Duration::from_millis(1250));
        bridge.on_tool_call(activity(
            "live-edit",
            "edit",
            CallState::Settled(Outcome::new("live-edit", Status::Succeeded, "patched")),
        ));
        assert!(bridge.feed_tool_record(&Record {
            pos: 2,
            entry: Entry::Tool(Outcome::new("live-read", Status::Succeeded, "contents")),
        }));
        assert!(bridge.feed_tool_record(&Record {
            pos: 3,
            entry: Entry::Tool(Outcome::new("seeded-1", Status::Succeeded, "contents")),
        }));
        clock.advance(Duration::from_millis(500));
        let rows = bridge.drain_tool_live_rows_styled(&loaded).await;
        let rendered = rows
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>();
        assert_eq!(
            rendered,
            // Calls are listed in the order they were named: the seeded read,
            // then the accepted reply's calls, then the live shell that
            // arrived after them. (Was "shell=nil edit=1250 read=1250" when
            // a named call was listed only once its outcome arrived.)
            vec!["render#1 read=nil read=1250 edit=1250 shell=nil"]
        );
        clock.advance(Duration::from_millis(1000));
        let cached = bridge.drain_tool_live_rows_styled(&loaded).await;
        assert_eq!(
            cached
                .iter()
                .map(|line| line.plain_text())
                .collect::<Vec<_>>(),
            rendered,
            "tick drains reuse cached rows and never restart or recompute timers"
        );
    }

    fn accepted(calls: Vec<Call>) -> Record {
        Record {
            pos: 1,
            entry: Entry::Assistant(Reply {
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

    fn named_call(id: &str, name: &str, args: serde_json::Value) -> Call {
        Call {
            id: id.into(),
            name: name.into(),
            args: args.to_string(),
        }
    }

    #[test]
    fn accepted_calls_show_waiting_rows_in_order_and_settle_in_place() {
        let mut tracker = ToolGroupTracker::new(80);
        assert!(tracker.feed_record(&accepted(vec![
            named_call("a", "read", json!({"path": "one.rs"})),
            named_call("b", "read", json!({"path": "two.rs"})),
        ])));
        let rows = tracker.live_rows();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(
            rows[0].starts_with(" · ") && rows[0].contains("one.rs"),
            "{rows:?}"
        );
        assert!(
            rows[1].starts_with(" · ") && rows[1].contains("two.rs"),
            "{rows:?}"
        );

        // The second call settles first: its row turns done in place and the
        // first keeps its waiting row. Neither row is duplicated.
        assert!(tracker.feed_record(&Record {
            pos: 2,
            entry: Entry::Tool(Outcome::new("b", Status::Succeeded, "second")),
        }));
        let rows = tracker.live_rows();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(
            rows[0].starts_with(" · ") && rows[0].contains("one.rs"),
            "{rows:?}"
        );
        assert!(
            rows[1].starts_with(" • ") && rows[1].contains("two.rs"),
            "{rows:?}"
        );

        assert!(tracker.feed_record(&Record {
            pos: 3,
            entry: Entry::Tool(Outcome::new("a", Status::Succeeded, "first")),
        }));
        let rows = tracker.live_rows();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows.iter().all(|row| row.starts_with(" • ")), "{rows:?}");
    }

    /// Nothing of a group stays once its rows are returned, or a long session
    /// would keep everything its tools ever returned.
    #[tokio::test]
    async fn a_closed_group_is_dropped_with_all_it_held() {
        const HEADERS: &str = r#"return { setup = function()
            mote.ui.register_tools(function(ctx)
                return { spans = { { text = ctx.name, token = "tool.name" } } }
            end)
        end }"#;
        let loaded = load(None, vec![("test.headers".into(), HEADERS.into())])
            .await
            .unwrap();
        let mut tracker = ToolGroupTracker::new(80);
        let body = "line\n".repeat(4096);
        for step in 0..1000 {
            let id = format!("call_{step}");
            assert!(tracker.feed_record(&accepted(vec![named_call(
                &id,
                "read",
                json!({"path": "a.rs"}),
            )])));
            assert!(tracker.feed_record(&Record {
                pos: 2,
                entry: Entry::Tool(Outcome::new(&id, Status::Succeeded, body.clone())),
            }));
            tracker.refresh_style(&loaded).await;
            assert_eq!(tracker.style_cache.cached_headers(), 1);
            let group = Arc::downgrade(&tracker.open.as_ref().expect("open group").alive);
            // Each way of closing, in turn.
            match step % 3 {
                0 => assert!(!tracker.on_turn_end().is_empty()),
                1 => assert!(!tracker.on_turn_end_styled().is_empty()),
                _ => assert!(!tracker.on_turn_end_styled_loaded(&loaded).await.is_empty()),
            }
            assert!(group.upgrade().is_none(), "step {step}: group still held");
            assert!(
                tracker.cached_open.is_none(),
                "step {step}: rows still held"
            );
            assert_eq!(tracker.style_cache.cached_headers(), 0, "step {step}");
        }
    }

    /// Call IDs are unique within one reply only, so a later step may use one
    /// again.
    #[test]
    fn a_call_id_used_again_gets_its_own_waiting_row() {
        let mut tracker = ToolGroupTracker::new(80);
        let read = |path: &str| accepted(vec![named_call("call_1", "read", json!({"path": path}))]);
        let done = Record {
            pos: 2,
            entry: Entry::Tool(Outcome::new("call_1", Status::Succeeded, "body")),
        };
        assert!(tracker.feed_record(&read("one.rs")));
        assert!(tracker.feed_record(&done));
        let first = tracker.on_assistant_text("Now the other.");
        assert_eq!(first.len(), 1, "{first:?}");
        assert!(first[0].contains("one.rs"), "{first:?}");

        assert!(tracker.feed_record(&read("two.rs")));
        let rows = tracker.live_rows();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(
            rows[0].starts_with(" · ") && rows[0].contains("two.rs"),
            "{rows:?}"
        );
        assert!(tracker.feed_record(&done));
        let second = tracker.on_turn_end();
        assert_eq!(second.len(), 1, "{second:?}");
        assert!(
            second[0].starts_with(" • ") && second[0].contains("two.rs"),
            "{second:?}"
        );
        assert!(tracker.on_turn_end().is_empty(), "printed twice");
    }
}
