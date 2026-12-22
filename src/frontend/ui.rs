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
//!   manager's cache with zero Luau callbacks (decision 0048); the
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
//!   carries it out. Anything the bridge does not handle returns
//!   `None` so the loop applies the legacy core behavior (plain
//!   editing keys, Tab completion, Ctrl-C semantics, submit).
//! - **Pointer**: a press is mapped through the last rendered
//!   live frame (above-composer rows first, prompt last) to a
//!   displayed pointer target, re-validated by the manager;
//!   clicking the prompt area refocuses the composer.
//! - **Tool groups** (decision 0020): call/text/turn-end events
//!   are mirrored into the manager's tracker; the rows it returns
//!   on close are committed by the loop before the closing text,
//!   exactly once — history pages never pass through the tracker.

use std::sync::Arc;

use crate::commands::{COMMAND_LOGIN, COMMAND_LOGOUT, COMMAND_MODEL, COMMAND_MODELS};

use serde_json::json;

use super::composer::{KeyStroke, RouteContext, RouteOutcome, ShortcutResolution};
use super::core::{Effect, TerminalCore};
use super::input::{InputEvent, PointerInput, PointerKind};
use super::views::{ActionOutcome, ViewFrame, ViewFrameInput, ViewKey, ViewManager};
use crate::contracts::{CallActivity, ViewActionRegistration};
use crate::extensions::host::Loaded;

/// Owner of the bundled working/queue widgets (decision 0025).
const STATUS_OWNER: &str = "bundled.status";

pub struct UiBridge {
    views: ViewManager,
    host: Option<Arc<Loaded>>,
    /// Set whenever something that can change a view's inputs
    /// happened (key, live event, tick, resize, refresh wake,
    /// host change). While clean and idle, `refresh` is a no-op
    /// and no Luau callback is checked beyond the host's own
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
            host: None,
            dirty: false,
            drawn: None,
            frame: ViewFrame::default(),
        }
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
        self.frame = ViewFrame::default();
        self.drawn = None;
        self.host = host;
        self.dirty = true;
        core.on_ui_host_changed();
        if self.host.is_none() {
            core.set_above_composer_rows(Vec::new());
        }
    }

    /// A session switch discards tracker state the manager cannot
    /// clear piecemeal: replace the manager wholesale (focus falls
    /// back to the composer) and let the loop re-seed live calls.
    pub fn reset_views(&mut self) {
        self.views = ViewManager::new();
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
        if !self.dirty && core.active_turn().is_none() {
            // No Luau callbacks while clean and idle — but the
            // pure-Rust tracker rows are still synced, so seeded
            // or just-closed tool groups never hide behind the
            // core's suppressed call lines.
            self.sync_above_rows(core);
            return false;
        }
        let spinner_key = ViewKey::new(STATUS_OWNER, "spinner");
        let queue_key = ViewKey::new(STATUS_OWNER, "queue");
        let input = ViewFrameInput::new(core.width())
            .with_data(
                spinner_key,
                json!({
                    "active": core.active_turn().is_some(),
                    "label": core.phase_label(),
                    "frame": core.spinner_frame(),
                    "step": core.step(),
                    "attempt": core.attempt(),
                }),
            )
            .with_data(queue_key, json!({ "pending_input": core.pending_input() }));
        let frame = self.views.update(&loaded, &input).await;
        let status_owned = frame
            .views
            .iter()
            .any(|view| view.key.owner == STATUS_OWNER);
        core.set_external_widgets(status_owned);
        self.frame = frame;
        self.sync_above_rows(core);
        if !self.frame.warnings.is_empty() {
            let warnings = self.frame.warnings.join("; ");
            // Surface render failures without hiding a turn in
            // progress behind them more than once per frame.
            let _ = core.set_status(warnings);
        }
        self.dirty = false;
        true
    }

    /// Fold the current tracker live rows plus the last frame's
    /// view rows into the core's above-composer area. The tracker
    /// rows are recomputed here (pure Rust) rather than trusting
    /// the frame splice, so they are correct even between view
    /// refreshes.
    fn sync_above_rows(&mut self, core: &mut TerminalCore) {
        let mut rows = self.views.tool_live_rows();
        for view in &self.frame.views {
            rows.extend(view.rows.iter().cloned());
        }
        core.set_external_tools(true);
        core.set_above_composer_rows(rows);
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
        if core.viewer().is_some() {
            return None;
        }
        if let InputEvent::Pointer(pointer) = event {
            return Some(self.handle_pointer(core, &loaded, *pointer).await);
        }
        let stroke = KeyStroke::from_input_event(event)?;
        if self.views.view_focus().is_some() {
            return Some(self.route_view_key(core, &loaded, &stroke).await);
        }
        if stroke.key == "enter" {
            let draft = core.composer().draft();
            let name = draft
                .trim_start()
                .strip_prefix('/')
                .and_then(|rest| rest.split_whitespace().next());
            if matches!(
                name,
                Some(COMMAND_MODELS | COMMAND_MODEL | COMMAND_LOGIN | COMMAND_LOGOUT)
            ) {
                return Some(core.on_input(InputEvent::Enter));
            }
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
            RouteOutcome::Submit => Some(core.on_input(match stroke.key.as_str() {
                "alt+enter" => InputEvent::FollowUpSubmit,
                _ => InputEvent::Enter,
            })),
            RouteOutcome::ViewAction(registration) => {
                match self
                    .views
                    .invoke_named_action(&loaded, &registration.owner, &registration.action_name)
                    .await
                {
                    ActionOutcome::Invoked { action, .. } => Some(self.after_action(core, &action)),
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

    pub fn seed_tool_calls(&mut self, calls: &[CallActivity]) {
        for call in calls {
            self.views.on_tool_call(call.clone());
        }
    }

    pub fn on_assistant_text(&mut self, text: &str) -> Vec<String> {
        self.views.on_assistant_text(text)
    }

    pub fn on_turn_end(&mut self) -> Vec<String> {
        self.views.on_turn_end()
    }
}

impl Default for UiBridge {
    fn default() -> UiBridge {
        UiBridge::new()
    }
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
