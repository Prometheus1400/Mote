//! Composer editing state, input routing and autocomplete menu
//! (Phase 6B).
//!
//! Rust owns the shared editing state (decision 0026): the draft,
//! cursor and selection (Unicode scalar indices), grouped undo/redo
//! and the autocomplete menu. Luau extensions replace *interpretation*
//! only: the selected editor (`composer.editor`) receives each key
//! as one table argument through `Loaded::handle_editor_input` and
//! replies with requested edits, an undo-group directive and an
//! optional menu action; suggestions come from independent
//! contributors/filters plus one selected ranker (decision 0031),
//! each invoked with one table argument.
//!
//! Input routing (decisions 0023/0050/0051/0052) for a composer-focused
//! key is deterministic: focused input (selected editor, then the
//! standard menu controls when it defers — so a deferred `escape`
//! dismisses the menu instead of reaching a global Interrupt
//! binding), then global shortcuts (the caller invokes the returned
//! [`ViewActionRegistration`] through `Loaded::invoke_action`), then
//! default behavior (ordinary Rust editing, or `Submit` for Enter).
//!
//! Local shortcuts precede focused input and belong to the live view
//! focus manager (the views worker), so this module exposes the pure
//! resolvers [`resolve_local_shortcut`] / [`resolve_global_shortcut`]:
//! local matching is by the focused (owner, view) tuple, the highest
//! priority wins, and a tie at the highest priority resolves to
//! [`ShortcutResolution::Tie`] with a warning — never a fallthrough.
//! When a view (not the composer) is focused, [`Composer::route_key`]
//! returns the local resolution or [`RouteOutcome::FocusedViewInput`]
//! so the caller can offer direct input to that view before
//! consulting the global resolver.
//!
//! Keys are normalized strings (`ctrl+f`, `escape`, `enter`,
//! `alt+enter`, ...); printable text travels intact in
//! [`KeyStroke::text`]. The terminal core wiring (the next worker)
//! feeds [`KeyStroke::from_input_event`] results here and acts on
//! [`RouteOutcome`]; until then the core's own draft handling is
//! untouched.

use serde_json::{Value, json};

use super::input::InputEvent;
use crate::commands::{CommandDefinition, CommandRegistry};
use crate::contracts::{ActionScope, JsonValue, ViewActionRegistration};
use crate::extensions::host::Loaded;
use crate::runtime::HostServices;

pub use crate::contracts::{
    AutocompleteContributorRef, AutocompleteFilterRef, AutocompleteRankerRef, EditorRef,
};
pub use crate::extensions::host::{ROLE_AUTOCOMPLETE_RANKER, ROLE_COMPOSER_EDITOR};

/// One normalized keystroke. `key` is the canonical binding name
/// (`ctrl+f`, `escape`, `enter`, `x`, `X`, `shift+tab`); `text` is
/// the printable text the key inserts (intact, including case), when
/// the key carries any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyStroke {
    pub key: String,
    pub text: Option<String>,
}

impl KeyStroke {
    /// Normalize `key` (any casing/separators, e.g. `Ctrl+F`,
    /// `ctrl-f`, `ESC`) into canonical form.
    pub fn new(key: impl Into<String>) -> KeyStroke {
        let key = normalize_key(&key.into());
        let text = printable_text(&key, None);
        KeyStroke { key, text }
    }

    /// A printable character key: `key` is the character itself.
    pub fn character(c: char) -> KeyStroke {
        KeyStroke {
            key: c.to_string(),
            text: Some(c.to_string()),
        }
    }

    /// A named/navigation key with an optional printable payload.
    pub fn named(key: impl Into<String>, text: Option<String>) -> KeyStroke {
        KeyStroke {
            key: normalize_key(&key.into()),
            text,
        }
    }

    pub fn is_printable(&self) -> bool {
        !self.key.is_empty() && !self.key.contains('+') && self.text.is_some()
    }

    /// Translate a frontend [`InputEvent`] into a keystroke. Returns
    /// `None` for non-key events (resize, tick). The current
    /// crossterm translation loses most modifiers, so keys reachable
    /// today are the printable/navigation set plus the specials
    /// below; extending `input.rs` translation is the wiring
    /// worker's step and needs no change here.
    pub fn from_input_event(event: &InputEvent) -> Option<KeyStroke> {
        Some(match event {
            InputEvent::Char(c) => KeyStroke::character(*c),
            InputEvent::Paste(text) => KeyStroke {
                key: "paste".to_string(),
                text: Some(text.clone()),
            },
            InputEvent::Enter => KeyStroke::named("enter", None),
            InputEvent::FollowUpSubmit => KeyStroke::named("alt+enter", None),
            InputEvent::Backspace => KeyStroke::named("backspace", None),
            InputEvent::Delete => KeyStroke::named("delete", None),
            InputEvent::Left => KeyStroke::named("left", None),
            InputEvent::Right => KeyStroke::named("right", None),
            InputEvent::Home => KeyStroke::named("home", None),
            InputEvent::End => KeyStroke::named("end", None),
            InputEvent::Up => KeyStroke::named("up", None),
            InputEvent::Down => KeyStroke::named("down", None),
            InputEvent::PageUp => KeyStroke::named("pageup", None),
            InputEvent::PageDown => KeyStroke::named("pagedown", None),
            InputEvent::Escape => KeyStroke::named("escape", None),
            InputEvent::InterruptKey => KeyStroke::named("ctrl+c", None),
            InputEvent::OpenViewer => KeyStroke::named("ctrl+t", None),
            InputEvent::Tab => KeyStroke::named("tab", None),
            // Rich modified keys arrive already normalized.
            InputEvent::Key(stroke) => stroke.clone(),
            InputEvent::Resize { .. } | InputEvent::Tick | InputEvent::Pointer(_) => return None,
        })
    }
}

fn printable_text(key: &str, text: Option<String>) -> Option<String> {
    if let Some(text) = text {
        return Some(text);
    }
    if key.chars().count() == 1 && !key.contains('+') {
        Some(key.to_string())
    } else {
        None
    }
}

fn key_alias(token: &str) -> &str {
    match token {
        "esc" => "escape",
        "return" => "enter",
        "bs" | "backspace" => "backspace",
        "del" | "delete" => "delete",
        "pgup" | "pageup" => "pageup",
        "pgdn" | "pagedown" => "pagedown",
        "arrowup" | "up" => "up",
        "arrowdown" | "down" => "down",
        "arrowleft" | "left" => "left",
        "arrowright" | "right" => "right",
        "space" => "space",
        other => other,
    }
}

/// Canonicalize a key name: lowercase modifiers in
/// `ctrl+alt+shift+meta` order, a lowercase final key when modified,
/// common aliases resolved (`ESC` -> `escape`, `return` -> `enter`).
/// A bare printable character keeps its case (`X` stays `X`).
pub fn normalize_key(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    if raw == "+" {
        return "+".to_string();
    }
    let mut parts: Vec<String> = raw
        .split(['+', '-'])
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return String::new();
    }
    if raw.ends_with('+') && parts.len() == 1 && raw.to_ascii_lowercase().starts_with("ctrl") {
        parts.push("+".to_string());
    }
    let key_part = parts.pop().expect("non-empty parts");
    let mut modifiers: Vec<String> = Vec::new();
    let mut extras: Vec<String> = Vec::new();
    for part in &parts {
        let lower = part.to_ascii_lowercase();
        let canonical = match lower.as_str() {
            "control" | "ctrl" => Some("ctrl"),
            "alt" | "option" => Some("alt"),
            "shift" => Some("shift"),
            "meta" | "super" | "cmd" | "command" | "win" => Some("meta"),
            _ => None,
        };
        match canonical {
            Some(name) if !modifiers.iter().any(|m| m == name) => modifiers.push(name.to_string()),
            Some(_) => {}
            None => {
                if !extras.contains(&lower) {
                    extras.push(lower.clone());
                }
            }
        }
    }
    let order = ["ctrl", "alt", "shift", "meta"];
    modifiers.sort_by_key(|m| order.iter().position(|o| o == m).unwrap_or(usize::MAX));
    let mut out: Vec<String> = modifiers;
    out.extend(extras);
    let key_lower = key_part.to_ascii_lowercase();
    let final_key = if key_part.chars().count() == 1 {
        if out.is_empty() {
            key_part.clone()
        } else {
            key_lower.clone()
        }
    } else {
        key_alias(&key_lower).to_string()
    };
    out.push(final_key);
    out.join("+")
}

// ---------------------------------------------------------------------------
// Editing state (Rust-owned)
// ---------------------------------------------------------------------------

/// One edit the selected editor (or Rust default behavior) requests.
/// Indices are Unicode scalar (char) offsets, clamped to the draft
/// before application; an out-of-range op therefore degrades to the
/// nearest boundary instead of faulting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditOp {
    Insert {
        text: String,
        at: Option<usize>,
    },
    ReplaceSelection {
        text: String,
    },
    ReplaceRange {
        start: usize,
        end: usize,
        text: String,
    },
    DeleteRange {
        start: usize,
        end: usize,
    },
    SetCursor {
        index: usize,
    },
    MoveCursor {
        delta: i32,
    },
    SetSelection {
        anchor: usize,
        head: usize,
    },
    ClearSelection,
    Undo,
    Redo,
}

/// How an editor call's edits join the undo history.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UndoGroupDirective {
    #[default]
    None,
    Begin,
    Continue,
    End,
    BeginEnd,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Snapshot {
    draft: String,
    cursor: usize,
    selection: Option<(usize, usize)>,
}

#[derive(Clone, Debug)]
struct OpenGroup {
    snapshot: Snapshot,
    changed: bool,
}

/// Shared composer state. One instance per frontend; the wiring
/// worker replaces the terminal core's ad-hoc draft fields with this
/// (draft taken on submit via [`Composer::take_draft`], restored on
/// rejection via [`Composer::load_draft`]).
#[derive(Clone, Debug, Default)]
pub struct Composer {
    draft: String,
    cursor: usize,
    selection: Option<(usize, usize)>,
    undo_stack: Vec<Snapshot>,
    redo_stack: Vec<Snapshot>,
    open_group: Option<OpenGroup>,
    typing_run: bool,
    menu: MenuState,
    warnings: Vec<String>,
}

impl Composer {
    pub fn new() -> Composer {
        Composer::default()
    }
    pub fn draft(&self) -> &str {
        &self.draft
    }
    pub fn cursor(&self) -> usize {
        self.cursor
    }
    pub fn char_len(&self) -> usize {
        self.draft.chars().count()
    }
    pub fn selection(&self) -> Option<(usize, usize)> {
        self.selection
    }
    pub fn selected_range(&self) -> Option<(usize, usize)> {
        let (anchor, head) = self.selection?;
        let range = (anchor.min(head), anchor.max(head));
        (range.0 != range.1).then_some(range)
    }
    pub fn menu(&self) -> &MenuState {
        &self.menu
    }
    pub fn menu_mut(&mut self) -> &mut MenuState {
        &mut self.menu
    }
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }
    pub fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }
    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            draft: self.draft.clone(),
            cursor: self.cursor,
            selection: self.selection,
        }
    }
    fn restore(&mut self, snapshot: Snapshot) {
        self.draft = snapshot.draft;
        let len = self.char_len();
        self.cursor = snapshot.cursor.min(len);
        self.selection = snapshot.selection.map(|(a, h)| (a.min(len), h.min(len)));
    }
    fn clamp(&self, index: usize) -> usize {
        index.min(self.char_len())
    }

    pub fn load_draft(&mut self, text: &str, cursor: usize) {
        self.draft = text.to_string();
        self.cursor = self.clamp(cursor);
        self.selection = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.open_group = None;
        self.typing_run = false;
        self.menu.close();
    }

    pub fn take_draft(&mut self) -> String {
        let text = self.draft.trim_end().to_string();
        self.load_draft("", 0);
        text
    }

    pub fn begin_undo_group(&mut self) {
        if self.open_group.is_none() {
            self.open_group = Some(OpenGroup {
                snapshot: self.snapshot(),
                changed: false,
            });
        }
        self.typing_run = false;
    }
    pub fn end_undo_group(&mut self) {
        if let Some(group) = self.open_group.take()
            && group.changed
        {
            self.undo_stack.push(group.snapshot);
        }
        self.typing_run = false;
    }
    fn flush_open_group(&mut self) {
        if let Some(group) = self.open_group.take()
            && group.changed
        {
            self.undo_stack.push(group.snapshot);
        }
    }
    pub fn undo(&mut self) -> bool {
        self.flush_open_group();
        let Some(snapshot) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(self.snapshot());
        self.restore(snapshot);
        self.typing_run = false;
        self.menu.close();
        true
    }
    pub fn redo(&mut self) -> bool {
        self.flush_open_group();
        let Some(snapshot) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(self.snapshot());
        self.restore(snapshot);
        self.typing_run = false;
        self.menu.close();
        true
    }

    fn splice(&mut self, start: usize, end: usize, text: &str) {
        let start = self.clamp(start);
        let end = self.clamp(end).max(start);
        let mut chars: Vec<char> = self.draft.chars().collect();
        let replacement: Vec<char> = text.chars().collect();
        chars.splice(start..end, replacement.iter().copied());
        self.draft = chars.into_iter().collect();
        self.cursor = start + replacement.len();
        self.selection = None;
    }
    fn op_changes_text(&self, op: &EditOp) -> bool {
        match op {
            EditOp::Insert { text, .. } => !text.is_empty(),
            EditOp::ReplaceSelection { text } => {
                !text.is_empty() || self.selected_range().is_some()
            }
            EditOp::ReplaceRange { start, end, text } => {
                self.clamp(*end) > self.clamp(*start) || !text.is_empty()
            }
            EditOp::DeleteRange { start, end } => self.clamp(*end) > self.clamp(*start),
            _ => false,
        }
    }

    pub fn apply_edit_ops(&mut self, ops: &[EditOp], directive: UndoGroupDirective) -> bool {
        if directive != UndoGroupDirective::Continue {
            self.typing_run = false;
        }
        let before = self.snapshot();
        let before_text = self.draft.clone();
        let changing = ops.iter().any(|op| self.op_changes_text(op));
        if changing {
            self.redo_stack.clear();
            match directive {
                UndoGroupDirective::Begin => {
                    if let Some(group) = &mut self.open_group {
                        group.changed = true;
                    } else {
                        self.open_group = Some(OpenGroup {
                            snapshot: before.clone(),
                            changed: true,
                        });
                    }
                }
                UndoGroupDirective::BeginEnd => {
                    if let Some(group) = &mut self.open_group {
                        group.changed = true;
                    } else {
                        self.undo_stack.push(before.clone());
                    }
                }
                UndoGroupDirective::Continue | UndoGroupDirective::None => {
                    if let Some(group) = &mut self.open_group {
                        group.changed = true;
                    } else {
                        self.undo_stack.push(before.clone());
                    }
                }
                UndoGroupDirective::End => {}
            }
        }
        if directive == UndoGroupDirective::Begin && !changing && self.open_group.is_none() {
            self.open_group = Some(OpenGroup {
                snapshot: before.clone(),
                changed: false,
            });
        }
        for op in ops {
            match op {
                EditOp::Insert { text, at } => {
                    let (start, end) = match at {
                        Some(index) => (self.clamp(*index), self.clamp(*index)),
                        None => self.selected_range().unwrap_or((self.cursor, self.cursor)),
                    };
                    self.splice(start, end, text);
                }
                EditOp::ReplaceSelection { text } => {
                    let (start, end) = self.selected_range().unwrap_or((self.cursor, self.cursor));
                    self.splice(start, end, text);
                }
                EditOp::ReplaceRange { start, end, text } => {
                    let (s, e) = (
                        self.clamp(*start).min(self.clamp(*end)),
                        self.clamp(*end).max(self.clamp(*start)),
                    );
                    self.splice(s, e, text);
                }
                EditOp::DeleteRange { start, end } => {
                    let (s, e) = (
                        self.clamp(*start).min(self.clamp(*end)),
                        self.clamp(*end).max(self.clamp(*start)),
                    );
                    self.splice(s, e, "");
                }
                EditOp::SetCursor { index } => {
                    self.cursor = self.clamp(*index);
                    self.selection = None;
                }
                EditOp::MoveCursor { delta } => {
                    let len = self.char_len() as i64;
                    self.cursor = (self.cursor as i64 + i64::from(*delta)).clamp(0, len) as usize;
                    self.selection = None;
                }
                EditOp::SetSelection { anchor, head } => {
                    let (a, h) = (self.clamp(*anchor), self.clamp(*head));
                    self.selection = Some((a, h));
                    self.cursor = h;
                }
                EditOp::ClearSelection => {
                    self.selection = None;
                }
                EditOp::Undo => {
                    self.undo();
                }
                EditOp::Redo => {
                    self.redo();
                }
            }
        }
        if directive == UndoGroupDirective::End {
            if let Some(group) = self.open_group.take() {
                if group.changed {
                    self.undo_stack.push(group.snapshot);
                } else if changing {
                    self.undo_stack.push(before);
                }
            } else if changing {
                self.undo_stack.push(before);
            }
        }
        self.draft != before_text
    }

    pub fn insert_text(&mut self, text: &str) -> bool {
        self.apply_edit_ops(
            &[EditOp::ReplaceSelection {
                text: text.to_string(),
            }],
            UndoGroupDirective::None,
        )
    }
    fn insert_typed_text(&mut self, text: &str) {
        let directive = if self.typing_run {
            UndoGroupDirective::Continue
        } else {
            UndoGroupDirective::Begin
        };
        self.apply_edit_ops(
            &[EditOp::ReplaceSelection {
                text: text.to_string(),
            }],
            directive,
        );
        self.typing_run = true;
    }
    pub fn replace_range(&mut self, start: usize, end: usize, text: &str) -> bool {
        self.apply_edit_ops(
            &[EditOp::ReplaceRange {
                start,
                end,
                text: text.to_string(),
            }],
            UndoGroupDirective::None,
        )
    }
    pub fn delete_range(&mut self, start: usize, end: usize) -> bool {
        self.apply_edit_ops(
            &[EditOp::DeleteRange { start, end }],
            UndoGroupDirective::None,
        )
    }
    pub fn set_cursor(&mut self, index: usize) {
        self.cursor = self.clamp(index);
        self.selection = None;
        self.typing_run = false;
    }
    pub fn set_selection(&mut self, anchor: usize, head: usize) {
        let (a, h) = (self.clamp(anchor), self.clamp(head));
        self.selection = Some((a, h));
        self.cursor = h;
        self.typing_run = false;
    }
    pub fn current_token(&self) -> (usize, usize, String) {
        let chars: Vec<char> = self.draft.chars().collect();
        let cursor = self.cursor.min(chars.len());
        let mut start = cursor;
        while start > 0 && !chars[start - 1].is_whitespace() {
            start -= 1;
        }
        let mut end = cursor;
        while end < chars.len() && !chars[end].is_whitespace() {
            end += 1;
        }
        (start, end, chars[start..cursor].iter().collect())
    }

    /// Apply ordinary (no-editor) editing for one keystroke after
    /// the shortcut stages missed. `Enter` reports
    /// [`DefaultAction::Submit`] without taking the draft; other
    /// unhandled keys report [`DefaultAction::Unhandled`].
    pub fn apply_default_key(&mut self, stroke: &KeyStroke) -> DefaultAction {
        let key = stroke.key.as_str();
        if stroke.is_printable()
            || (key == "paste"
                && stroke
                    .text
                    .as_ref()
                    .is_some_and(|t| !t.is_empty() && !t.contains('\n')))
        {
            let text = stroke.text.clone().expect("printable text");
            if key == "paste" {
                self.end_undo_group();
                self.insert_text(&text);
            } else {
                self.insert_typed_text(&text);
            }
            return DefaultAction::Edited;
        }
        self.end_undo_group();
        match key {
            "backspace" => {
                match self.selected_range() {
                    Some((s, e)) => {
                        self.delete_range(s, e);
                    }
                    None if self.cursor > 0 => {
                        let at = self.cursor;
                        self.delete_range(at - 1, at);
                    }
                    None => {}
                }
                DefaultAction::Edited
            }
            "delete" => {
                match self.selected_range() {
                    Some((s, e)) => {
                        self.delete_range(s, e);
                    }
                    None if self.cursor < self.char_len() => {
                        let at = self.cursor;
                        self.delete_range(at, at + 1);
                    }
                    None => {}
                }
                DefaultAction::Edited
            }
            "left" | "right" | "home" | "end" => {
                let target = match key {
                    "left" => self.cursor.saturating_sub(1),
                    "right" => (self.cursor + 1).min(self.char_len()),
                    "home" => 0,
                    _ => self.char_len(),
                };
                self.set_cursor(target);
                DefaultAction::Edited
            }
            "enter" | "alt+enter" => DefaultAction::Submit,
            _ => DefaultAction::Unhandled,
        }
    }

    /// The one table argument offered to the selected editor.
    pub fn editor_input_table(&self, stroke: &KeyStroke) -> JsonValue {
        let (token_start, token_end, prefix) = self.current_token();
        json!({
            "key": stroke.key,
            "text": stroke.text,
            "draft": self.draft,
            "cursor": self.cursor,
            "selection": self.selection.map(|(anchor, head)| json!({"anchor": anchor, "head": head})),
            "token": {"start": token_start, "end": token_end, "prefix": prefix},
            "menu_open": self.menu.open,
            "menu_selected": self.menu.selected.is_some(),
            "selected_suggestion": self.menu.selected_label(),
            "suggestion_count": self.menu.suggestions.len(),
        })
    }

    /// Route one key. When a view is focused (`ctx.focused_view`),
    /// returns the local resolution or [`RouteOutcome::FocusedViewInput`].
    /// When the composer is focused: selected editor, then standard
    /// menu controls, then global shortcuts, then default behavior.
    pub async fn route_key(
        &mut self,
        loaded: &Loaded,
        stroke: &KeyStroke,
        ctx: &RouteContext,
    ) -> RouteOutcome {
        let key = normalize_key(&stroke.key);
        let stroke = KeyStroke {
            key: key.clone(),
            text: stroke.text.clone(),
        };
        let actions = loaded.action_registrations();
        if let Some(focused) = &ctx.focused_view {
            return match resolve_local_shortcut(&actions, &key, focused) {
                ShortcutResolution::Action(registration) => RouteOutcome::ViewAction(registration),
                tie @ ShortcutResolution::Tie { .. } => RouteOutcome::ShortcutTie {
                    stage: ShortcutStage::Local,
                    resolution: tie,
                },
                ShortcutResolution::Miss => RouteOutcome::FocusedViewInput,
            };
        }
        if loaded.selected_editor().is_some() {
            let table = self.editor_input_table(&stroke);
            match loaded.handle_editor_input(vec![table], None).await {
                Ok(Some(result)) => {
                    let (response, parse_warnings) = EditorResponse::from_json(&result);
                    self.warnings.extend(parse_warnings);
                    if response.handled {
                        self.apply_edit_ops(&response.ops, response.undo_group);
                        self.warnings.extend(response.warnings.iter().cloned());
                        self.apply_menu_action(response.menu_action);
                        self.typing_run = false;
                        return if response.submit {
                            RouteOutcome::Submit
                        } else {
                            RouteOutcome::EditorHandled
                        };
                    }
                }
                Ok(None) => {}
                Err(fault) => {
                    self.warnings
                        .push(format!("composer editor input failed: {fault:?}"));
                }
            }
        }
        if self.menu.open
            && let Some(outcome) = self.apply_standard_menu_key(&key)
        {
            return outcome;
        }
        match resolve_global_shortcut(&actions, &key) {
            ShortcutResolution::Action(registration) => {
                return RouteOutcome::ViewAction(registration);
            }
            tie @ ShortcutResolution::Tie { .. } => {
                return RouteOutcome::ShortcutTie {
                    stage: ShortcutStage::Global,
                    resolution: tie,
                };
            }
            ShortcutResolution::Miss => {}
        }
        match self.apply_default_key(&stroke) {
            DefaultAction::Edited => RouteOutcome::DefaultEdited,
            DefaultAction::Submit => RouteOutcome::Submit,
            DefaultAction::Unhandled => RouteOutcome::Unhandled,
        }
    }

    fn apply_menu_action(&mut self, action: Option<MenuAction>) {
        match action {
            Some(MenuAction::Dismiss) => self.menu.dismiss(),
            Some(MenuAction::Accept) => {
                let _ = self.menu_accept();
            }
            Some(MenuAction::Next) => self.menu_next(),
            Some(MenuAction::Previous) => self.menu_previous(),
            Some(MenuAction::Open) => {
                if !self.menu.suggestions.is_empty() {
                    self.menu.open = true;
                }
            }
            None => {}
        }
    }

    fn apply_standard_menu_key(&mut self, key: &str) -> Option<RouteOutcome> {
        match key {
            "down" => {
                self.menu_next();
                Some(RouteOutcome::MenuHandled(MenuAction::Next))
            }
            "up" => {
                self.menu_previous();
                Some(RouteOutcome::MenuHandled(MenuAction::Previous))
            }
            "tab" => {
                if self.menu.selected.is_some() {
                    let _ = self.menu_accept();
                    Some(RouteOutcome::MenuHandled(MenuAction::Accept))
                } else if self.menu.select_first() {
                    Some(RouteOutcome::MenuHandled(MenuAction::Next))
                } else {
                    None
                }
            }
            "enter" if self.menu.selected.is_some() => {
                let _ = self.menu_accept();
                Some(RouteOutcome::MenuHandled(MenuAction::Accept))
            }
            "escape" => {
                self.menu.dismiss();
                Some(RouteOutcome::MenuHandled(MenuAction::Dismiss))
            }
            _ => None,
        }
    }

    pub fn set_suggestions(&mut self, suggestions: Vec<Suggestion>, select_first: bool) {
        self.menu.set(suggestions, select_first);
    }
    pub fn close_menu(&mut self) {
        self.menu.close();
    }
    pub fn menu_next(&mut self) {
        self.menu.next();
    }
    pub fn menu_previous(&mut self) {
        self.menu.previous();
    }
    pub fn menu_accept(&mut self) -> Option<Suggestion> {
        let suggestion = self.menu.take_selected()?;
        self.end_undo_group();
        let (start, end) = suggestion.replace_range.unwrap_or_else(|| {
            let (ts, te, _) = self.current_token();
            (ts, te)
        });
        self.menu.close();
        self.replace_range(start, end, &suggestion.insert_text);
        Some(suggestion)
    }

    /// Rebuild the menu from the independent contributors and
    /// filters plus the one selected ranker. Each step is invoked
    /// with one table argument; a failing step is skipped with a
    /// warning. With no selected ranker the Rust default ranking
    /// (exact, prefix, substring; stable) applies.
    pub async fn refresh_suggestions(&mut self, loaded: &Loaded) -> AutocompleteOutcome {
        self.refresh_suggestions_for(loaded, None).await
    }

    pub async fn refresh_suggestions_for(
        &mut self,
        loaded: &Loaded,
        definitions: Option<&[CommandDefinition]>,
    ) -> AutocompleteOutcome {
        let mut warnings: Vec<String> = Vec::new();
        let (token_start, token_end, prefix) = self.current_token();
        let default_range = (token_start, token_end);
        let mut suggestions: Vec<Suggestion> = Vec::new();
        if let Some(definitions) = definitions
            && let Some(ctx) = command_completion_context(&self.draft, self.cursor)
        {
            match ctx.kind {
                CommandCompletionKind::Name => {
                    suggestions.extend(command_name_suggestions(definitions, &ctx))
                }
                CommandCompletionKind::Argument => {
                    suggestions.extend(command_argument_suggestions(definitions, &ctx))
                }
            }
        }
        let base_context = json!({
            "draft": self.draft, "cursor": self.cursor, "prefix": prefix,
            "token": {"start": token_start, "end": token_end, "prefix": prefix},
            "menu_open": self.menu.open,
        });
        for contributor in loaded.autocomplete_contributors() {
            let mut context = base_context.clone();
            if let Some(object) = context.as_object_mut() {
                object.insert("source".to_string(), json!(contributor.source));
            }
            match loaded
                .invoke_autocomplete_contributor(&contributor, vec![context], None)
                .await
            {
                Ok(value) => suggestions.extend(parse_suggestions(
                    &value,
                    &contributor.source,
                    default_range,
                )),
                Err(fault) => warnings.push(format!(
                    "autocomplete contributor '{}' ({}) failed: {fault:?}",
                    contributor.owner, contributor.source
                )),
            }
        }
        let mut deduped: Vec<Suggestion> = Vec::new();
        for suggestion in suggestions {
            if !deduped.contains(&suggestion) {
                deduped.push(suggestion);
            }
        }
        suggestions = deduped;
        for filter in loaded.autocomplete_filters() {
            let table = json!({
                "draft": self.draft, "cursor": self.cursor, "prefix": prefix,
                "suggestions": suggestions.iter().map(Suggestion::to_json).collect::<Vec<_>>(),
            });
            match loaded
                .invoke_autocomplete_filter(&filter, vec![table], None)
                .await
            {
                Ok(JsonValue::Null) => warnings.push(format!(
                    "autocomplete filter '{}' returned nil; keeping suggestions",
                    filter.owner
                )),
                Ok(value) => {
                    let returned = parse_suggestions(&value, &filter.owner, default_range);
                    let mut kept: Vec<Suggestion> = Vec::new();
                    let mut used = vec![false; suggestions.len()];
                    for item in &returned {
                        let found = (0..suggestions.len()).find(|&i| {
                            !used[i]
                                && suggestions[i].label == item.label
                                && suggestions[i].insert_text == item.insert_text
                        });
                        if let Some(index) = found {
                            used[index] = true;
                            let mut suggestion = suggestions[index].clone();
                            if item.detail.is_some() {
                                suggestion.detail = item.detail.clone();
                            }
                            kept.push(suggestion);
                        }
                    }
                    if kept.len() != returned.len() {
                        warnings.push(format!(
                            "autocomplete filter '{}' returned {} unknown suggestion(s); dropped",
                            filter.owner,
                            returned.len() - kept.len()
                        ));
                    }
                    suggestions = kept;
                }
                Err(fault) => warnings.push(format!(
                    "autocomplete filter '{}' failed: {fault:?}",
                    filter.owner
                )),
            }
        }
        let ranked = if loaded.selected_ranker().is_some() {
            let table = json!({
                "draft": self.draft, "cursor": self.cursor, "prefix": prefix,
                "suggestions": suggestions.iter().map(Suggestion::to_json).collect::<Vec<_>>(),
            });
            match loaded.invoke_autocomplete_ranker(vec![table], None).await {
                Ok(Some(value)) => reorder_by_rank(
                    &suggestions,
                    &parse_suggestions(&value, "ranker", default_range),
                ),
                Ok(None) => default_rank(&suggestions, &prefix),
                Err(fault) => {
                    warnings.push(format!("autocomplete ranker failed: {fault:?}"));
                    default_rank(&suggestions, &prefix)
                }
            }
        } else {
            default_rank(&suggestions, &prefix)
        };
        self.warnings.extend(warnings.clone());
        self.set_suggestions(ranked, true);
        AutocompleteOutcome { warnings }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultAction {
    Edited,
    Submit,
    Unhandled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewFocus {
    pub owner: String,
    pub view_id: String,
}

impl ViewFocus {
    pub fn new(owner: impl Into<String>, view_id: impl Into<String>) -> ViewFocus {
        ViewFocus {
            owner: owner.into(),
            view_id: view_id.into(),
        }
    }
}
impl From<(&str, &str)> for ViewFocus {
    fn from((owner, view_id): (&str, &str)) -> ViewFocus {
        ViewFocus::new(owner, view_id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteContext {
    pub focused_view: Option<ViewFocus>,
    pub composer_focused: bool,
}
impl Default for RouteContext {
    fn default() -> RouteContext {
        RouteContext {
            focused_view: None,
            composer_focused: true,
        }
    }
}
impl RouteContext {
    pub fn composer() -> RouteContext {
        RouteContext::default()
    }
    pub fn view(focus: ViewFocus) -> RouteContext {
        RouteContext {
            focused_view: Some(focus),
            composer_focused: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutStage {
    Local,
    Global,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ShortcutResolution {
    Action(ViewActionRegistration),
    Tie {
        key: String,
        candidates: Vec<ViewActionRegistration>,
        warning: String,
    },
    Miss,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RouteOutcome {
    EditorHandled,
    MenuHandled(MenuAction),
    ViewAction(ViewActionRegistration),
    ShortcutTie {
        stage: ShortcutStage,
        resolution: ShortcutResolution,
    },
    FocusedViewInput,
    Submit,
    DefaultEdited,
    Unhandled,
}

fn resolve_stage(
    actions: &[ViewActionRegistration],
    key: &str,
    matches: impl Fn(&ViewActionRegistration) -> bool,
) -> ShortcutResolution {
    let key = normalize_key(key);
    let mut candidates: Vec<&ViewActionRegistration> = actions
        .iter()
        .filter(|a| {
            a.shortcut
                .as_deref()
                .is_some_and(|s| normalize_key(s) == key)
                && matches(a)
        })
        .collect();
    if candidates.is_empty() {
        return ShortcutResolution::Miss;
    }
    candidates.sort_by(|a, b| {
        (
            a.owner.as_str(),
            a.action_name.as_str(),
            a.view_id.as_deref().unwrap_or(""),
        )
            .cmp(&(
                b.owner.as_str(),
                b.action_name.as_str(),
                b.view_id.as_deref().unwrap_or(""),
            ))
    });
    let best = candidates
        .iter()
        .map(|a| a.priority)
        .max()
        .expect("candidates non-empty");
    let winners: Vec<ViewActionRegistration> = candidates
        .into_iter()
        .filter(|a| a.priority == best)
        .map(|a| (*a).clone())
        .collect();
    if winners.len() == 1 {
        return ShortcutResolution::Action(winners.into_iter().next().expect("one winner"));
    }
    let names: Vec<String> = winners
        .iter()
        .map(|a| match &a.view_id {
            Some(view) => format!("{}.{} ({view})", a.owner, a.action_name),
            None => format!("{}.{}", a.owner, a.action_name),
        })
        .collect();
    ShortcutResolution::Tie {
        warning: format!(
            "shortcut '{key}' is tied between {}; no action invoked",
            names.join(", ")
        ),
        key,
        candidates: winners,
    }
}

pub fn resolve_local_shortcut(
    actions: &[ViewActionRegistration],
    key: &str,
    focused: &ViewFocus,
) -> ShortcutResolution {
    resolve_stage(actions, key, |a| {
        a.scope == ActionScope::Local
            && a.owner == focused.owner
            && a.view_id.as_deref().is_none_or(|v| v == focused.view_id)
    })
}
pub fn resolve_global_shortcut(
    actions: &[ViewActionRegistration],
    key: &str,
) -> ShortcutResolution {
    resolve_stage(actions, key, |a| a.scope == ActionScope::Global)
}
pub fn resolve_shortcut(
    actions: &[ViewActionRegistration],
    key: &str,
    focused_view: Option<&ViewFocus>,
) -> ShortcutResolution {
    match focused_view {
        Some(focused) => resolve_local_shortcut(actions, key, focused),
        None => resolve_global_shortcut(actions, key),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    Open,
    Dismiss,
    Accept,
    Next,
    Previous,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditorResponse {
    pub handled: bool,
    pub ops: Vec<EditOp>,
    pub menu_action: Option<MenuAction>,
    pub submit: bool,
    pub undo_group: UndoGroupDirective,
    pub warnings: Vec<String>,
}

impl EditorResponse {
    pub fn from_json(value: &JsonValue) -> (EditorResponse, Vec<String>) {
        match value {
            JsonValue::Null => (EditorResponse::default(), Vec::new()),
            JsonValue::Bool(handled) => (
                EditorResponse {
                    handled: *handled,
                    ..Default::default()
                },
                Vec::new(),
            ),
            JsonValue::String(text) => {
                let lower = text.trim().to_ascii_lowercase();
                if matches!(lower.as_str(), "handled" | "consume" | "consumed") {
                    (
                        EditorResponse {
                            handled: true,
                            ..Default::default()
                        },
                        Vec::new(),
                    )
                } else {
                    (EditorResponse::default(), Vec::new())
                }
            }
            JsonValue::Object(fields) => {
                let deferred = matches!(fields.get("defer"), Some(JsonValue::Bool(true)))
                    || matches!(fields.get("deferred"), Some(JsonValue::Bool(true)))
                    || matches!(fields.get("handled"), Some(JsonValue::Bool(false)));
                if deferred {
                    return (EditorResponse::default(), Vec::new());
                }
                let mut parse_warnings = Vec::new();
                let mut ops = Vec::new();
                if let Some(ops_value) = fields
                    .get("ops")
                    .or_else(|| fields.get("edits"))
                    .or_else(|| fields.get("operations"))
                {
                    let (parsed, w) = parse_edit_ops(ops_value);
                    ops = parsed;
                    parse_warnings = w;
                }
                let mut menu_action = parse_menu_action(fields.get("menu"))
                    .or_else(|| parse_menu_action(fields.get("menu_action")));
                if matches!(fields.get("dismiss_menu"), Some(JsonValue::Bool(true)))
                    || matches!(fields.get("close_menu"), Some(JsonValue::Bool(true)))
                {
                    menu_action = Some(MenuAction::Dismiss);
                }
                if matches!(fields.get("accept_suggestion"), Some(JsonValue::Bool(true))) {
                    menu_action = Some(MenuAction::Accept);
                }
                let submit = matches!(fields.get("submit"), Some(JsonValue::Bool(true)));
                (
                    EditorResponse {
                        handled: true,
                        ops,
                        menu_action,
                        submit,
                        undo_group: parse_undo_group(fields),
                        warnings: Vec::new(),
                    },
                    parse_warnings,
                )
            }
            other => (
                EditorResponse::default(),
                vec![format!(
                    "composer editor returned unsupported result {other}; treating as defer"
                )],
            ),
        }
    }
}

fn parse_menu_action(value: Option<&JsonValue>) -> Option<MenuAction> {
    let text = value?.as_str()?.trim().to_ascii_lowercase();
    Some(match text.as_str() {
        "open" => MenuAction::Open,
        "dismiss" | "close" => MenuAction::Dismiss,
        "accept" => MenuAction::Accept,
        "next" => MenuAction::Next,
        "previous" | "prev" => MenuAction::Previous,
        _ => return None,
    })
}

fn parse_undo_group(fields: &serde_json::Map<String, Value>) -> UndoGroupDirective {
    let begin = matches!(fields.get("begin_group"), Some(JsonValue::Bool(true)));
    let end = matches!(fields.get("end_group"), Some(JsonValue::Bool(true)));
    let group_bool = matches!(fields.get("group_undo"), Some(JsonValue::Bool(true)))
        || matches!(fields.get("undo_group"), Some(JsonValue::Bool(true)));
    if let Some(text) = fields.get("undo_group").and_then(Value::as_str) {
        return match text.trim().to_ascii_lowercase().as_str() {
            "begin" | "start" => UndoGroupDirective::Begin,
            "continue" | "join" => UndoGroupDirective::Continue,
            "end" | "stop" => UndoGroupDirective::End,
            "begin_end" | "atomic" | "group" => UndoGroupDirective::BeginEnd,
            _ if group_bool => UndoGroupDirective::BeginEnd,
            _ => UndoGroupDirective::None,
        };
    }
    match (begin, end, group_bool) {
        (_, _, true) | (true, true, _) => UndoGroupDirective::BeginEnd,
        (true, false, _) => UndoGroupDirective::Begin,
        (false, true, _) => UndoGroupDirective::End,
        _ => UndoGroupDirective::None,
    }
}

pub fn parse_edit_ops(value: &JsonValue) -> (Vec<EditOp>, Vec<String>) {
    let mut ops = Vec::new();
    let mut warnings = Vec::new();
    let Some(items) = value.as_array() else {
        return (
            Vec::new(),
            vec![format!("editor ops must be an array, got {value}")],
        );
    };
    for item in items {
        let Some(fields) = item.as_object() else {
            warnings.push(format!("editor op must be a table, got {item}"));
            continue;
        };
        let Some(name) = fields
            .get("op")
            .or_else(|| fields.get("kind"))
            .and_then(Value::as_str)
        else {
            warnings.push(format!("editor op needs an 'op' name: {item}"));
            continue;
        };
        let idx = |names: &[&str]| -> Option<usize> {
            names
                .iter()
                .find_map(|n| fields.get(*n).and_then(Value::as_u64).map(|v| v as usize))
        };
        let range_idx = |names: &[&str], pos: usize| -> Option<usize> {
            idx(names).or_else(|| {
                fields
                    .get("range")
                    .and_then(Value::as_array)
                    .and_then(|r| r.get(pos))
                    .and_then(Value::as_u64)
                    .map(|v| v as usize)
            })
        };
        let text_of = || {
            ["text", "insert", "value"]
                .iter()
                .find_map(|n| fields.get(*n).and_then(Value::as_str))
                .unwrap_or_default()
                .to_string()
        };
        match name {
            "insert" | "insert_text" => ops.push(EditOp::Insert {
                text: text_of(),
                at: idx(&["at", "index", "cursor"]),
            }),
            "replace_selection" => ops.push(EditOp::ReplaceSelection { text: text_of() }),
            "replace_range" | "replace" => {
                let start = range_idx(&["start", "from"], 0).unwrap_or(0);
                let end = range_idx(&["end", "to"], 1).unwrap_or(start);
                ops.push(EditOp::ReplaceRange {
                    start,
                    end,
                    text: text_of(),
                });
            }
            "delete_range" | "delete" => {
                let start = range_idx(&["start", "from"], 0).unwrap_or(0);
                let end = range_idx(&["end", "to"], 1).unwrap_or(start);
                ops.push(EditOp::DeleteRange { start, end });
            }
            "set_cursor" => ops.push(EditOp::SetCursor {
                index: idx(&["index", "at", "cursor"]).unwrap_or(0),
            }),
            "move_cursor" | "move" => {
                let delta = ["delta", "by", "offset"]
                    .iter()
                    .find_map(|n| fields.get(*n).and_then(Value::as_i64))
                    .unwrap_or(0);
                ops.push(EditOp::MoveCursor {
                    delta: delta.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                });
            }
            "set_selection" | "select_range" => {
                let sel_get = |names: &[&str]| -> Option<usize> {
                    idx(names).or_else(|| {
                        fields
                            .get("selection")
                            .and_then(Value::as_object)
                            .and_then(|s| {
                                names.iter().find_map(|n| {
                                    s.get(*n).and_then(Value::as_u64).map(|v| v as usize)
                                })
                            })
                    })
                };
                let anchor = sel_get(&["anchor", "start"]).unwrap_or(0);
                let head = sel_get(&["head", "end", "cursor", "index"]).unwrap_or(anchor);
                ops.push(EditOp::SetSelection { anchor, head });
            }
            "clear_selection" => ops.push(EditOp::ClearSelection),
            "undo" => ops.push(EditOp::Undo),
            "redo" => ops.push(EditOp::Redo),
            other => warnings.push(format!("unknown editor op '{other}'; skipped")),
        }
    }
    (ops, warnings)
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub label: String,
    pub insert_text: String,
    pub detail: Option<String>,
    pub source: String,
    pub replace_range: Option<(usize, usize)>,
}
impl Suggestion {
    pub fn new(label: impl Into<String>, source: impl Into<String>) -> Suggestion {
        let label = label.into();
        Suggestion {
            insert_text: label.clone(),
            label,
            detail: None,
            source: source.into(),
            replace_range: None,
        }
    }
    pub fn with_insert(mut self, insert: impl Into<String>) -> Suggestion {
        self.insert_text = insert.into();
        self
    }
    pub fn with_range(mut self, start: usize, end: usize) -> Suggestion {
        self.replace_range = Some((start, end));
        self
    }
    pub fn with_detail(mut self, detail: impl Into<String>) -> Suggestion {
        self.detail = Some(detail.into());
        self
    }
    fn to_json(&self) -> JsonValue {
        json!({
            "label": self.label, "text": self.label,
            "insert_text": self.insert_text, "insert": self.insert_text,
            "detail": self.detail, "annotation": self.detail,
            "source": self.source,
            "replace_range": self.replace_range.map(|(s, e)| json!([s, e])),
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuState {
    pub open: bool,
    pub suggestions: Vec<Suggestion>,
    pub selected: Option<usize>,
}
impl MenuState {
    pub fn is_open(&self) -> bool {
        self.open && !self.suggestions.is_empty()
    }
    pub fn selected_suggestion(&self) -> Option<&Suggestion> {
        self.selected.and_then(|i| self.suggestions.get(i))
    }
    pub fn selected_label(&self) -> Option<String> {
        self.selected_suggestion().map(|s| s.label.clone())
    }
    pub fn set(&mut self, suggestions: Vec<Suggestion>, select_first: bool) {
        self.open = !suggestions.is_empty();
        self.selected = if select_first && !suggestions.is_empty() {
            Some(0)
        } else {
            None
        };
        self.suggestions = suggestions;
    }
    pub fn close(&mut self) {
        self.open = false;
        self.selected = None;
    }
    pub fn dismiss(&mut self) {
        self.close();
    }
    pub fn clear(&mut self) {
        self.suggestions.clear();
        self.close();
    }
    pub fn select_first(&mut self) -> bool {
        if self.suggestions.is_empty() {
            return false;
        }
        self.selected = Some(0);
        self.open = true;
        true
    }
    pub fn next(&mut self) {
        if self.suggestions.is_empty() {
            return;
        }
        self.open = true;
        self.selected = Some(match self.selected {
            Some(i) => (i + 1) % self.suggestions.len(),
            None => 0,
        });
    }
    pub fn previous(&mut self) {
        if self.suggestions.is_empty() {
            return;
        }
        self.open = true;
        self.selected = Some(match self.selected {
            Some(0) | None => self.suggestions.len() - 1,
            Some(i) => i - 1,
        });
    }
    fn take_selected(&mut self) -> Option<Suggestion> {
        self.suggestions.get(self.selected?).cloned()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutocompleteOutcome {
    pub warnings: Vec<String>,
}

pub fn parse_suggestions(
    value: &JsonValue,
    default_source: &str,
    default_range: (usize, usize),
) -> Vec<Suggestion> {
    fn one(
        item: &JsonValue,
        default_source: &str,
        default_range: (usize, usize),
    ) -> Option<Suggestion> {
        match item {
            JsonValue::String(text) => {
                let mut s = Suggestion::new(text.clone(), default_source.to_string());
                s.replace_range = Some(default_range);
                Some(s)
            }
            JsonValue::Object(fields) => {
                let label = ["label", "text", "value", "name"]
                    .iter()
                    .find_map(|n| fields.get(*n).and_then(Value::as_str))?;
                let insert = [
                    "insert_text",
                    "insert",
                    "edit",
                    "replacement",
                    "text",
                    "value",
                ]
                .iter()
                .find_map(|n| fields.get(*n).and_then(Value::as_str))
                .unwrap_or(label)
                .to_string();
                let detail = ["detail", "annotation", "description"]
                    .iter()
                    .find_map(|n| fields.get(*n).and_then(Value::as_str))
                    .map(str::to_string);
                let source = fields
                    .get("source")
                    .and_then(Value::as_str)
                    .unwrap_or(default_source)
                    .to_string();
                let replace_range = fields
                    .get("replace_range")
                    .or_else(|| fields.get("range"))
                    .and_then(Value::as_array)
                    .and_then(|r| {
                        Some((r.first()?.as_u64()? as usize, r.get(1)?.as_u64()? as usize))
                    })
                    .or(Some(default_range));
                Some(Suggestion {
                    label: label.to_string(),
                    insert_text: insert,
                    detail,
                    source,
                    replace_range,
                })
            }
            _ => None,
        }
    }
    match value {
        JsonValue::Null => Vec::new(),
        JsonValue::Array(items) => items
            .iter()
            .filter_map(|i| one(i, default_source, default_range))
            .collect(),
        JsonValue::Object(fields) => {
            for key in ["suggestions", "items", "candidates"] {
                if let Some(inner @ JsonValue::Array(_)) = fields.get(key) {
                    return parse_suggestions(inner, default_source, default_range);
                }
            }
            one(value, default_source, default_range)
                .into_iter()
                .collect()
        }
        other => one(other, default_source, default_range)
            .into_iter()
            .collect(),
    }
}

pub fn default_rank(suggestions: &[Suggestion], prefix: &str) -> Vec<Suggestion> {
    if prefix.is_empty() {
        return suggestions.to_vec();
    }
    let mut ranked: Vec<(u8, usize, Suggestion)> = suggestions
        .iter()
        .enumerate()
        .map(|(index, s)| {
            let bucket = if s.label == prefix {
                0
            } else if s.label.starts_with(prefix) {
                1
            } else if s.label.contains(prefix) {
                2
            } else {
                3
            };
            (bucket, index, s.clone())
        })
        .collect();
    ranked.sort_by_key(|(b, i, _)| (*b, *i));
    ranked.into_iter().map(|(_, _, s)| s).collect()
}

fn reorder_by_rank(suggestions: &[Suggestion], order: &[Suggestion]) -> Vec<Suggestion> {
    let mut used = vec![false; suggestions.len()];
    let mut out: Vec<Suggestion> = Vec::with_capacity(suggestions.len());
    for wanted in order {
        let found = (0..suggestions.len()).find(|&i| {
            !used[i]
                && suggestions[i].label == wanted.label
                && (wanted.insert_text == wanted.label
                    || suggestions[i].insert_text == wanted.insert_text)
        });
        if let Some(index) = found {
            used[index] = true;
            out.push(suggestions[index].clone());
        }
    }
    for (index, s) in suggestions.iter().enumerate() {
        if !used[index] {
            out.push(s.clone());
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandCompletionKind {
    Name,
    Argument,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandCompletionContext {
    pub kind: CommandCompletionKind,
    pub name: String,
    pub prefix: String,
    pub preceding: Vec<String>,
    pub token_range: (usize, usize),
}

pub fn command_completion_context(draft: &str, cursor: usize) -> Option<CommandCompletionContext> {
    let chars: Vec<char> = draft.chars().collect();
    if chars.first() != Some(&'/') {
        return None;
    }
    let cursor = cursor.min(chars.len());
    let mut tokens: Vec<(usize, usize)> = Vec::new();
    let mut start: Option<usize> = None;
    for (index, c) in chars.iter().enumerate() {
        if c.is_whitespace() {
            if let Some(s) = start.take() {
                tokens.push((s, index));
            }
        } else if start.is_none() {
            start = Some(index);
        }
    }
    if let Some(s) = start {
        tokens.push((s, chars.len()));
    }
    let text = |range: (usize, usize)| -> String { chars[range.0..range.1].iter().collect() };
    let current = tokens
        .iter()
        .find(|(s, e)| cursor >= *s && cursor <= *e)
        .copied();
    let first = tokens.first().copied().unwrap_or((0, 1));
    let name_token = text(first);
    let name = name_token.strip_prefix('/').unwrap_or_default().to_string();
    match current {
        Some(range) if range == first => Some(CommandCompletionContext {
            kind: CommandCompletionKind::Name,
            name: String::new(),
            prefix: text((range.0 + 1, cursor)),
            preceding: Vec::new(),
            token_range: range,
        }),
        Some(range) => Some(CommandCompletionContext {
            kind: CommandCompletionKind::Argument,
            name,
            prefix: text((range.0, cursor)),
            preceding: tokens
                .iter()
                .filter(|t| **t != range && t.0 > first.0)
                .map(|t| text(*t))
                .collect(),
            token_range: range,
        }),
        None => Some(CommandCompletionContext {
            kind: CommandCompletionKind::Argument,
            name,
            prefix: String::new(),
            preceding: tokens
                .iter()
                .filter(|t| t.0 > first.0)
                .map(|t| text(*t))
                .collect(),
            token_range: (cursor, cursor),
        }),
    }
}

pub fn command_name_suggestions(
    definitions: &[CommandDefinition],
    ctx: &CommandCompletionContext,
) -> Vec<Suggestion> {
    definitions
        .iter()
        .filter(|d| d.name.starts_with(&ctx.prefix))
        .map(|d| {
            let mut s = Suggestion::new(d.name.clone(), format!("command:{}", d.name))
                .with_insert(format!("/{}", d.name))
                .with_range(ctx.token_range.0, ctx.token_range.1);
            if !d.description.is_empty() {
                s.detail = Some(d.description.clone());
            }
            s
        })
        .collect()
}

pub fn command_argument_suggestions(
    definitions: &[CommandDefinition],
    ctx: &CommandCompletionContext,
) -> Vec<Suggestion> {
    let Some(definition) = definitions.iter().find(|d| d.name == ctx.name) else {
        return Vec::new();
    };
    definition
        .completions
        .iter()
        .filter(|c| c.starts_with(&ctx.prefix))
        .map(|c| {
            Suggestion::new(c.clone(), format!("command:{}", ctx.name))
                .with_range(ctx.token_range.0, ctx.token_range.1)
        })
        .collect()
}

/// Dynamic argument completions through the command registry
/// (static lists and Luau completers both answer here). The wiring
/// worker calls this on Tab / menu refresh for `/command` drafts.
pub async fn command_argument_suggestions_dynamic(
    registry: &CommandRegistry,
    draft: &str,
    cursor: usize,
    services: HostServices,
) -> crate::contracts::ResultOf<Vec<Suggestion>> {
    let Some(ctx) = command_completion_context(draft, cursor) else {
        return Ok(Vec::new());
    };
    if ctx.kind != CommandCompletionKind::Argument {
        return Ok(Vec::new());
    };
    let candidates = registry
        .complete_argument(&ctx.name, &ctx.prefix, &ctx.preceding, services)
        .await?;
    Ok(candidates
        .into_iter()
        .map(|candidate| {
            Suggestion::new(candidate, format!("command:{}", ctx.name))
                .with_range(ctx.token_range.0, ctx.token_range.1)
        })
        .collect())
}

/// Test-only Luau fixtures live in `tests/support/` and are
/// shared with integration tests; never compiled into
/// production.
#[cfg(test)]
#[path = "../../tests/support/editor_fixtures.rs"]
pub(crate) mod editor_fixtures;

// ---------------------------------------------------------------------------
// Tests (offline: scripted Luau fixtures only, ADR 0080)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::editor_fixtures::{
        DROP_BETA_FILTER_OWNER, DROP_BETA_FILTER_SOURCE, REVERSE_RANKER_OWNER,
        REVERSE_RANKER_SOURCE, VIM_EDITOR_OWNER, VIM_EDITOR_SOURCE, WORDS_CONTRIBUTOR_OWNER,
        WORDS_CONTRIBUTOR_SOURCE,
    };
    use super::*;
    use crate::commands::CommandTarget;

    fn def(name: &str, description: &str, completions: &[&str]) -> CommandDefinition {
        CommandDefinition {
            name: name.to_string(),
            description: description.to_string(),
            target: CommandTarget::Frontend,
            owner: "test".to_string(),
            required_args: 0,
            completions: completions.iter().map(|c| c.to_string()).collect(),
            builtin: false,
        }
    }

    async fn load_plugins(plugins: &[(&str, &str)]) -> Loaded {
        let bundled: Vec<(String, String)> = plugins
            .iter()
            .map(|(owner, source)| (owner.to_string(), source.to_string()))
            .collect();
        crate::extensions::host::load(None, bundled)
            .await
            .expect("fixture plugins load")
    }

    fn labels(composer: &Composer) -> Vec<String> {
        composer
            .menu()
            .suggestions
            .iter()
            .map(|s| s.label.clone())
            .collect()
    }

    #[test]
    fn normalize_key_forms() {
        assert_eq!(normalize_key("Ctrl+F"), "ctrl+f");
        assert_eq!(normalize_key("ctrl-f"), "ctrl+f");
        assert_eq!(normalize_key("ESC"), "escape");
        assert_eq!(normalize_key("Enter"), "enter");
        assert_eq!(normalize_key("return"), "enter");
        assert_eq!(normalize_key("alt-enter"), "alt+enter");
        assert_eq!(normalize_key("SHIFT+TAB"), "shift+tab");
        assert_eq!(normalize_key("X"), "X");
        assert_eq!(normalize_key("x"), "x");
        assert_ne!(normalize_key("X"), normalize_key("x"));
        assert_eq!(KeyStroke::new("Ctrl+F").key, "ctrl+f");
        assert_eq!(KeyStroke::character('X').text.as_deref(), Some("X"));
        assert!(KeyStroke::character('x').is_printable());
        assert!(!normalize_key("+").is_empty());
    }

    #[test]
    fn input_event_translation() {
        assert_eq!(
            KeyStroke::from_input_event(&InputEvent::Char('x')),
            Some(KeyStroke::character('x'))
        );
        assert_eq!(
            KeyStroke::from_input_event(&InputEvent::Escape)
                .unwrap()
                .key,
            "escape"
        );
        assert_eq!(
            KeyStroke::from_input_event(&InputEvent::Enter).unwrap().key,
            "enter"
        );
        assert_eq!(
            KeyStroke::from_input_event(&InputEvent::InterruptKey)
                .unwrap()
                .key,
            "ctrl+c"
        );
        assert_eq!(KeyStroke::from_input_event(&InputEvent::Tick), None);
        assert!(matches!(
            KeyStroke::from_input_event(&InputEvent::Resize {
                width: 1,
                height: 1
            }),
            None
        ));
    }

    #[test]
    fn default_typing_unicode_and_grouped_undo() {
        let mut c = Composer::new();
        for ch in "héllo".chars() {
            assert_eq!(
                c.apply_default_key(&KeyStroke::character(ch)),
                DefaultAction::Edited
            );
        }
        assert_eq!(c.draft(), "héllo");
        assert_eq!(c.cursor(), 5);
        assert_eq!(
            c.apply_default_key(&KeyStroke::named("backspace", None)),
            DefaultAction::Edited
        );
        assert_eq!(c.draft(), "héll");
        // The typed run is one undo group (flushed by backspace);
        // the backspace is its own entry.
        assert!(c.undo());
        assert_eq!(c.draft(), "héllo");
        assert!(c.undo());
        assert_eq!(c.draft(), "");
        assert!(!c.undo());
        assert!(c.redo());
        assert_eq!(c.draft(), "héllo");
    }

    #[test]
    fn selection_and_editor_ops_clamp() {
        let mut c = Composer::new();
        c.load_draft("abcdef", 99);
        assert_eq!(c.cursor(), 6);
        c.set_selection(4, 1);
        assert_eq!(c.selected_range(), Some((1, 4)));
        assert!(c.insert_text("X"));
        assert_eq!(c.draft(), "aXef");
        assert_eq!(c.cursor(), 2);
        let changed = c.apply_edit_ops(
            &[
                EditOp::DeleteRange { start: 0, end: 999 },
                EditOp::SetCursor { index: 42 },
            ],
            UndoGroupDirective::None,
        );
        assert!(changed);
        assert_eq!(c.draft(), "");
        assert_eq!(c.cursor(), 0);
        assert!(c.undo());
        assert_eq!(c.draft(), "aXef");
    }

    #[test]
    fn explicit_undo_groups() {
        let mut c = Composer::new();
        c.apply_edit_ops(
            &[EditOp::Insert {
                text: "one".into(),
                at: Some(0),
            }],
            UndoGroupDirective::Begin,
        );
        c.apply_edit_ops(
            &[EditOp::Insert {
                text: " two".into(),
                at: None,
            }],
            UndoGroupDirective::Continue,
        );
        c.apply_edit_ops(
            &[EditOp::Insert {
                text: " three".into(),
                at: None,
            }],
            UndoGroupDirective::End,
        );
        assert_eq!(c.draft(), "one two three");
        assert!(c.undo());
        assert_eq!(c.draft(), "");
    }

    #[test]
    fn editor_response_and_ops_parsing() {
        let (r, _) = EditorResponse::from_json(&json!({"handled": false, "ops": []}));
        assert!(!r.handled);
        let (r, _) = EditorResponse::from_json(&json!({"defer": true}));
        assert!(!r.handled);
        let (r, _) = EditorResponse::from_json(&JsonValue::Null);
        assert!(!r.handled);
        let (r, _) = EditorResponse::from_json(&json!("handled"));
        assert!(r.handled);
        let (r, warnings) = EditorResponse::from_json(&json!({
            "handled": true,
            "ops": [
                {"op": "insert", "text": "x", "at": 1},
                {"op": "delete_range", "start": 0, "end": 2},
                {"op": "bogus_op"}
            ],
            "undo_group": "begin_end",
            "menu": "dismiss"
        }));
        assert!(r.handled);
        assert_eq!(r.ops.len(), 2);
        assert_eq!(r.undo_group, UndoGroupDirective::BeginEnd);
        assert_eq!(r.menu_action, Some(MenuAction::Dismiss));
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("bogus_op"));
        let (r, _) = EditorResponse::from_json(&json!({"ops": [], "begin_group": true}));
        assert_eq!(r.undo_group, UndoGroupDirective::Begin);
    }

    #[test]
    fn shortcut_resolution_priority_tie_and_scope() {
        let action = |owner: &str,
                      name: &str,
                      view: Option<&str>,
                      scope: ActionScope,
                      shortcut: &str,
                      priority: i64| ViewActionRegistration {
            owner: owner.to_string(),
            action_name: name.to_string(),
            view_id: view.map(str::to_string),
            scope,
            shortcut: Some(shortcut.to_string()),
            priority,
            export: name.to_string(),
        };
        let focused = ViewFocus::new("peek-owner", "peek");
        let actions = vec![
            action(
                "peek-owner",
                "close",
                Some("peek"),
                ActionScope::Local,
                "Ctrl+F",
                1,
            ),
            action(
                "peek-owner",
                "other-view",
                Some("tree"),
                ActionScope::Local,
                "ctrl+f",
                9,
            ),
            action(
                "global-owner",
                "search",
                None,
                ActionScope::Global,
                "ctrl+f",
                9,
            ),
        ];
        match resolve_local_shortcut(&actions, "ctrl+f", &focused) {
            ShortcutResolution::Action(a) => assert_eq!(a.action_name, "close"),
            other => panic!("expected local close, got {other:?}"),
        }
        match resolve_global_shortcut(&actions, "ctrl+f") {
            ShortcutResolution::Action(a) => assert_eq!(a.action_name, "search"),
            other => panic!("expected global search, got {other:?}"),
        }
        assert_eq!(
            resolve_global_shortcut(&actions, "ctrl+q"),
            ShortcutResolution::Miss
        );
        let tied = vec![
            action("a-owner", "one", None, ActionScope::Global, "ctrl+k", 3),
            action("b-owner", "two", None, ActionScope::Global, "ctrl+k", 3),
            action("c-owner", "low", None, ActionScope::Global, "ctrl+k", 1),
        ];
        match resolve_global_shortcut(&tied, "ctrl+k") {
            ShortcutResolution::Tie {
                key,
                candidates,
                warning,
            } => {
                assert_eq!(key, "ctrl+k");
                assert_eq!(candidates.len(), 2);
                assert!(warning.contains("a-owner.one") && warning.contains("b-owner.two"));
            }
            other => panic!("expected tie, got {other:?}"),
        }
        let prioritized = vec![
            action("a-owner", "low", None, ActionScope::Global, "ctrl+k", 1),
            action("b-owner", "high", None, ActionScope::Global, "ctrl+k", 5),
        ];
        match resolve_global_shortcut(&prioritized, "ctrl+k") {
            ShortcutResolution::Action(a) => assert_eq!(a.action_name, "high"),
            other => panic!("expected high priority, got {other:?}"),
        }
    }

    #[test]
    fn command_completion_contexts() {
        let ctx = command_completion_context("/se", 3).expect("name context");
        assert_eq!(ctx.kind, CommandCompletionKind::Name);
        assert_eq!(ctx.prefix, "se");
        let ctx = command_completion_context("/model gp", 9).expect("arg context");
        assert_eq!(ctx.kind, CommandCompletionKind::Argument);
        assert_eq!(ctx.name, "model");
        assert_eq!(ctx.prefix, "gp");
        assert_eq!(ctx.token_range, (7, 9));
        let ctx = command_completion_context("/model ", 7).expect("fresh arg");
        assert_eq!(ctx.kind, CommandCompletionKind::Argument);
        assert_eq!(ctx.prefix, "");
        assert_eq!(ctx.token_range, (7, 7));
        assert!(command_completion_context("hello", 2).is_none());
        let defs = vec![
            def("search", "Find text", &[]),
            def("model", "Switch model", &["gpt-x", "gpt-y", "claude-z"]),
            def("send", "Send", &[]),
        ];
        let ctx = command_completion_context("/s", 2).unwrap();
        let names: Vec<String> = command_name_suggestions(&defs, &ctx)
            .iter()
            .map(|s| s.label.clone())
            .collect();
        assert_eq!(names, vec!["search".to_string(), "send".to_string()]);
        let ctx = command_completion_context("/model gpt-", 11).unwrap();
        let args: Vec<String> = command_argument_suggestions(&defs, &ctx)
            .iter()
            .map(|s| s.label.clone())
            .collect();
        assert_eq!(args, vec!["gpt-x".to_string(), "gpt-y".to_string()]);
    }

    #[test]
    fn default_ranking_is_stable_by_match_class() {
        let mk = |label: &str| Suggestion::new(label, "test");
        let input = vec![mk("beta"), mk("alpha"), mk("alpine"), mk("a")];
        let ranked = default_rank(&input, "a");
        let labels: Vec<String> = ranked.iter().map(|s| s.label.clone()).collect();
        assert_eq!(
            labels,
            vec![
                "a".to_string(),
                "alpha".to_string(),
                "alpine".to_string(),
                "beta".to_string()
            ]
        );
    }

    #[test]
    fn parse_suggestion_shapes() {
        let range = (0, 2);
        let parsed = parse_suggestions(
            &json!(["alpha", {"label": "alpine", "detail": "d"}]),
            "src",
            range,
        );
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].insert_text, "alpha");
        assert_eq!(parsed[0].replace_range, Some(range));
        assert_eq!(parsed[1].detail.as_deref(), Some("d"));
        let wrapped = parse_suggestions(
            &json!({"suggestions": [{"text": "/model", "insert_text": "/model "}]}),
            "src",
            range,
        );
        assert_eq!(wrapped.len(), 1);
        assert_eq!(wrapped[0].insert_text, "/model ");
        assert!(parse_suggestions(&JsonValue::Null, "src", range).is_empty());
    }

    const SEARCH_ACTION_SOURCE: &str = r#"
return { setup = function()
    mote.register_action("search", function() return "searched" end,
        { scope = "global", shortcut = "ctrl+f", priority = 5 })
end }
"#;

    #[tokio::test]
    async fn vim_insert_normal_and_ctrl_f_routing() {
        let loaded = load_plugins(&[
            (VIM_EDITOR_OWNER, VIM_EDITOR_SOURCE),
            ("search-fixture", SEARCH_ACTION_SOURCE),
        ])
        .await;
        assert!(loaded.selected_editor().is_some());
        let mut c = Composer::new();
        let ctx = RouteContext::composer();
        for ch in "hi".chars() {
            let out = c.route_key(&loaded, &KeyStroke::character(ch), &ctx).await;
            assert_eq!(out, RouteOutcome::EditorHandled);
        }
        assert_eq!(c.draft(), "hi");
        assert_eq!(c.cursor(), 2);
        // Insert-mode ctrl+f defers -> global search action wins.
        let out = c.route_key(&loaded, &KeyStroke::new("ctrl+f"), &ctx).await;
        match out {
            RouteOutcome::ViewAction(a) => {
                assert_eq!(a.action_name, "search");
                assert_eq!(a.scope, ActionScope::Global);
            }
            other => panic!("expected global search, got {other:?}"),
        }
        assert_eq!(c.draft(), "hi");
        // Escape: editor handles (normal mode, cursor left, menu dismiss).
        let out = c
            .route_key(&loaded, &KeyStroke::named("escape", None), &ctx)
            .await;
        assert_eq!(out, RouteOutcome::EditorHandled);
        assert_eq!(c.cursor(), 1);
        // Normal-mode ctrl+f is consumed by the editor (stays put).
        let out = c.route_key(&loaded, &KeyStroke::new("ctrl+f"), &ctx).await;
        assert_eq!(out, RouteOutcome::EditorHandled);
        // Normal motions.
        c.route_key(&loaded, &KeyStroke::character('h'), &ctx).await;
        assert_eq!(c.cursor(), 0);
        c.route_key(&loaded, &KeyStroke::character('$'), &ctx).await;
        assert_eq!(c.cursor(), 2);
        c.route_key(&loaded, &KeyStroke::character('h'), &ctx).await;
        assert_eq!(c.cursor(), 1);
        c.route_key(&loaded, &KeyStroke::character('x'), &ctx).await;
        assert_eq!(c.draft(), "h");
        c.route_key(&loaded, &KeyStroke::character('u'), &ctx).await;
        assert_eq!(c.draft(), "hi", "warnings: {:?}", c.warnings());
        // Re-enter insert, type, escape, undo the whole insert session.
        c.route_key(&loaded, &KeyStroke::character('A'), &ctx).await;
        c.route_key(&loaded, &KeyStroke::character('!'), &ctx).await;
        assert_eq!(c.draft(), "hi!");
        c.route_key(&loaded, &KeyStroke::named("escape", None), &ctx)
            .await;
        c.route_key(&loaded, &KeyStroke::character('u'), &ctx).await;
        assert_eq!(
            c.draft(),
            "hi",
            "insert session undoes as one group; warnings: {:?}",
            c.warnings()
        );
    }

    const DEFER_ESCAPE_SOURCE: &str = r#"
return { setup = function()
    mote.register_editor(function(t)
        if t.key == "escape" then
            return { handled = false }
        end
        return { handled = true, ops = {} }
    end)
    mote.register_action("interrupt", function() return "interrupted" end,
        { scope = "global", shortcut = "escape", priority = 10 })
end }
"#;

    #[tokio::test]
    async fn deferred_escape_dismisses_menu_before_global() {
        let loaded = load_plugins(&[("defer-fixture", DEFER_ESCAPE_SOURCE)]).await;
        let mut c = Composer::new();
        c.load_draft("al", 2);
        c.set_suggestions(vec![Suggestion::new("alpha", "test")], true);
        assert!(c.menu().open);
        let out = c
            .route_key(
                &loaded,
                &KeyStroke::named("escape", None),
                &RouteContext::composer(),
            )
            .await;
        assert_eq!(out, RouteOutcome::MenuHandled(MenuAction::Dismiss));
        assert!(!c.menu().open);
    }

    const VIEW_ACTIONS_SOURCE: &str = r#"
return { setup = function()
    mote.register_action("close", function() return "closed" end,
        { view = "peek", scope = "local", shortcut = "ctrl+f", priority = 1 })
    mote.register_action("search", function() return "searched" end,
        { scope = "global", shortcut = "ctrl+f", priority = 9 })
end }
"#;

    #[tokio::test]
    async fn focused_view_local_precedes_and_miss_defers_to_view() {
        let loaded = load_plugins(&[("view-fixture", VIEW_ACTIONS_SOURCE)]).await;
        let mut c = Composer::new();
        let peek = RouteContext::view(ViewFocus::new("view-fixture", "peek"));
        let out = c.route_key(&loaded, &KeyStroke::new("ctrl+f"), &peek).await;
        match out {
            RouteOutcome::ViewAction(a) => {
                assert_eq!(a.action_name, "close");
                assert_eq!(a.scope, ActionScope::Local);
                assert_eq!(a.view_id.as_deref(), Some("peek"));
            }
            other => panic!("expected local close, got {other:?}"),
        }
        let tree = RouteContext::view(ViewFocus::new("view-fixture", "tree"));
        let out = c.route_key(&loaded, &KeyStroke::new("ctrl+f"), &tree).await;
        assert_eq!(out, RouteOutcome::FocusedViewInput);
    }

    #[tokio::test]
    async fn autocomplete_contributor_filter_ranker_pipeline() {
        let loaded = load_plugins(&[
            (WORDS_CONTRIBUTOR_OWNER, WORDS_CONTRIBUTOR_SOURCE),
            (DROP_BETA_FILTER_OWNER, DROP_BETA_FILTER_SOURCE),
            (REVERSE_RANKER_OWNER, REVERSE_RANKER_SOURCE),
        ])
        .await;
        assert_eq!(loaded.autocomplete_contributors().len(), 1);
        assert_eq!(loaded.autocomplete_filters().len(), 1);
        assert!(loaded.selected_ranker().is_some());
        let mut c = Composer::new();
        c.load_draft("a", 1);
        let outcome = c.refresh_suggestions(&loaded).await;
        assert!(
            outcome.warnings.is_empty(),
            "warnings: {:?}",
            outcome.warnings
        );
        // Contributor(prefix "a") -> [alpha, alpine]; filter keeps
        // both; reverse ranker -> [alpine, alpha].
        assert_eq!(labels(&c), vec!["alpine".to_string(), "alpha".to_string()]);
        let accepted = c.menu_accept().expect("selected suggestion");
        assert_eq!(accepted.label, "alpine");
        assert_eq!(c.draft(), "alpine");
        assert!(!c.menu().open);
    }

    #[tokio::test]
    async fn autocomplete_without_extensions_uses_command_seed() {
        let loaded = load_plugins(&[]).await;
        let defs = vec![def("search", "Find", &[]), def("send", "Send", &[])];
        let mut c = Composer::new();
        c.load_draft("/s", 2);
        let outcome = c.refresh_suggestions_for(&loaded, Some(&defs)).await;
        assert!(outcome.warnings.is_empty());
        assert_eq!(labels(&c), vec!["search".to_string(), "send".to_string()]);
        let accepted = c.menu_accept().expect("selected");
        assert_eq!(accepted.insert_text, "/search");
        assert_eq!(c.draft(), "/search");
    }

    #[tokio::test]
    async fn no_editor_fallback_is_default_editing_and_submit() {
        let loaded = load_plugins(&[]).await;
        let mut c = Composer::new();
        let ctx = RouteContext::composer();
        let out = c.route_key(&loaded, &KeyStroke::character('x'), &ctx).await;
        assert_eq!(out, RouteOutcome::DefaultEdited);
        assert_eq!(c.draft(), "x");
        let out = c
            .route_key(&loaded, &KeyStroke::named("enter", None), &ctx)
            .await;
        assert_eq!(out, RouteOutcome::Submit);
        assert_eq!(c.take_draft(), "x");
        assert_eq!(c.draft(), "");
    }
}
