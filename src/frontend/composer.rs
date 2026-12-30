//! Composer editing state, input routing and autocomplete menu
//! (Phase 6B).
//!
//! Rust owns the shared editing state (decision 0026): the draft,
//! cursor and selection (Unicode scalar indices), grouped undo/redo
//! and the autocomplete menu. Lua extensions replace *interpretation*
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

mod menu;
mod recall;

use anyhow::Context as _;
use std::cell::Cell;

use serde_json::{Value, json};
use unicode_segmentation::UnicodeSegmentation;

use super::composer_elements::{Elements, Labels, Pasted, is_element_char};
use super::shown::ShownAs;
use super::styled::{Alignment, Attributes, Caret, Padding, Span, StyledLine, Token};
use crate::contracts::UserText;

use super::input::InputEvent;
use crate::commands::{CommandDefinition, CommandRegistry};
use crate::contracts::{ActionScope, ActionState, JsonValue, ViewActionRegistration};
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
    if raw == " " {
        return "space".to_string();
    }
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    // A final separator is the key itself: `-`, `ctrl+-`, `ctrl++`.
    let (raw, separator) = match raw.strip_suffix(['+', '-']) {
        Some("") => return raw.to_string(),
        Some(rest) => (rest, raw.chars().next_back()),
        None => (raw, None),
    };
    let mut parts: Vec<String> = raw
        .split(['+', '-'])
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return String::new();
    }
    if let Some(separator) = separator {
        parts.push(separator.to_string());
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
    /// Select `anchor..head`. The cursor goes to `cursor`, or to `head`
    /// without one, so an editor can draw it inside the selection.
    SetSelection {
        anchor: usize,
        head: usize,
        cursor: Option<usize>,
    },
    ClearSelection,
    Undo,
    Redo,
    /// Recall the next older submitted prompt.
    HistoryPrevious,
    /// Recall the next newer one, then the draft the recall started from.
    HistoryNext,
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
    /// Opened by the selected editor. Default editing keys join it instead
    /// of ending it, so everything typed in between is one undo step.
    by_editor: bool,
}

/// How the selected editor wants the composer drawn. It keeps the last one
/// it returned. A replaced draft and a changed host return to the one the
/// editor registered with, and a failure of the editor to the default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditorPresentation {
    /// The shape of the terminal cursor on the draft.
    pub cursor: Caret,
    /// Short text shown in a row the composer already has.
    pub label: Option<String>,
}

/// Widest editor label, in cells.
const EDITOR_LABEL_WIDTH: usize = 24;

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
    layout_width: Cell<usize>,
    preferred_column: Option<usize>,
    known_commands: Vec<String>,
    /// Where the menu was last dismissed: the start of the word and the text
    /// up to its first letter.
    dismissed: Option<(usize, String)>,
    /// The last accepted suggestion asked for the menu to stay open.
    reopen: bool,
    /// Text removed by the last word or line deletion, for Ctrl+Y.
    killed: String,
    /// Changes when the draft stops being the one the editor was editing:
    /// submitted, cleared, restored, loaded or edited externally.
    draft_epoch: u64,
    editor_presentation: EditorPresentation,
    /// What the selected editor registered to start from, and the default
    /// without one.
    initial_presentation: EditorPresentation,
    recall: recall::Recall,
    elements: Elements,
}

impl Composer {
    pub fn new() -> Composer {
        Composer::default()
    }
    /// The draft as edited, where a large paste is one character.
    pub fn draft(&self) -> &str {
        &self.draft
    }
    /// The message that sending the draft makes: what [`Composer::take_draft`]
    /// returns, with its chips.
    pub fn message(&self) -> UserText {
        self.elements.message(self.draft.trim_end())
    }

    /// The draft with the full text of every large paste.
    pub fn expanded_draft(&self) -> String {
        self.elements.expand(&self.draft)
    }
    #[cfg(test)]
    pub(super) fn labels(&self) -> Labels {
        self.elements.labels(&self.draft)
    }
    /// `text` that was sent from this composer and came back, with each large
    /// paste that is still in it unchanged collapsed again.
    pub(super) fn collapse(&mut self, text: &str) -> String {
        self.elements.collapse(text, |_| true)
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
    pub fn draft_epoch(&self) -> u64 {
        self.draft_epoch
    }
    pub fn editor_presentation(&self) -> &EditorPresentation {
        &self.editor_presentation
    }
    /// Drop what the selected editor left behind: its undo group and its
    /// presentation. Used when it fails. The draft stays.
    pub fn reset_editor(&mut self) {
        if self.editor_group_open() {
            self.end_undo_group();
        }
        self.editor_presentation = EditorPresentation::default();
    }
    /// The host changed: start from what its selected editor registered with,
    /// or from the default without an editor.
    pub fn set_editor(&mut self, initial: EditorPresentation) {
        self.reset_editor();
        self.editor_presentation = initial.clone();
        self.initial_presentation = initial;
    }
    fn new_draft_epoch(&mut self) {
        self.draft_epoch = self.draft_epoch.wrapping_add(1);
        self.dismissed = None;
        self.editor_presentation = self.initial_presentation.clone();
    }
    fn editor_group_open(&self) -> bool {
        self.open_group
            .as_ref()
            .is_some_and(|group| group.by_editor)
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
        self.preferred_column = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.open_group = None;
        self.typing_run = false;
        self.menu.close();
        self.end_browsing();
        self.new_draft_epoch();
    }

    /// Replace the whole draft in one undo step (unlike
    /// [`Composer::load_draft`], which starts a new history) and put the
    /// cursor at the end. A large paste made in this composer collapses again.
    /// Returns whether the text changed.
    pub fn replace_draft(&mut self, text: &str) -> bool {
        self.replace_known(text, |_| true)
    }

    /// [`Composer::replace_draft`] with this draft as an external editor left
    /// it. Only pastes the draft held collapse again: others are new text.
    pub fn replace_edited(&mut self, text: &str) -> bool {
        let before = self.draft.clone();
        self.replace_known(text, |element| before.contains(element))
    }

    fn replace_known(&mut self, text: &str, among: impl Fn(char) -> bool) -> bool {
        self.end_undo_group();
        self.new_draft_epoch();
        self.menu.close();
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let text = self.elements.collapse(&text, among);
        if text == self.draft {
            self.set_cursor(self.char_len());
            return false;
        }
        self.replace_range(0, self.char_len(), &text)
    }

    /// Clear the draft and return its expanded text. Spaces at its end are
    /// dropped, but never from a large paste.
    pub fn take_draft(&mut self) -> String {
        let text = self.elements.expand(self.draft.trim_end());
        self.load_draft("", 0);
        text
    }

    /// End the group default editing opened. One the editor opened stays
    /// open until the editor, undo, redo or a new draft ends it.
    fn end_default_undo_group(&mut self) {
        if self.editor_group_open() {
            self.typing_run = false;
        } else {
            self.end_undo_group();
        }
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
        self.end_browsing();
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
        self.end_browsing();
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
            self.end_browsing();
            self.redo_stack.clear();
            match directive {
                UndoGroupDirective::Begin => {
                    if let Some(group) = &mut self.open_group {
                        group.changed = true;
                    } else {
                        self.open_group = Some(OpenGroup {
                            snapshot: before.clone(),
                            changed: true,
                            by_editor: false,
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
                by_editor: false,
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
                EditOp::SetSelection {
                    anchor,
                    head,
                    cursor,
                } => {
                    let (a, h) = (self.clamp(*anchor), self.clamp(*head));
                    self.selection = Some((a, h));
                    self.cursor = cursor.map_or(h, |cursor| self.clamp(cursor));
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
                EditOp::HistoryPrevious => self.history_previous(),
                EditOp::HistoryNext => self.history_next(),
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
        let changed = self.draft != before_text;
        self.preferred_column = None;
        changed
    }

    /// Apply the selected editor's edits. A group it begins is its own: it
    /// starts after any typing group, and default keys do not end it.
    fn apply_editor_ops(&mut self, ops: &[EditOp], directive: UndoGroupDirective) {
        let begins = directive == UndoGroupDirective::Begin && !self.editor_group_open();
        if begins {
            self.end_undo_group();
        }
        self.apply_edit_ops(ops, directive);
        if begins && let Some(group) = &mut self.open_group {
            group.by_editor = true;
        }
        self.typing_run = false;
    }

    /// Paste `text` as one undo step, without any plugin's paste handler.
    pub fn paste(&mut self, text: &str) {
        let text = self.elements.paste(text);
        self.apply_default_key(&KeyStroke::named("paste", Some(text)));
    }

    /// Paste `text` as a paste handler that answered `answer` would have it.
    #[cfg(test)]
    pub(super) fn paste_answered(&mut self, text: &str, answer: &serde_json::Value) {
        let answer = Pasted::from_json(answer).unwrap().unwrap();
        let text = self.elements.pasted(text, answer);
        self.apply_default_key(&KeyStroke::named("paste", Some(text)));
    }

    pub fn insert_text(&mut self, text: &str) -> bool {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        self.apply_edit_ops(
            &[EditOp::ReplaceSelection { text: normalized }],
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
        self.preferred_column = None;
    }
    pub fn set_selection(&mut self, anchor: usize, head: usize) {
        let (a, h) = (self.clamp(anchor), self.clamp(head));
        self.selection = Some((a, h));
        self.cursor = h;
        self.typing_run = false;
        self.preferred_column = None;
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
            || (key == "paste" && stroke.text.as_ref().is_some_and(|t| !t.is_empty()))
        {
            let text = stroke.text.clone().expect("printable text");
            if key == "paste" {
                self.end_default_undo_group();
                self.insert_text(&text);
            } else {
                self.insert_typed_text(&text);
            }
            return DefaultAction::Edited;
        }
        // Terminals that report it can also say Shift+Enter; it is the
        // same newline as Ctrl+J and joins the typing run.
        if matches!(key, "shift+enter" | "ctrl+shift+enter") {
            self.insert_typed_text("\n");
            return DefaultAction::Edited;
        }
        self.end_default_undo_group();
        match key {
            "ctrl+a" => self.apply_default_key(&KeyStroke::named("home", None)),
            "ctrl+e" => self.apply_default_key(&KeyStroke::named("end", None)),
            "ctrl+b" => self.apply_default_key(&KeyStroke::named("left", None)),
            "ctrl+f" => self.apply_default_key(&KeyStroke::named("right", None)),
            "ctrl+h" => self.apply_default_key(&KeyStroke::named("backspace", None)),
            "ctrl+home" => {
                self.set_cursor(0);
                DefaultAction::Edited
            }
            "ctrl+end" => {
                self.set_cursor(self.char_len());
                DefaultAction::Edited
            }
            "alt+left" | "ctrl+left" | "alt+b" => {
                let target = word_start_before(&self.draft, self.cursor);
                self.set_cursor(target);
                DefaultAction::Edited
            }
            "alt+right" | "ctrl+right" | "alt+f" => {
                let target = word_end_after(&self.draft, self.cursor);
                self.set_cursor(target);
                DefaultAction::Edited
            }
            "ctrl+w" | "alt+backspace" | "ctrl+backspace" => {
                let word_start = match key {
                    "ctrl+w" => unbroken_text_start_before,
                    _ => word_start_before,
                };
                // Stop at the line start; from there join the lines.
                let start = match line_start_offset(&self.draft, self.cursor) {
                    start if start == self.cursor => self.previous_grapheme_boundary(self.cursor),
                    start => word_start(&self.draft, self.cursor).max(start),
                };
                self.kill(start, self.cursor)
            }
            "alt+d" | "alt+delete" | "ctrl+delete" => {
                let end = match line_end_offset(&self.draft, self.cursor) {
                    end if end == self.cursor => self.next_grapheme_boundary(self.cursor),
                    end => word_end_after(&self.draft, self.cursor).min(end),
                };
                self.kill(self.cursor, end)
            }
            "ctrl+u" => {
                let start = match line_start_offset(&self.draft, self.cursor) {
                    start if start == self.cursor => self.previous_grapheme_boundary(self.cursor),
                    start => start,
                };
                self.kill(start, self.cursor)
            }
            "ctrl+k" => {
                let end = match line_end_offset(&self.draft, self.cursor) {
                    end if end == self.cursor => self.next_grapheme_boundary(self.cursor),
                    end => end,
                };
                self.kill(self.cursor, end)
            }
            "ctrl+y" => {
                if !self.killed.is_empty() {
                    let text = self.killed.clone();
                    self.insert_text(&text);
                }
                DefaultAction::Edited
            }
            // Legacy terminals send one byte (0x1F) for Ctrl+-, Ctrl+_ and
            // Ctrl+7, which crossterm names Ctrl+7.
            "ctrl+-" | "ctrl+_" | "ctrl+7" | "ctrl+shift+-" | "ctrl+shift+_" => {
                self.undo();
                DefaultAction::Edited
            }
            // The undo chords with Alt for Ctrl. Without a keyboard protocol
            // these arrive as Escape and the character, so they stay distinct.
            "alt+-" | "alt+_" | "alt+shift+-" | "alt+shift+_" => {
                self.redo();
                DefaultAction::Edited
            }
            // Left alone on an empty draft, where it means "leave Mote".
            "ctrl+d" if !self.draft.is_empty() => {
                self.apply_default_key(&KeyStroke::named("delete", None))
            }
            "backspace" => {
                match self.selected_range() {
                    Some((s, e)) => {
                        self.delete_range(s, e);
                    }
                    None if self.cursor > 0 => {
                        let start = self.previous_grapheme_boundary(self.cursor);
                        let at = self.cursor;
                        self.delete_range(start, at);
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
                        let end = self.next_grapheme_boundary(at);
                        self.delete_range(at, end);
                    }
                    None => {}
                }
                DefaultAction::Edited
            }
            "left" => {
                let target = self.previous_grapheme_boundary(self.cursor);
                self.set_cursor(target);
                DefaultAction::Edited
            }
            "right" => {
                let target = self.next_grapheme_boundary(self.cursor);
                self.set_cursor(target);
                DefaultAction::Edited
            }
            "home" => {
                let target = line_start_offset(&self.draft, self.cursor);
                self.set_cursor(target);
                DefaultAction::Edited
            }
            "end" => {
                let target = line_end_offset(&self.draft, self.cursor);
                self.set_cursor(target);
                DefaultAction::Edited
            }
            // Past the first or last row, Up and Down walk earlier prompts.
            "up" => {
                if !self.move_vertical(-1) {
                    self.history_previous();
                }
                DefaultAction::Edited
            }
            "down" => {
                if !self.move_vertical(1) {
                    self.history_next();
                }
                DefaultAction::Edited
            }
            "enter" if self.continue_line() => DefaultAction::Edited,
            // Terminals without a keyboard protocol send plain Enter for
            // the Ctrl and Cmd chords, so they keep submitting.
            "enter" | "alt+enter" | "ctrl+enter" | "meta+enter" => DefaultAction::Submit,
            _ => DefaultAction::Unhandled,
        }
    }

    /// Backslash+Enter: replace the unescaped backslash immediately before
    /// the cursor with a newline, in one undo step. An even run of
    /// backslashes is escaped text and an active selection is not a
    /// continuation; both return `false` so Enter submits.
    pub fn continue_line(&mut self) -> bool {
        let run = self
            .draft
            .chars()
            .take(self.cursor)
            .fold(0usize, |run, c| if c == '\\' { run + 1 } else { 0 });
        if run % 2 == 0 || self.selected_range().is_some() {
            return false;
        }
        self.end_default_undo_group();
        self.replace_range(self.cursor - 1, self.cursor, "\n")
    }

    /// Delete the selection, or `start..end` without one, keeping the text
    /// for Ctrl+Y.
    fn kill(&mut self, start: usize, end: usize) -> DefaultAction {
        let (start, end) = self.selected_range().unwrap_or((start, end));
        if start < end {
            self.killed = self.draft.chars().skip(start).take(end - start).collect();
            self.delete_range(start, end);
        }
        DefaultAction::Edited
    }

    fn previous_grapheme_boundary(&self, at: usize) -> usize {
        previous_grapheme_boundary(&self.draft, at)
    }

    fn next_grapheme_boundary(&self, at: usize) -> usize {
        next_grapheme_boundary(&self.draft, at)
    }

    fn move_vertical(&mut self, delta: isize) -> bool {
        let width = match self.layout_width.get() {
            0 => usize::MAX / 4,
            width => width,
        };
        let layout = ComposerLayout::new(
            &self.draft,
            width,
            self.cursor,
            self.elements.labels(&self.draft),
        );
        let (row, column) = layout.cursor_position();
        let target = row as isize + delta;
        // After a last row that is full, the cursor has a row of its own.
        let end = ComposerLayout::new(
            &self.draft,
            width,
            usize::MAX,
            self.elements.labels(&self.draft),
        );
        if target < 0 || target as usize >= layout.rows.len().max(end.rows.len()) {
            return false;
        }
        let preferred = self.preferred_column.unwrap_or(column);
        self.preferred_column = Some(preferred);
        self.cursor = layout.cursor_in_row(&self.draft, target as usize, preferred);
        self.selection = None;
        self.typing_run = false;
        true
    }

    fn complete_known_slash_command(&self) -> bool {
        let trimmed = self.draft.trim();
        let Some(rest) = trimmed.strip_prefix('/') else {
            return false;
        };
        let Some(name) = rest.split_whitespace().next() else {
            return false;
        };
        if name.is_empty() || name != rest {
            return false;
        }
        let Some(selected) = self.menu.selected_suggestion() else {
            return false;
        };
        if selected.insert_text != trimmed
            || selected.label != trimmed
            || selected.source != format!("command:{name}")
        {
            return false;
        }
        if self.known_commands.iter().any(|known| known == name) {
            return true;
        }
        crate::commands::builtin_definitions()
            .iter()
            .any(|definition| definition.name == name)
    }

    /// The draft's rows as wrapped at the composer's last drawn width, as
    /// `(start, end)` offsets. A line break belongs to no row. Before the
    /// first draw each logical line is one row.
    fn wrapped_rows(&self) -> Vec<(usize, usize)> {
        let width = match self.layout_width.get() {
            0 => usize::MAX / 4,
            width => width,
        };
        let labels = self.elements.labels(&self.draft);
        let mut rows = Vec::new();
        let (mut start, mut offset, mut used) = (0usize, 0usize, 0usize);
        for grapheme in self.draft.graphemes(true) {
            let end = offset + grapheme.chars().count();
            if is_line_break(grapheme) {
                rows.push((start, offset));
                (start, used) = (end, 0);
            } else {
                let mut cells = layout_width(grapheme, used, width, &labels);
                if cells > 0 && used > 0 && used + cells > width {
                    rows.push((start, offset));
                    (start, used) = (offset, 0);
                    cells = layout_width(grapheme, 0, width, &labels);
                }
                used += cells;
            }
            offset = end;
        }
        rows.push((start, offset));
        rows
    }

    /// The one table argument offered to the selected editor. What is unset
    /// is left out, so Lua reads `nil`.
    pub fn editor_input_table(&self, stroke: &KeyStroke, ctx: &RouteContext) -> JsonValue {
        let (token_start, token_end, prefix) = self.current_token();
        let rows: Vec<JsonValue> = self
            .wrapped_rows()
            .into_iter()
            .map(|(start, end)| json!({"start": start, "end": end}))
            .collect();
        let mut table = json!({
            "turn_active": ctx.turn_active,
            "draft_epoch": self.draft_epoch,
            "rows": rows,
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
        });
        if let Some(fields) = table.as_object_mut() {
            fields.retain(|_, value| !value.is_null());
        }
        table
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
        // An editor gets the character that stands for a paste, so it inserts,
        // keeps and moves it like any other.
        let text = match (key.as_str(), &stroke.text) {
            ("paste", Some(text)) if ctx.focused_view.is_none() => {
                Some(self.pasted(loaded, text).await)
            }
            (_, text) => text.clone(),
        };
        let stroke = KeyStroke {
            key: key.clone(),
            text,
        };
        let actions = applicable_actions(
            loaded,
            &ActionState {
                turn_active: ctx.turn_active,
                draft_present: !self.draft().is_empty(),
                queue_present: ctx.queue_present,
                shown: ctx.shown,
                visible_views: ctx.visible_views.clone(),
            },
        );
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
            let table = self.editor_input_table(&stroke, ctx);
            match loaded.handle_editor_input(vec![table], None).await {
                Ok(Some(result)) => {
                    let (response, parse_warnings) = EditorResponse::from_json(&result);
                    self.warnings.extend(parse_warnings);
                    if response.handled {
                        self.apply_editor_ops(&response.ops, response.undo_group);
                        self.warnings.extend(response.warnings.iter().cloned());
                        self.apply_menu_action(response.menu_action);
                        if let Some(presentation) = response.presentation {
                            self.editor_presentation = presentation;
                        }
                        return if response.submit {
                            RouteOutcome::Submit
                        } else {
                            RouteOutcome::EditorHandled {
                                menu_dismissed: response.menu_action == Some(MenuAction::Dismiss),
                            }
                        };
                    }
                }
                Ok(None) => {}
                Err(fault) => {
                    self.reset_editor();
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

    /// What a paste puts in the draft: what the first paste handler that
    /// answers makes of it, or the default.
    async fn pasted(&mut self, loaded: &Loaded, text: &str) -> String {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        for handler in loaded.paste_handlers() {
            let paste = json!({
                "text": text,
                "lines": text.lines().count(),
                "chars": text.chars().count(),
                "draft": self.draft,
                "cursor": self.cursor,
            });
            let failed = match loaded.invoke_paste_handler(&handler, vec![paste]).await {
                Ok(answer) => match Pasted::from_json(&answer) {
                    Ok(Some(answer)) => return self.elements.pasted(&text, answer),
                    Ok(None) => continue,
                    Err(error) => format!("{error:#}"),
                },
                Err(fault) => format!("{fault:?}"),
            };
            self.warnings.push(format!(
                "paste handler of {} failed: {failed}",
                handler.owner
            ));
        }
        self.elements.paste(&text)
    }

    fn apply_menu_action(&mut self, action: Option<MenuAction>) {
        match action {
            Some(MenuAction::Dismiss) => self.dismiss_menu(),
            Some(MenuAction::Accept) => {
                let _ = self.menu_accept();
            }
            Some(MenuAction::Next) => self.menu_next(),
            Some(MenuAction::Previous) => self.menu_previous(),
            Some(MenuAction::Open) if !self.menu.suggestions.is_empty() => {
                self.menu.open = true;
            }
            Some(MenuAction::Open) | None => {}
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
                if self.complete_known_slash_command() {
                    self.menu.close();
                    Some(RouteOutcome::Submit)
                } else {
                    let _ = self.menu_accept();
                    Some(RouteOutcome::MenuHandled(MenuAction::Accept))
                }
            }
            "escape" => {
                self.dismiss_menu();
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
        self.end_default_undo_group();
        let (start, end) = suggestion.replace_range.unwrap_or_else(|| {
            let (ts, te, _) = self.current_token();
            (ts, te)
        });
        self.menu.close();
        self.replace_range(start, end, &suggestion.insert_text);
        if let Some(cursor) = suggestion.cursor {
            self.cursor = self.clamp(start + cursor);
        }
        self.reopen = suggestion.keep_open;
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
        if let Some(definitions) = definitions {
            self.known_commands = definitions
                .iter()
                .map(|definition| definition.name.clone())
                .collect();
        }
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
        let line = menu::line_before_cursor(&self.draft, self.cursor);
        loaded.supersede_suggestions();
        for contributor in loaded.autocomplete_contributors() {
            if let Some(trigger) = &contributor.trigger
                && !line.contains(trigger.as_str())
            {
                continue;
            }
            let mut context = base_context.clone();
            if let Some(object) = context.as_object_mut() {
                object.insert("source".to_string(), json!(contributor.source));
            }
            match loaded
                .invoke_autocomplete_contributor(&contributor, vec![context], None)
                .await
            {
                Ok(value) => match parse_suggestions(&value, &contributor.source, default_range) {
                    Ok(parsed) => suggestions.extend(parsed),
                    Err(error) => warnings.push(format!(
                        "autocomplete contributor '{}' ({}) failed: {error:#}",
                        contributor.owner, contributor.source
                    )),
                },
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
                    let returned = match parse_suggestions(&value, &filter.owner, default_range) {
                        Ok(returned) => returned,
                        Err(error) => {
                            warnings.push(format!(
                                "autocomplete filter '{}' failed: {error:#}",
                                filter.owner
                            ));
                            continue;
                        }
                    };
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
        let mut ranked = if loaded.selected_ranker().is_some() {
            let table = json!({
                "draft": self.draft, "cursor": self.cursor, "prefix": prefix,
                "suggestions": suggestions.iter().map(Suggestion::to_json).collect::<Vec<_>>(),
            });
            match loaded.invoke_autocomplete_ranker(vec![table], None).await {
                Ok(Some(value)) => match parse_suggestions(&value, "ranker", default_range) {
                    Ok(ranked) => reorder_by_rank(&suggestions, &ranked),
                    Err(error) => {
                        warnings.push(format!("autocomplete ranker failed: {error:#}"));
                        default_rank(&suggestions, &prefix)
                    }
                },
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
        self.drop_dismissed(&mut ranked);
        self.set_suggestions(ranked, true);
        self.menu.anchor = Some((self.draft.clone(), self.cursor));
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
    /// Whether a turn is running, for the selected editor.
    pub turn_active: bool,
    /// Whether messages wait, for shortcuts that depend on it.
    pub queue_present: bool,
    /// Whether another session is shown, for the same.
    pub shown: bool,
    /// Owner and id of the views with rows on screen, for the same.
    pub visible_views: Vec<(String, String)>,
}
impl Default for RouteContext {
    fn default() -> RouteContext {
        RouteContext {
            focused_view: None,
            composer_focused: true,
            turn_active: false,
            queue_present: false,
            shown: false,
            visible_views: Vec::new(),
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
            turn_active: false,
            queue_present: false,
            shown: false,
            visible_views: Vec::new(),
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
    /// `menu_dismissed`: the editor asked to dismiss the menu, so its edit
    /// must not reopen it.
    EditorHandled {
        menu_dismissed: bool,
    },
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

/// The actions whose conditions hold now.
pub fn applicable_actions(loaded: &Loaded, state: &ActionState) -> Vec<ViewActionRegistration> {
    let mut actions = loaded.action_registrations();
    actions.retain(|action| state.allows(action));
    actions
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
    /// `None` keeps the current presentation.
    pub presentation: Option<EditorPresentation>,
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
            JsonValue::Object(fields) => {
                let known = [
                    "handled",
                    "ops",
                    "menu",
                    "submit",
                    "undo_group",
                    "presentation",
                ];
                let given = fields.keys().map(String::as_str);
                if let Err(error) = crate::fields::only(given, "the editor's reply", &known) {
                    // Mote takes the key, so that the user can still type.
                    return (EditorResponse::default(), vec![error.to_string()]);
                }
                if matches!(fields.get("handled"), Some(JsonValue::Bool(false))) {
                    return (EditorResponse::default(), Vec::new());
                }
                let mut parse_warnings = Vec::new();
                let mut ops = Vec::new();
                if let Some(ops_value) = fields.get("ops") {
                    let (parsed, w) = parse_edit_ops(ops_value);
                    ops = parsed;
                    parse_warnings = w;
                }
                let menu_action = parse_menu_action(fields.get("menu"), &mut parse_warnings);
                let submit = matches!(fields.get("submit"), Some(JsonValue::Bool(true)));
                let presentation = fields
                    .get("presentation")
                    .and_then(|value| parse_presentation(value, &mut parse_warnings));
                (
                    EditorResponse {
                        handled: true,
                        ops,
                        menu_action,
                        submit,
                        undo_group: parse_undo_group(fields.get("undo_group"), &mut parse_warnings),
                        presentation,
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

impl EditorPresentation {
    /// Read a `presentation` table, of a reply or of a registration.
    pub fn from_json(value: &JsonValue) -> anyhow::Result<EditorPresentation> {
        // An empty Lua table arrives as an empty array.
        if value.as_array().is_some_and(Vec::is_empty) {
            return Ok(EditorPresentation::default());
        }
        let fields = value
            .as_object()
            .with_context(|| format!("editor presentation must be a table, got {value}"))?;
        let cursor = match fields.get("cursor").map(|cursor| cursor.as_str()) {
            None | Some(Some("default")) => Caret::Default,
            Some(Some("block")) => Caret::Block,
            Some(Some("bar")) => Caret::Bar,
            _ => anyhow::bail!(
                "editor presentation cursor must be 'default', 'block' or 'bar', got {}",
                fields["cursor"]
            ),
        };
        let label = match fields.get("label").map(|label| label.as_str()) {
            None => None,
            Some(Some(text)) => {
                let text = super::styled::sanitize_text(text).replace('\n', " ");
                let text = truncate_width(text.trim(), EDITOR_LABEL_WIDTH);
                (!text.is_empty()).then_some(text)
            }
            Some(None) => anyhow::bail!("editor presentation label must be a string"),
        };
        Ok(EditorPresentation { cursor, label })
    }
}

/// Parse an editor's `presentation`. Anything invalid keeps the current one
/// and adds a warning.
fn parse_presentation(value: &JsonValue, warnings: &mut Vec<String>) -> Option<EditorPresentation> {
    EditorPresentation::from_json(value)
        .map_err(|error| warnings.push(format!("{error:#}")))
        .ok()
}

fn parse_menu_action(value: Option<&JsonValue>, warnings: &mut Vec<String>) -> Option<MenuAction> {
    let value = value.filter(|value| !value.is_null())?;
    Some(match value.as_str() {
        Some("open") => MenuAction::Open,
        Some("dismiss") => MenuAction::Dismiss,
        Some("accept") => MenuAction::Accept,
        Some("next") => MenuAction::Next,
        Some("previous") => MenuAction::Previous,
        _ => {
            warnings.push(format!(
                "editor menu must be 'open', 'dismiss', 'accept', 'next' or 'previous', got {value}"
            ));
            return None;
        }
    })
}

fn parse_undo_group(value: Option<&JsonValue>, warnings: &mut Vec<String>) -> UndoGroupDirective {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return UndoGroupDirective::None;
    };
    match value.as_str() {
        Some("begin") => UndoGroupDirective::Begin,
        Some("continue") => UndoGroupDirective::Continue,
        Some("end") => UndoGroupDirective::End,
        Some("begin_end") => UndoGroupDirective::BeginEnd,
        _ => {
            warnings.push(format!(
                "editor undo_group must be 'begin', 'continue', 'end' or 'begin_end', got {value}"
            ));
            UndoGroupDirective::None
        }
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
        let Some(name) = fields.get("op").and_then(Value::as_str) else {
            warnings.push(format!("editor op needs an 'op' name: {item}"));
            continue;
        };
        let known = [
            "op", "text", "at", "cursor", "start", "end", "delta", "anchor", "head",
        ];
        let given = fields.keys().map(String::as_str);
        if let Err(error) = crate::fields::only(given, format_args!("editor op '{name}'"), &known) {
            warnings.push(format!("{error:#}; skipped"));
            continue;
        }
        let idx = |name: &str| -> Option<usize> {
            fields.get(name).and_then(Value::as_u64).map(|v| v as usize)
        };
        let text_of = || {
            let text = fields.get("text").and_then(Value::as_str);
            text.unwrap_or_default().to_string()
        };
        match name {
            "insert" => ops.push(EditOp::Insert {
                text: text_of(),
                at: idx("at"),
            }),
            "replace_selection" => ops.push(EditOp::ReplaceSelection { text: text_of() }),
            "replace_range" => {
                let start = idx("start").unwrap_or(0);
                ops.push(EditOp::ReplaceRange {
                    start,
                    end: idx("end").unwrap_or(start),
                    text: text_of(),
                });
            }
            "delete_range" => {
                let start = idx("start").unwrap_or(0);
                let end = idx("end").unwrap_or(start);
                ops.push(EditOp::DeleteRange { start, end });
            }
            "set_cursor" => ops.push(EditOp::SetCursor {
                index: idx("at").unwrap_or(0),
            }),
            "move_cursor" => {
                let delta = fields.get("delta").and_then(Value::as_i64).unwrap_or(0);
                ops.push(EditOp::MoveCursor {
                    delta: delta.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                });
            }
            "set_selection" => {
                let anchor = idx("anchor").unwrap_or(0);
                ops.push(EditOp::SetSelection {
                    anchor,
                    head: idx("head").unwrap_or(anchor),
                    cursor: idx("cursor"),
                });
            }
            "clear_selection" => ops.push(EditOp::ClearSelection),
            "undo" => ops.push(EditOp::Undo),
            "redo" => ops.push(EditOp::Redo),
            "history_previous" => ops.push(EditOp::HistoryPrevious),
            "history_next" => ops.push(EditOp::HistoryNext),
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
    /// Where accepting leaves the cursor, counted from the start of
    /// `insert_text`. Without it, after the inserted text.
    pub cursor: Option<usize>,
    /// Ask for suggestions again after accepting, as a directory does.
    pub keep_open: bool,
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
            cursor: None,
            keep_open: false,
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
            "label": self.label,
            "insert_text": self.insert_text,
            "detail": self.detail,
            "source": self.source,
            "replace_range": self.replace_range.map(|(s, e)| json!([s, e])),
            "cursor": self.cursor,
            "keep_open": self.keep_open,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuState {
    pub open: bool,
    pub suggestions: Vec<Suggestion>,
    pub selected: Option<usize>,
    /// The draft and cursor the suggestions were asked for. A late answer
    /// applies only while both still stand.
    anchor: Option<(String, usize)>,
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
        self.anchor = None;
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

/// Presentation choices for the structured composer. Tokens are semantic
/// names resolved by the active theme; the Rust renderer owns wrapping,
/// clipping, cursor placement, viewport scrolling and selection highlighting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerTokens {
    pub prompt: String,
    pub text: String,
    pub placeholder: String,
    pub border: String,
    pub continuation: String,
    /// The label of a large paste.
    pub element: String,
    pub selection_background: String,
    pub menu_marker: String,
    pub menu_label: String,
    pub menu_detail: String,
    pub menu_source: String,
    /// The selected row, where it differs from the others.
    pub menu_selected_label: Option<String>,
    pub menu_selected_detail: Option<String>,
}

impl Default for ComposerTokens {
    fn default() -> Self {
        ComposerTokens {
            prompt: "composer.prompt".to_string(),
            text: "text.primary".to_string(),
            placeholder: "composer.placeholder".to_string(),
            border: "composer.border".to_string(),
            continuation: "text.muted".to_string(),
            element: "accent".to_string(),
            selection_background: "accent".to_string(),
            menu_marker: "accent".to_string(),
            menu_label: "text.primary".to_string(),
            menu_detail: "text.muted".to_string(),
            menu_source: "text.secondary".to_string(),
            menu_selected_label: None,
            menu_selected_detail: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerPresentation {
    pub prompt: String,
    pub placeholder: String,
    /// False hides the terminal cursor: the input is not what keys act on at
    /// the moment.
    pub show_cursor: bool,
    pub border: bool,
    pub border_glyph: String,
    pub max_rows: usize,
    pub menu_rows: usize,
    pub gap_above: usize,
    /// True until a composer sets `gap_above`: the gap then follows the
    /// transcript gap from `mote.ui.register_transcript`.
    pub gap_above_from_transcript: bool,
    pub menu_selected: String,
    pub menu_unselected: String,
    /// Name where each suggestion comes from.
    pub menu_sources: bool,
    /// Under the composer, and not inside its border and background.
    pub menu_below: bool,
    pub background: Option<String>,
    pub padding: Padding,
    pub tokens: ComposerTokens,
}

impl ComposerPresentation {
    /// The same look for another session, so that nobody writes to the wrong
    /// one: its own colour, and an empty composer that names it.
    pub(super) fn for_another_session(&self, shown: &ShownAs) -> ComposerPresentation {
        let mut look = self.clone();
        let token = shown.token().as_str().to_string();
        look.tokens.prompt.clone_from(&token);
        look.tokens.border.clone_from(&token);
        // A look without a prompt and a border still shows it.
        look.tokens.placeholder = token;
        if let Some(placeholder) = &shown.placeholder {
            look.placeholder.clone_from(placeholder);
        }
        look
    }
}

impl Default for ComposerPresentation {
    fn default() -> Self {
        ComposerPresentation {
            prompt: "›".to_string(),
            placeholder: "Write a message…".to_string(),
            show_cursor: true,
            border: true,
            border_glyph: "─".to_string(),
            max_rows: 6,
            menu_rows: 5,
            gap_above: 0,
            gap_above_from_transcript: true,
            menu_selected: "▌".to_string(),
            menu_unselected: " ".to_string(),
            menu_sources: false,
            menu_below: false,
            background: None,
            padding: Padding::default(),
            tokens: ComposerTokens::default(),
        }
    }
}

impl ComposerPresentation {
    pub fn from_json(value: &Value) -> anyhow::Result<ComposerPresentation> {
        let object = value
            .as_object()
            .context("composer UI component must be an object")?;
        let mut config = ComposerPresentation::default();
        for (field, target) in [
            ("prompt", &mut config.prompt),
            ("border_glyph", &mut config.border_glyph),
            ("menu_selected", &mut config.menu_selected),
            ("menu_unselected", &mut config.menu_unselected),
        ] {
            if let Some(value) = object.get(field) {
                *target = value
                    .as_str()
                    .with_context(|| format!("composer field '{field}' must be a string"))?
                    .to_string();
            }
        }
        // `placeholder` may be a string or `{ text = "...", token = "..." }`.
        let mut placeholder_token = None;
        if let Some(value) = object.get("placeholder") {
            config.placeholder = match value {
                Value::String(text) => text.clone(),
                Value::Object(fields) => {
                    if let Some(token) = fields.get("token") {
                        let token = token
                            .as_str()
                            .context("composer placeholder token must be a string")?;
                        if !super::ui::valid_semantic_token(token) {
                            anyhow::bail!(
                                "composer placeholder references unknown token '{token}'"
                            );
                        }
                        placeholder_token = Some(token.to_string());
                    }
                    fields
                        .get("text")
                        .and_then(Value::as_str)
                        .context("composer placeholder needs string 'text'")?
                        .to_string()
                }
                _ => anyhow::bail!("composer field 'placeholder' must be a string"),
            };
        }
        for (field, target) in [
            ("show_cursor", &mut config.show_cursor),
            ("border", &mut config.border),
            ("menu_sources", &mut config.menu_sources),
            ("menu_below", &mut config.menu_below),
        ] {
            if let Some(value) = object.get(field) {
                *target = value
                    .as_bool()
                    .with_context(|| format!("composer field '{field}' must be a boolean"))?;
            }
        }
        if let Some(value) = object.get("background") {
            config.background = match value {
                Value::Null => None,
                Value::String(token) if super::ui::valid_semantic_token(token) => {
                    Some(token.clone())
                }
                Value::String(token) => {
                    anyhow::bail!("composer background references unknown token '{token}'");
                }
                _ => {
                    anyhow::bail!("composer field 'background' must be a token string or null");
                }
            };
        }
        if let Some(value) = object.get("padding") {
            let padding = value
                .as_object()
                .context("composer field 'padding' must be an object")?;
            let number = |key: &str| -> anyhow::Result<usize> {
                match padding.get(key) {
                    None => Ok(0),
                    Some(value) => value.as_u64().map(|value| value as usize).with_context(|| {
                        format!("composer padding '{key}' must be a non-negative integer")
                    }),
                }
            };
            config.padding = Padding {
                top: number("top")?,
                right: number("right")?,
                bottom: number("bottom")?,
                left: number("left")?,
            };
        }
        if let Some(value) = object.get("max_rows") {
            config.max_rows = value
                .as_u64()
                .context("composer field 'max_rows' must be a non-negative integer")?
                .max(1) as usize;
        }
        if let Some(value) = object.get("menu_rows") {
            config.menu_rows = value
                .as_u64()
                .context("composer field 'menu_rows' must be a non-negative integer")?
                as usize;
        }
        if let Some(value) = object.get("gap_above") {
            config.gap_above = value
                .as_u64()
                .context("composer field 'gap_above' must be a non-negative integer")?
                as usize;
            config.gap_above_from_transcript = false;
        }
        if let Some(value) = object.get("markers") {
            let markers = value
                .as_object()
                .context("composer field 'markers' must be an object")?;
            for (key, target) in [
                ("selected", &mut config.menu_selected),
                ("unselected", &mut config.menu_unselected),
            ] {
                if let Some(marker) = markers.get(key) {
                    *target = marker
                        .as_str()
                        .with_context(|| format!("composer marker '{key}' must be a string"))?
                        .to_string();
                }
            }
        }
        if let Some(value) = object.get("tokens") {
            let tokens = value
                .as_object()
                .context("composer field 'tokens' must be an object")?;
            for (key, value) in tokens {
                let token = value
                    .as_str()
                    .with_context(|| format!("composer token '{key}' must be a string"))?;
                if !super::ui::valid_semantic_token(token) {
                    anyhow::bail!("composer token '{key}' references unknown token '{token}'");
                }
                let slot = match key.as_str() {
                    "menu_selected_label" => config
                        .tokens
                        .menu_selected_label
                        .get_or_insert_with(String::new),
                    "menu_selected_detail" => config
                        .tokens
                        .menu_selected_detail
                        .get_or_insert_with(String::new),
                    "prompt" => &mut config.tokens.prompt,
                    "text" => &mut config.tokens.text,
                    "placeholder" => &mut config.tokens.placeholder,
                    "border" => &mut config.tokens.border,
                    "continuation" => &mut config.tokens.continuation,
                    "element" => &mut config.tokens.element,
                    "selection_background" => &mut config.tokens.selection_background,
                    "menu_marker" => &mut config.tokens.menu_marker,
                    "menu_label" => &mut config.tokens.menu_label,
                    "menu_detail" => &mut config.tokens.menu_detail,
                    "menu_source" => &mut config.tokens.menu_source,
                    other => anyhow::bail!("composer unknown token role '{other}'"),
                };
                *slot = token.to_string();
            }
        }
        if let Some(token) = placeholder_token {
            config.tokens.placeholder = token;
        }
        Ok(config)
    }
}

/// One rendered visual line of the composer/menu and the cursor position
/// inside the content rows (relative to `content_rows`, not including border
/// or menu rows).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerFrame {
    pub border_top: Option<StyledLine>,
    pub padding_top: Vec<StyledLine>,
    pub content_rows: Vec<StyledLine>,
    pub menu_rows: Vec<StyledLine>,
    pub menu_below: bool,
    pub padding_bottom: Vec<StyledLine>,
    pub border_bottom: Option<StyledLine>,
    pub cursor: Option<ComposerCursor>,
    pub scroll: usize,
    pub total_rows: usize,
}

impl ComposerFrame {
    pub fn lines(&self) -> Vec<StyledLine> {
        let mut lines = Vec::new();
        if let Some(line) = &self.border_top {
            lines.push(line.clone());
        }
        lines.extend(self.padding_top.iter().cloned());
        lines.extend(self.content_rows.iter().cloned());
        if !self.menu_below {
            lines.extend(self.menu_rows.iter().cloned());
        }
        lines.extend(self.padding_bottom.iter().cloned());
        if let Some(line) = &self.border_bottom {
            lines.push(line.clone());
        }
        if self.menu_below {
            lines.extend(self.menu_rows.iter().cloned());
        }
        lines
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComposerCursor {
    /// Row relative to the content rows (0 is the first visible content row).
    pub row: usize,
    /// Column relative to the full terminal row.
    pub column: usize,
    /// Cursor offset in content rows before viewport clipping.
    pub absolute_row: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
// There is one at a time, so its size does not matter.
#[allow(clippy::large_enum_variant)]
pub enum ComposerStyle {
    Structured(ComposerPresentation),
    Legacy(Vec<StyledLine>),
}

/// Parse the `composer` UI hook. A legacy hook returning styled lines
/// lines/spans keeps working; structured keys enable the native composer.
pub fn parse_composer_style(value: &Value) -> anyhow::Result<ComposerStyle> {
    let structured = value.as_object().is_some_and(|object| {
        !object.contains_key("spans")
            && !object.contains_key("type")
            && [
                "prompt",
                "placeholder",
                "show_cursor",
                "border",
                "border_glyph",
                "max_rows",
                "menu_rows",
                "menu_sources",
                "menu_below",
                "gap_above",
                "markers",
                "tokens",
                "background",
                "padding",
            ]
            .iter()
            .any(|key| object.contains_key(*key))
    });
    if structured {
        Ok(ComposerStyle::Structured(ComposerPresentation::from_json(
            value,
        )?))
    } else {
        super::views::parse_ui_lines(value).map(ComposerStyle::Legacy)
    }
}

#[derive(Clone, Debug)]
struct LayoutCell {
    start: usize,
    end: usize,
    /// Empty for the cell the cursor has after the end of a line.
    text: String,
    /// The cursor is on this cell.
    cursor: bool,
    /// The label of an element, not text from the draft.
    element: bool,
    width: usize,
}

#[derive(Clone, Debug)]
struct VisualRow {
    cells: Vec<LayoutCell>,
}

#[derive(Clone, Debug)]
struct ComposerLayout {
    labels: Labels,
    rows: Vec<VisualRow>,
    content_width: usize,
}

impl ComposerLayout {
    /// The cursor lies on the text it covers and takes no column of its own,
    /// except at a line end.
    fn new(draft: &str, content_width: usize, cursor: usize, labels: Labels) -> Self {
        let content_width = content_width.max(1);
        let cursor = cursor.min(draft.chars().count());
        let mut rows = Vec::new();
        let mut current = Vec::new();
        let mut used = 0usize;
        let mut offset = 0usize;
        let mut placed = false;
        for grapheme in draft.graphemes(true) {
            let start = offset;
            let end = start + grapheme.chars().count();
            offset = end;
            let covered = !placed && cursor < end;
            if is_line_break(grapheme) {
                if covered {
                    push_cursor_cell(&mut rows, &mut current, &mut used, content_width, start);
                    placed = true;
                }
                rows.push(VisualRow {
                    cells: std::mem::take(&mut current),
                });
                used = 0;
                continue;
            }
            let (mut text, mut width) = layout_grapheme(grapheme, used, content_width, &labels);
            if width > 0 && used > 0 && used + width > content_width {
                rows.push(VisualRow {
                    cells: std::mem::take(&mut current),
                });
                used = 0;
                (text, width) = layout_grapheme(grapheme, 0, content_width, &labels);
            }
            current.push(LayoutCell {
                start,
                end,
                text,
                cursor: covered,
                element: labels.of(grapheme, content_width).is_some(),
                width,
            });
            placed |= covered;
            used += width;
        }
        if !placed {
            push_cursor_cell(&mut rows, &mut current, &mut used, content_width, cursor);
        }
        rows.push(VisualRow { cells: current });
        Self {
            labels,
            rows,
            content_width,
        }
    }

    fn cursor_position(&self) -> (usize, usize) {
        for (row_index, row) in self.rows.iter().enumerate() {
            let mut column = 0usize;
            for cell in &row.cells {
                if cell.cursor {
                    return (row_index, column);
                }
                column += cell.width;
            }
        }
        (0, 0)
    }

    fn cursor_in_row(&self, draft: &str, row_index: usize, preferred_column: usize) -> usize {
        let mut best: Option<(usize, usize)> = None;
        let mut consider = |offset: usize, row: usize, used: usize| {
            let (cursor_row, column) = if used > 0 && used + 1 > self.content_width {
                (row + 1, 0)
            } else {
                (row, used)
            };
            if cursor_row == row_index
                && best.is_none_or(|(_, best_column)| {
                    column.abs_diff(preferred_column) < best_column.abs_diff(preferred_column)
                })
            {
                best = Some((offset, column));
            }
        };

        let mut row = 0usize;
        let mut used = 0usize;
        let mut offset = 0usize;
        consider(offset, row, used);
        for grapheme in draft.graphemes(true) {
            offset += grapheme.chars().count();
            if is_line_break(grapheme) {
                row += 1;
                used = 0;
            } else {
                let mut width = layout_width(grapheme, used, self.content_width, &self.labels);
                if width > 0 && used > 0 && used + width > self.content_width {
                    row += 1;
                    used = 0;
                    width = layout_width(grapheme, 0, self.content_width, &self.labels);
                }
                used += width;
            }
            consider(offset, row, used);
        }
        best.map_or(0, |(offset, _)| offset)
    }
}

/// The cell the cursor has after the end of a line.
fn push_cursor_cell(
    rows: &mut Vec<VisualRow>,
    current: &mut Vec<LayoutCell>,
    used: &mut usize,
    content_width: usize,
    cursor: usize,
) {
    if *used >= content_width {
        rows.push(VisualRow {
            cells: std::mem::take(current),
        });
        *used = 0;
    }
    current.push(LayoutCell {
        start: cursor,
        end: cursor,
        text: String::new(),
        cursor: true,
        element: false,
        width: 1,
    });
    *used += 1;
}

#[derive(Clone, Copy, Debug)]
struct Viewport {
    scroll: usize,
    capacity: usize,
    show_above: bool,
    show_below: bool,
}

fn viewport_for(total: usize, cursor: usize, budget: usize) -> Viewport {
    let budget = budget.max(1);
    if total <= budget {
        return Viewport {
            scroll: 0,
            capacity: total,
            show_above: false,
            show_below: false,
        };
    }
    if budget < 3 {
        return Viewport {
            scroll: cursor.saturating_sub(budget - 1).min(total - budget),
            capacity: budget,
            show_above: false,
            show_below: false,
        };
    }
    let single_indicator_capacity = budget - 1;
    let scroll = cursor
        .saturating_sub(single_indicator_capacity - 1)
        .min(total - single_indicator_capacity);
    if scroll == 0 {
        return Viewport {
            scroll: 0,
            capacity: single_indicator_capacity,
            show_above: false,
            show_below: true,
        };
    }
    if scroll >= total - single_indicator_capacity {
        return Viewport {
            scroll: total - single_indicator_capacity,
            capacity: single_indicator_capacity,
            show_above: true,
            show_below: false,
        };
    }
    let capacity = budget - 2;
    let scroll = cursor
        .saturating_sub(capacity.saturating_sub(1))
        .clamp(1, total - capacity - 1);
    Viewport {
        scroll,
        capacity,
        show_above: true,
        show_below: true,
    }
}

fn is_line_break(grapheme: &str) -> bool {
    grapheme == "\n" || grapheme == "\r" || grapheme == "\r\n"
}

fn layout_width(grapheme: &str, column: usize, row: usize, labels: &Labels) -> usize {
    if let Some(label) = labels.of(grapheme, row) {
        return crate::terminal::frontend::styled::display_width(&label);
    }
    if grapheme == "\t" {
        return 4 - (column % 4);
    }
    if grapheme.chars().any(char::is_control) {
        return crate::terminal::frontend::styled::display_width(grapheme);
    }
    unicode_width::UnicodeWidthStr::width(grapheme)
}

fn layout_grapheme(grapheme: &str, column: usize, row: usize, labels: &Labels) -> (String, usize) {
    if let Some(label) = labels.of(grapheme, row) {
        let width = crate::terminal::frontend::styled::display_width(&label);
        return (label, width);
    }
    if grapheme == "\t" {
        let width = 4 - (column % 4);
        return (" ".repeat(width), width);
    }
    let sanitized: String = grapheme
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let width = crate::terminal::frontend::styled::display_width(&sanitized);
    (sanitized, width)
}

fn previous_grapheme_boundary(draft: &str, at: usize) -> usize {
    let at = at.min(draft.chars().count());
    let mut previous = 0usize;
    let mut offset = 0usize;
    for grapheme in draft.graphemes(true) {
        let start = offset;
        offset += grapheme.chars().count();
        if start < at {
            previous = start;
        } else {
            break;
        }
    }
    previous
}

fn next_grapheme_boundary(draft: &str, at: usize) -> usize {
    let at = at.min(draft.chars().count());
    let mut offset = 0usize;
    for grapheme in draft.graphemes(true) {
        offset += grapheme.chars().count();
        if offset > at {
            return offset;
        }
    }
    offset
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WordClass {
    Space,
    Word,
    Punctuation,
    /// A large paste is a word of its own.
    Element(char),
}

/// Grapheme ranges (char offsets) with the class word movement groups by.
fn word_graphemes(draft: &str) -> Vec<(usize, usize, WordClass)> {
    let mut offset = 0usize;
    draft
        .graphemes(true)
        .map(|grapheme| {
            let start = offset;
            offset += grapheme.chars().count();
            let class = match grapheme.chars().next() {
                Some(c) if c.is_whitespace() => WordClass::Space,
                Some(c) if c.is_alphanumeric() || c == '_' => WordClass::Word,
                Some(c) if is_element_char(c) => WordClass::Element(c),
                _ => WordClass::Punctuation,
            };
            (start, offset, class)
        })
        .collect()
}

/// Start of the word, or run of punctuation, before the cursor.
fn word_start_before(draft: &str, cursor: usize) -> usize {
    let mut graphemes = word_graphemes(draft);
    graphemes.retain(|(start, _, _)| *start < cursor);
    let mut before = graphemes
        .into_iter()
        .rev()
        .skip_while(|(_, _, class)| *class == WordClass::Space);
    let Some((mut target, _, class)) = before.next() else {
        return 0;
    };
    for (start, _, next) in before {
        if next != class {
            break;
        }
        target = start;
    }
    target
}

/// Start of the text since the last whitespace before the cursor, so a whole
/// path or flag.
fn unbroken_text_start_before(draft: &str, cursor: usize) -> usize {
    word_graphemes(draft)
        .into_iter()
        .rev()
        .skip_while(|(start, _, class)| *start >= cursor || *class == WordClass::Space)
        .take_while(|(_, _, class)| *class != WordClass::Space)
        .last()
        .map_or(0, |(start, _, _)| start)
}

/// End of the word, or run of punctuation, after the cursor.
fn word_end_after(draft: &str, cursor: usize) -> usize {
    let graphemes = word_graphemes(draft);
    let length = graphemes.last().map_or(0, |(_, end, _)| *end);
    let mut after = graphemes
        .into_iter()
        .skip_while(|(_, end, class)| *end <= cursor || *class == WordClass::Space);
    let Some((_, mut target, class)) = after.next() else {
        return length;
    };
    for (_, end, next) in after {
        if next != class {
            break;
        }
        target = end;
    }
    target
}

fn line_start_offset(draft: &str, cursor: usize) -> usize {
    let chars: Vec<char> = draft.chars().collect();
    let mut at = cursor.min(chars.len());
    while at > 0 && chars[at - 1] != '\n' && chars[at - 1] != '\r' {
        at -= 1;
    }
    at
}

fn line_end_offset(draft: &str, cursor: usize) -> usize {
    let chars: Vec<char> = draft.chars().collect();
    let mut at = cursor.min(chars.len());
    while at < chars.len() && chars[at] != '\n' && chars[at] != '\r' {
        at += 1;
    }
    at
}

fn indicator_line(text: String, token: &str, width: usize) -> StyledLine {
    clip_styled_line(
        &StyledLine::new(vec![Span::new(text, Token::new(token))]).with_alignment(Alignment::Left),
        width,
    )
}

impl Composer {
    /// Native structured composer view. The draft is wrapped and clipped by
    /// Rust; only display text and semantic tokens reach the frame. Pasting
    /// and multiline editing stay in this editing state.
    pub fn styled_frame(
        &self,
        width: usize,
        height: usize,
        presentation: &ComposerPresentation,
    ) -> ComposerFrame {
        let width = width.max(1);
        let usable_height = height.max(1);
        let show_borders = presentation.border && usable_height >= 3;
        let chrome = if show_borders { 2 } else { 0 };
        let available = usable_height.saturating_sub(chrome).max(1);
        let menu_open = self.menu.is_open() && presentation.menu_rows > 0;
        let menu_budget_without_padding = if menu_open {
            presentation
                .menu_rows
                .min(self.menu.suggestions.len())
                .min(available.saturating_sub(1))
        } else {
            0
        };
        let spare = available.saturating_sub(1 + menu_budget_without_padding);
        let top_pad = presentation.padding.top.min(1).min(spare);
        let bottom_pad = presentation
            .padding
            .bottom
            .min(1)
            .min(spare.saturating_sub(top_pad));
        let inner_available = available.saturating_sub(top_pad + bottom_pad).max(1);
        let menu_budget = if menu_open {
            presentation
                .menu_rows
                .min(self.menu.suggestions.len())
                .min(inner_available.saturating_sub(1))
        } else {
            0
        };
        let content_budget = presentation
            .max_rows
            .max(1)
            .min(inner_available.saturating_sub(menu_budget).max(1));

        let min_content = 1usize;
        let mut left = presentation
            .padding
            .left
            .min(width.saturating_sub(min_content));
        let mut right = presentation
            .padding
            .right
            .min(width.saturating_sub(min_content).saturating_sub(left));
        if left + right + min_content > width {
            left = 0;
            right = 0;
        }
        let inner_width = width.saturating_sub(left + right).max(1);
        let background = presentation
            .background
            .as_ref()
            .map(|token| Token::new(token.clone()));
        let band_line = |mut line: StyledLine| {
            line.padding = Padding {
                top: 0,
                right,
                bottom: 0,
                left,
            };
            if let Some(background) = &background {
                line.background = Some(background.clone());
            }
            line
        };

        let prompt = super::styled::sanitize_text(&presentation.prompt);
        let max_prefix = inner_width.saturating_sub(1);
        let prompt_prefix = truncate_width(&prompt, max_prefix);
        let prompt_width = crate::terminal::frontend::styled::display_width(&prompt_prefix);
        let prefix_text = if prompt_prefix.is_empty() {
            String::new()
        } else if prompt_width < max_prefix {
            format!("{prompt_prefix} ")
        } else {
            prompt_prefix
        };
        let prefix_width = crate::terminal::frontend::styled::display_width(&prefix_text);
        let continuation = " ".repeat(prefix_width);
        let content_width = inner_width.saturating_sub(prefix_width).max(1);

        let draft = &self.draft;
        let char_len = draft.chars().count();
        let cursor_scalar = self.cursor.min(char_len);
        let selected_range = self.selected_range();
        // What the writer puts the terminal cursor on.
        let caret = presentation
            .show_cursor
            .then_some(self.editor_presentation.cursor);
        let marked = |text: &str, token: &str| {
            let mut span = Span::new(text, Token::new(token));
            span.attributes.caret = caret;
            span
        };

        let layout = ComposerLayout::new(
            draft,
            content_width,
            cursor_scalar,
            self.elements.labels(draft),
        );
        self.layout_width.set(content_width);
        let rows = &layout.rows;
        let (cursor_row, cursor_column) = layout.cursor_position();

        let total_rows = rows.len().max(1);
        let viewport = viewport_for(total_rows, cursor_row, content_budget);
        let scroll = viewport.scroll;

        let placeholder = super::styled::sanitize_text(&presentation.placeholder);
        let mut content_rows: Vec<StyledLine> = Vec::new();
        let is_empty = draft.is_empty();
        if viewport.show_above {
            let hidden = viewport.scroll;
            let suffix = if hidden == 1 { "" } else { "s" };
            content_rows.push(band_line(indicator_line(
                format!("  ↑ {hidden} more draft line{suffix}"),
                &presentation.tokens.continuation,
                inner_width,
            )));
        }
        let visible_end = (viewport.scroll + viewport.capacity).min(total_rows);
        for row_index in viewport.scroll..visible_end {
            let prefix = if row_index == 0 {
                &prefix_text
            } else {
                &continuation
            };
            let prefix_token = if row_index == 0 {
                &presentation.tokens.prompt
            } else {
                &presentation.tokens.continuation
            };
            let mut spans: Vec<Span> = Vec::new();
            if !prefix.is_empty() {
                spans.push(Span::new(prefix.clone(), Token::new(prefix_token.clone())));
            }
            let row = rows
                .get(row_index)
                .map(|row| row.cells.as_slice())
                .unwrap_or(&[]);
            if is_empty {
                // The cursor is on the first character of the placeholder.
                let mut graphemes = placeholder.graphemes(true);
                match graphemes.next() {
                    Some(first) => {
                        let token = &presentation.tokens.placeholder;
                        spans.push(marked(first, token));
                        let rest = graphemes.as_str();
                        if !rest.is_empty() {
                            spans.push(Span::new(rest, Token::new(token.clone())));
                        }
                    }
                    None => spans.push(marked(" ", &presentation.tokens.text)),
                }
                let line = StyledLine::new(spans).with_alignment(Alignment::Left);
                content_rows.push(band_line(clip_styled_line(&line, inner_width)));
                continue;
            }
            let mut run_text = String::new();
            let mut run_token = String::new();
            let mut run_selected = false;
            let flush = |spans: &mut Vec<Span>,
                         run_text: &mut String,
                         run_token: &mut String,
                         run_selected: &mut bool| {
                if run_text.is_empty() {
                    return;
                }
                let mut span = Span::new(std::mem::take(run_text), Token::new(run_token.clone()));
                if *run_selected {
                    span.attributes = Attributes {
                        underline: true,
                        ..Attributes::default()
                    };
                    span.background =
                        Some(Token::new(presentation.tokens.selection_background.clone()));
                }
                spans.push(span);
                *run_selected = false;
            };
            for cell in row {
                // The cell of the cursor is a span of its own.
                if cell.cursor {
                    flush(&mut spans, &mut run_text, &mut run_token, &mut run_selected);
                }
                let selected = !cell.text.is_empty()
                    && selected_range
                        .is_some_and(|(start, end)| cell.start < end && cell.end > start);
                let token = if cell.element {
                    presentation.tokens.element.clone()
                } else {
                    presentation.tokens.text.clone()
                };
                if run_text.is_empty() {
                    run_token = token;
                    run_selected = selected;
                } else if run_selected != selected || run_token != token {
                    flush(&mut spans, &mut run_text, &mut run_token, &mut run_selected);
                    run_token = token;
                    run_selected = selected;
                }
                if cell.cursor && cell.text.is_empty() {
                    run_text.push(' ');
                } else {
                    run_text.push_str(&cell.text);
                }
                if cell.cursor {
                    flush(&mut spans, &mut run_text, &mut run_token, &mut run_selected);
                    if let Some(span) = spans.last_mut() {
                        span.attributes.caret = caret;
                    }
                }
            }
            flush(&mut spans, &mut run_text, &mut run_token, &mut run_selected);
            let line = StyledLine::new(spans).with_alignment(Alignment::Left);
            content_rows.push(band_line(clip_styled_line(&line, inner_width)));
        }
        if viewport.show_below {
            let hidden = total_rows.saturating_sub(viewport.scroll + viewport.capacity);
            let suffix = if hidden == 1 { "" } else { "s" };
            content_rows.push(band_line(indicator_line(
                format!("  ↓ {hidden} more draft line{suffix}"),
                &presentation.tokens.continuation,
                inner_width,
            )));
        }
        if content_rows.is_empty() {
            let prefix = if cursor_row == 0 {
                &prefix_text
            } else {
                &continuation
            };
            let token = if cursor_row == 0 {
                &presentation.tokens.prompt
            } else {
                &presentation.tokens.continuation
            };
            let mut spans = Vec::new();
            if !prefix.is_empty() {
                spans.push(Span::new(prefix.clone(), Token::new(token.clone())));
            }
            spans.push(marked(" ", &presentation.tokens.text));
            let line = StyledLine::new(spans);
            content_rows.push(band_line(clip_styled_line(&line, inner_width)));
        }

        let cursor = ComposerCursor {
            row: cursor_row
                .saturating_sub(scroll)
                .saturating_add(usize::from(viewport.show_above)),
            column: left
                .saturating_add(prefix_width)
                .saturating_add(cursor_column)
                .min(width.saturating_sub(1)),
            absolute_row: cursor_row,
        };

        let mut menu_rows = Vec::new();
        if menu_open && menu_budget > 0 {
            let menu_total = self.menu.suggestions.len();
            let selected = self
                .menu
                .selected
                .unwrap_or(0)
                .min(menu_total.saturating_sub(1));
            let menu_view = viewport_for(menu_total, selected, menu_budget);
            let tokens = &presentation.tokens;
            let menu_line = |line: StyledLine| {
                let mut line = band_line(line);
                if presentation.menu_below {
                    line.background = None;
                }
                line
            };
            // An empty marker takes no column.
            let marker = |selected: bool| {
                let marker = super::styled::sanitize_text(if selected {
                    &presentation.menu_selected
                } else {
                    &presentation.menu_unselected
                });
                match marker.as_str() {
                    "" => marker,
                    _ => format!("{marker} "),
                }
            };
            let lead = " ".repeat(super::styled::display_width(&marker(false)));
            let more = |arrow: &str, hidden: usize| {
                let suffix = if hidden == 1 { "" } else { "s" };
                menu_line(indicator_line(
                    format!("{lead}{arrow} {hidden} more suggestion{suffix}"),
                    &tokens.menu_detail,
                    inner_width,
                ))
            };
            // Details line up over the whole list, so scrolling moves no
            // column. A label wider than most of the row pushes its own.
            let label_column = self
                .menu
                .suggestions
                .iter()
                .filter(|suggestion| suggestion.detail.is_some())
                .map(|suggestion| {
                    super::styled::display_width(&super::styled::sanitize_text(&suggestion.label))
                })
                .max()
                .unwrap_or(0)
                .min(inner_width / 2);
            if menu_view.show_above {
                menu_rows.push(more("↑", menu_view.scroll));
            }
            let menu_end = (menu_view.scroll + menu_view.capacity).min(menu_total);
            for (row_index, suggestion) in self
                .menu
                .suggestions
                .iter()
                .enumerate()
                .skip(menu_view.scroll)
                .take(menu_end.saturating_sub(menu_view.scroll))
            {
                let selected_row = row_index == selected;
                let pick = |chosen: &Option<String>, other: &String| {
                    let chosen = chosen.as_ref().filter(|_| selected_row);
                    Token::new(chosen.unwrap_or(other).clone())
                };
                let detail_token = pick(&tokens.menu_selected_detail, &tokens.menu_detail);
                let marker_token = if selected_row {
                    Token::new(tokens.menu_marker.clone())
                } else {
                    detail_token.clone()
                };
                let label = super::styled::sanitize_text(&suggestion.label);
                let label_width = super::styled::display_width(&label);
                let mut spans = vec![
                    Span::new(marker(selected_row), marker_token),
                    Span::new(label, pick(&tokens.menu_selected_label, &tokens.menu_label)),
                ];
                if let Some(detail) = &suggestion.detail {
                    let gap = " ".repeat(label_column.saturating_sub(label_width) + 2);
                    let detail = super::styled::sanitize_text(detail);
                    spans.push(Span::new(format!("{gap}{detail}"), detail_token));
                }
                if presentation.menu_sources && !suggestion.source.is_empty() {
                    spans.push(Span::new(
                        format!("  {}", super::styled::sanitize_text(&suggestion.source)),
                        Token::new(tokens.menu_source.clone()),
                    ));
                }
                spans.retain(|span| !span.text.is_empty());
                let line = StyledLine::new(spans).with_alignment(Alignment::Left);
                menu_rows.push(menu_line(clip_styled_line(&line, inner_width)));
            }
            if menu_view.show_below {
                let shown = menu_view.scroll + menu_view.capacity;
                menu_rows.push(more("↓", menu_total.saturating_sub(shown)));
            }
        }

        let border_glyph = super::styled::sanitize_text(&presentation.border_glyph);
        let border_glyph = if border_glyph.is_empty() {
            "─".to_string()
        } else {
            border_glyph
        };
        let border_line = || {
            let mut line = StyledLine::new(vec![Span::new(
                border_glyph.repeat(width),
                Token::new(presentation.tokens.border.clone()),
            )]);
            if let Some(background) = &background {
                line.background = Some(background.clone());
            }
            line
        };
        let (border_top, mut border_bottom) = if show_borders {
            (Some(border_line()), Some(border_line()))
        } else {
            (None, None)
        };
        let blank_padding_line = {
            let mut line = StyledLine::default();
            line.padding = Padding {
                top: 0,
                right,
                bottom: 0,
                left,
            };
            if let Some(background) = &background {
                line.background = Some(background.clone());
            }
            line
        };
        let padding_top = vec![blank_padding_line.clone(); top_pad];
        let mut padding_bottom = vec![blank_padding_line; bottom_pad];
        if let Some(label) = &self.editor_presentation.label {
            // The label goes at the right of a row that is there anyway:
            // the bottom border, the bottom padding or the last draft row.
            // Without room it is left out.
            let label_width = crate::terminal::frontend::styled::display_width(label);
            let label = Span::new(
                label.clone(),
                Token::new(presentation.tokens.continuation.clone()),
            );
            let gap = |cells: usize| {
                Span::new(
                    " ".repeat(cells),
                    Token::new(presentation.tokens.text.clone()),
                )
            };
            if let Some(border) = &mut border_bottom {
                let glyph_width = crate::terminal::frontend::styled::display_width(&border_glyph);
                if glyph_width == 1 && width >= label_width + 4 {
                    let edge = |cells: usize| {
                        Span::new(
                            border_glyph.repeat(cells),
                            Token::new(presentation.tokens.border.clone()),
                        )
                    };
                    border.spans = vec![
                        edge(width - label_width - 3),
                        gap(1),
                        label,
                        gap(1),
                        edge(1),
                    ];
                }
            } else if let Some(row) = padding_bottom.last_mut() {
                if label_width <= inner_width {
                    row.spans = vec![gap(inner_width - label_width), label];
                }
            } else if let Some(row) = content_rows.last_mut() {
                let used = crate::terminal::frontend::styled::display_width(&row.plain_text());
                if used + 1 + label_width <= inner_width {
                    row.spans.push(gap(inner_width - used - label_width));
                    row.spans.push(label);
                }
            }
        }
        ComposerFrame {
            border_top,
            padding_top,
            content_rows,
            menu_rows,
            menu_below: presentation.menu_below,
            padding_bottom,
            border_bottom,
            cursor: Some(cursor),
            scroll,
            total_rows,
        }
    }
}

pub(crate) fn truncate_width(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        use unicode_width::UnicodeWidthChar as _;
        let w = if ch.is_control() {
            1
        } else {
            ch.width().unwrap_or(0)
        };
        if w > 0 && used + w > width {
            break;
        }
        used += w;
        out.push(ch);
    }
    out
}

pub(crate) fn clip_styled_line(line: &StyledLine, width: usize) -> StyledLine {
    if width == 0 {
        return StyledLine::default();
    }
    let mut used = 0usize;
    let mut spans = Vec::new();
    'outer: for span in &line.spans {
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
            spans.push(Span {
                text,
                ..span.clone()
            });
        }
    }
    StyledLine {
        spans,
        ..line.clone()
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
) -> anyhow::Result<Vec<Suggestion>> {
    fn one(
        item: &JsonValue,
        default_source: &str,
        default_range: (usize, usize),
    ) -> anyhow::Result<Suggestion> {
        let fields = match item {
            JsonValue::String(text) => {
                let mut s = Suggestion::new(text.clone(), default_source.to_string());
                s.replace_range = Some(default_range);
                return Ok(s);
            }
            JsonValue::Object(fields) => fields,
            other => anyhow::bail!("a suggestion must be a text or a table, got {other}"),
        };
        let known = [
            "label",
            "insert_text",
            "detail",
            "source",
            "replace_range",
            "cursor",
            "keep_open",
        ];
        crate::fields::only(fields.keys().map(String::as_str), "a suggestion", &known)?;
        let text = |name: &str| fields.get(name).and_then(Value::as_str);
        let label = text("label").context("a suggestion needs a `label`")?;
        let replace_range = fields
            .get("replace_range")
            .and_then(Value::as_array)
            .and_then(|r| Some((r.first()?.as_u64()? as usize, r.get(1)?.as_u64()? as usize)))
            .or(Some(default_range));
        Ok(Suggestion {
            label: label.to_string(),
            insert_text: text("insert_text").unwrap_or(label).to_string(),
            detail: text("detail").map(str::to_string),
            source: text("source").unwrap_or(default_source).to_string(),
            replace_range,
            cursor: fields
                .get("cursor")
                .and_then(Value::as_u64)
                .map(|cursor| cursor as usize),
            keep_open: fields.get("keep_open") == Some(&Value::Bool(true)),
        })
    }
    let list = match value {
        JsonValue::Null => return Ok(Vec::new()),
        JsonValue::Object(fields) => match fields.get("suggestions") {
            Some(list) => {
                let given = fields.keys().map(String::as_str);
                crate::fields::only(given, "a table with `suggestions`", &["suggestions"])?;
                list
            }
            None => value,
        },
        other => other,
    };
    match list {
        JsonValue::Null => Ok(Vec::new()),
        JsonValue::Array(items) => items
            .iter()
            .map(|item| one(item, default_source, default_range))
            .collect(),
        single => Ok(vec![one(single, default_source, default_range)?]),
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
            let mut s = Suggestion::new(format!("/{}", d.name), format!("command:{}", d.name))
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
/// (static lists and Lua completers both answer here). The wiring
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

/// Test-only Lua fixtures live in `tests/support/` and are
/// shared with integration tests; never compiled into
/// production.
#[cfg(test)]
#[path = "../../tests/support/editor_fixtures.rs"]
pub(crate) mod editor_fixtures;

// ---------------------------------------------------------------------------
// Tests (offline: scripted Lua fixtures only, ADR 0080)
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
        assert_eq!(normalize_key(" "), "space");
        assert_eq!(normalize_key("x"), "x");
        assert_ne!(normalize_key("X"), normalize_key("x"));
        assert_eq!(KeyStroke::new("Ctrl+F").key, "ctrl+f");
        assert_eq!(KeyStroke::character('X').text.as_deref(), Some("X"));
        assert!(KeyStroke::character('x').is_printable());
        assert!(!normalize_key("+").is_empty());
        assert_eq!(normalize_key("-"), "-");
        assert_eq!(normalize_key("Ctrl+-"), "ctrl+-");
        assert_eq!(normalize_key("ctrl++"), "ctrl++");
        assert_eq!(normalize_key("shift+ctrl+-"), "ctrl+shift+-");
        assert_eq!(normalize_key("ctrl--"), "ctrl+-");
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
        assert!(
            KeyStroke::from_input_event(&InputEvent::Resize {
                width: 1,
                height: 1
            })
            .is_none()
        );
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
        // A field that does not exist leaves the key to Mote, and says so.
        let (r, warnings) = EditorResponse::from_json(&json!({"edits": []}));
        assert!(!r.handled);
        assert!(
            warnings[0].contains("unknown field \"edits\""),
            "{warnings:?}"
        );
        let (r, _) = EditorResponse::from_json(&JsonValue::Null);
        assert!(!r.handled);
        let (r, _) = EditorResponse::from_json(&json!(true));
        assert!(r.handled);
        let (r, warnings) = EditorResponse::from_json(&json!({
            "handled": true,
            "ops": [
                {"op": "insert", "text": "x", "at": 1},
                {"op": "delete_range", "start": 0, "end": 2},
                {"op": "bogus_op"},
                {"op": "insert", "value": "x"}
            ],
            "undo_group": "begin_end",
            "menu": "dismiss"
        }));
        assert!(r.handled);
        assert_eq!(r.ops.len(), 2);
        assert_eq!(r.undo_group, UndoGroupDirective::BeginEnd);
        assert_eq!(r.menu_action, Some(MenuAction::Dismiss));
        assert_eq!(warnings.len(), 2);
        assert!(warnings[0].contains("bogus_op"));
        assert!(warnings[1].contains("unknown field \"value\""));
        let reply = json!({"menu": "close", "undo_group": true});
        let (r, warnings) = EditorResponse::from_json(&reply);
        assert_eq!(
            (r.menu_action, r.undo_group),
            (None, UndoGroupDirective::None)
        );
        assert_eq!(warnings.len(), 2, "{warnings:?}");
    }

    #[test]
    fn shortcut_resolution_priority_tie_and_scope() {
        let action = |owner: &str,
                      name: &str,
                      view: Option<&str>,
                      scope: ActionScope,
                      shortcut: &str,
                      priority: i64| ViewActionRegistration {
            when: Vec::new(),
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
        assert_eq!(names, vec!["/search".to_string(), "/send".to_string()]);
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
        )
        .unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].insert_text, "alpha");
        assert_eq!(parsed[0].replace_range, Some(range));
        assert_eq!(parsed[1].detail.as_deref(), Some("d"));
        let wrapped = parse_suggestions(
            &json!({"suggestions": [{"label": "/model", "insert_text": "/model "}]}),
            "src",
            range,
        )
        .unwrap();
        assert_eq!(wrapped.len(), 1);
        assert_eq!(wrapped[0].insert_text, "/model ");
        let none = parse_suggestions(&JsonValue::Null, "src", range).unwrap();
        assert!(none.is_empty());
        for (wrong, wanted) in [
            (json!([{"text": "a"}]), "unknown field \"text\""),
            (json!({"items": []}), "unknown field \"items\""),
            (json!([{"detail": "d"}]), "needs a `label`"),
        ] {
            let error = parse_suggestions(&wrong, "src", range).unwrap_err();
            assert!(error.to_string().contains(wanted), "{error}");
        }
    }

    async fn paste(composer: &mut Composer, loaded: &Loaded, text: &str) {
        let stroke = KeyStroke::named("paste", Some(text.to_string()));
        composer
            .route_key(loaded, &stroke, &RouteContext::composer())
            .await;
    }

    #[tokio::test]
    async fn paste_handlers_are_asked_in_order_until_one_answers() {
        let loaded = load_plugins(&[
            (
                "first",
                r#"
return { setup = function()
    mote.ui.register_paste(function(paste)
        if paste.text == "literal" then return false end
        if paste.text == "both" then
            return { { label = "A", text = "one" }, " and ", { label = "A", detail = "2" } }
        end
    end)
end }
"#,
            ),
            (
                "second",
                r#"
return { setup = function()
    mote.ui.register_paste(function(paste)
        return { label = "B", detail = paste.lines .. "/" .. paste.chars .. "@" .. paste.cursor }
    end)
end }
"#,
            ),
        ])
        .await;
        let mut composer = Composer::new();

        // The first leaves it, so the second answers.
        paste(&mut composer, &loaded, "a\r\nbc").await;
        assert_eq!(composer.labels().show(composer.draft()), "[B #1, 2/4@0]");
        assert_eq!(composer.expanded_draft(), "a\nbc");

        // `false` keeps it as text, even one the default would collapse.
        composer.load_draft("", 0);
        paste(&mut composer, &loaded, "literal").await;
        assert_eq!(composer.draft(), "literal");

        composer.load_draft("", 0);
        paste(&mut composer, &loaded, "both").await;
        assert_eq!(
            composer.labels().show(composer.draft()),
            "[A #1] and [A #2, 2]"
        );
        assert_eq!(composer.expanded_draft(), "one and both");
        assert!(composer.warnings().is_empty(), "{:?}", composer.warnings());
    }

    #[tokio::test]
    async fn a_paste_handler_of_higher_priority_is_asked_first() {
        let loaded = load_plugins(&[
            (
                "rest",
                r#"return { setup = function()
    mote.ui.register_paste(function() return { label = "rest" } end, { priority = -1 })
end }"#,
            ),
            (
                "some",
                r#"return { setup = function()
    mote.ui.register_paste(function(paste)
        if paste.text == "mine" then return { label = "some" } end
    end)
end }"#,
            ),
        ])
        .await;
        let mut composer = Composer::new();
        paste(&mut composer, &loaded, "mine").await;
        paste(&mut composer, &loaded, "other").await;
        assert_eq!(
            composer.labels().show(composer.draft()),
            "[some #1][rest #1]"
        );
    }

    #[tokio::test]
    async fn a_failing_paste_handler_leaves_the_paste_as_it_is() {
        let loaded = load_plugins(&[
            (
                "raises",
                r#"return { setup = function()
    mote.ui.register_paste(function() error("boom") end)
end }"#,
            ),
            (
                "wrong",
                r#"return { setup = function()
    mote.ui.register_paste(function() return { labe = "typo" } end)
end }"#,
            ),
        ])
        .await;
        let mut composer = Composer::new();
        let large = "x\n".repeat(20);
        paste(&mut composer, &loaded, &large).await;
        assert_eq!(composer.draft(), large);
        let warnings = composer.take_warnings().join("\n");
        assert!(
            warnings.contains("raises") && warnings.contains("boom"),
            "{warnings}"
        );
        assert!(warnings.contains("no field `labe`"), "{warnings}");
    }

    const SEARCH_ACTION_SOURCE: &str = r#"
return { setup = function()
    mote.ui.register_action("search", function() return "searched" end,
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
            assert!(matches!(out, RouteOutcome::EditorHandled { .. }));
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
        assert_eq!(
            out,
            RouteOutcome::EditorHandled {
                menu_dismissed: true
            }
        );
        assert_eq!(c.cursor(), 1);
        // Normal-mode ctrl+f is consumed by the editor (stays put).
        let out = c.route_key(&loaded, &KeyStroke::new("ctrl+f"), &ctx).await;
        assert!(matches!(out, RouteOutcome::EditorHandled { .. }));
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
    mote.ui.register_editor(function(t)
        if t.key == "escape" then
            return { handled = false }
        end
        return { handled = true, ops = {} }
    end)
    mote.ui.register_action("interrupt", function() return "interrupted" end,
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
    mote.ui.register_action("close", function() return "closed" end,
        { view = "peek", scope = "local", shortcut = "ctrl+f", priority = 1 })
    mote.ui.register_action("search", function() return "searched" end,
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

    /// A contributor whose words arrive after it has answered.
    #[tokio::test]
    async fn a_late_answer_fills_the_menu_unless_the_user_moved_on() {
        const LATE: &str = r#"
local words, token = {}, nil
mote.autocomplete.register_contributor("late", function(ctx)
    token = ctx.refresh
    return words
end)
mote.extensions.export("arrive", function(word)
    words = { word }
    mote.autocomplete.refresh(token)
end)
"#;
        let loaded = load_plugins(&[("late", LATE)]).await;
        let arrive = async |word: &str| {
            let host = &loaded.host;
            let request = crate::runtime::InvokeRequest::new(
                host.generation(),
                host.cancel_token(),
                "late",
                "arrive",
                crate::runtime::CallbackKind::Export,
                vec![json!(word)],
            );
            host.invoke(request).await.unwrap();
            loaded.take_suggestion_refresh()
        };
        let mut c = Composer::new();
        c.load_draft("a", 1);
        c.refresh_suggestions(&loaded).await;
        assert!(labels(&c).is_empty(), "no matches yet");
        assert!(arrive("alpha").await);
        assert!(c.refresh_late_suggestions(&loaded, None).await.is_some());
        assert_eq!(labels(&c), ["alpha"]);

        // Closed: the answer does not open the menu again, nor does the next.
        c.dismiss_menu();
        assert!(arrive("almond").await);
        assert!(c.refresh_late_suggestions(&loaded, None).await.is_none());
        assert!(!c.menu().open);
        assert!(!arrive("apple").await);

        // Typed on before the answer.
        c.load_draft("al", 2);
        c.refresh_suggestions(&loaded).await;
        c.load_draft("alm", 3);
        assert!(arrive("almost").await);
        assert!(c.refresh_late_suggestions(&loaded, None).await.is_none());
    }

    #[tokio::test]
    async fn autocomplete_without_extensions_uses_command_seed() {
        let loaded = load_plugins(&[]).await;
        let defs = vec![def("search", "Find", &[]), def("send", "Send", &[])];
        let mut c = Composer::new();
        c.load_draft("/s", 2);
        let outcome = c.refresh_suggestions_for(&loaded, Some(&defs)).await;
        assert!(outcome.warnings.is_empty());
        assert_eq!(labels(&c), vec!["/search".to_string(), "/send".to_string()]);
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

    #[test]
    fn show_cursor_defaults_true_and_requires_a_boolean() {
        let parse = |style: Value| parse_composer_style(&style);
        let ComposerStyle::Structured(default) = parse(json!({"prompt": "›"})).unwrap() else {
            panic!("structured composer");
        };
        assert!(default.show_cursor);
        let ComposerStyle::Structured(hidden) = parse(json!({"show_cursor": false})).unwrap()
        else {
            panic!("structured composer");
        };
        assert!(!hidden.show_cursor);
        assert!(
            parse(json!({"show_cursor": "no"}))
                .unwrap_err()
                .to_string()
                .contains("show_cursor")
        );
    }

    /// The draft rows, and the column, text and shape of the one caret.
    fn caret_of(
        composer: &Composer,
        presentation: &ComposerPresentation,
    ) -> (Vec<String>, Option<(usize, String, Caret)>) {
        let frame = composer.styled_frame(24, 6, presentation);
        let rows = (frame.content_rows.iter())
            .map(StyledLine::plain_text)
            .collect();
        let mut carets = Vec::new();
        for line in frame.lines() {
            let mut column = 0;
            for span in line.spans {
                if let Some(shape) = span.attributes.caret {
                    carets.push((column, span.text.clone(), shape));
                }
                column += crate::terminal::frontend::styled::display_width(&span.text);
            }
        }
        assert!(carets.len() <= 1, "one caret: {carets:?}");
        (rows, carets.pop())
    }

    #[test]
    fn the_cursor_is_on_the_text_and_takes_no_column() {
        let mut composer = Composer::new();
        assert!(composer.replace_range(0, 0, "abc"));
        for shape in [Caret::Default, Caret::Block, Caret::Bar] {
            composer.editor_presentation.cursor = shape;
            for (cursor, row, column, text) in [
                (0, "› abc", 2, "a"),
                (1, "› abc", 3, "b"),
                (3, "› abc ", 5, " "),
            ] {
                composer.cursor = cursor;
                let (rows, caret) = caret_of(&composer, &ComposerPresentation::default());
                assert_eq!(rows, [row]);
                assert_eq!(caret, Some((column, text.to_string(), shape)));
            }
        }
    }

    #[test]
    fn an_empty_draft_has_the_cursor_on_its_placeholder() {
        let composer = Composer::new();
        let mut presentation = ComposerPresentation::default();
        let (rows, caret) = caret_of(&composer, &presentation);
        assert_eq!(rows, ["› Write a message…"]);
        assert_eq!(caret, Some((2, "W".to_string(), Caret::Default)));

        presentation.placeholder.clear();
        let (rows, caret) = caret_of(&composer, &presentation);
        assert_eq!(rows, ["›  "]);
        assert_eq!(caret, Some((2, " ".to_string(), Caret::Default)));
    }

    #[test]
    fn a_hidden_cursor_marks_no_caret_and_changes_no_text() {
        for draft in ["", "abc"] {
            let mut composer = Composer::new();
            composer.load_draft(draft, draft.len());
            let shown = ComposerPresentation::default();
            let hidden = ComposerPresentation {
                show_cursor: false,
                ..ComposerPresentation::default()
            };
            let (rows, caret) = caret_of(&composer, &hidden);
            assert_eq!(rows, caret_of(&composer, &shown).0);
            assert_eq!(caret, None);
        }
    }

    #[tokio::test]
    async fn shift_tab_routes_once_to_the_bundled_effort_action_and_keeps_the_draft() {
        let loaded = load_plugins(&[(
            "bundled.effort",
            include_str!("../../bundled/effort/init.lua"),
        )])
        .await;
        let mut c = Composer::new();
        let ctx = RouteContext::composer();
        for ch in "keep".chars() {
            let out = c.route_key(&loaded, &KeyStroke::character(ch), &ctx).await;
            assert!(
                matches!(out, RouteOutcome::DefaultEdited | RouteOutcome::Unhandled),
                "{out:?}"
            );
        }
        let out = c
            .route_key(&loaded, &KeyStroke::new("shift+tab"), &ctx)
            .await;
        match out {
            RouteOutcome::ViewAction(action) => {
                assert_eq!(action.owner, "bundled.effort");
                assert_eq!(action.action_name, "cycle-effort");
                assert_eq!(action.scope, ActionScope::Global);
            }
            other => panic!("expected the bundled effort action, got {other:?}"),
        }
        // Routing only selects the action; the draft is untouched.
        assert_eq!(c.draft(), "keep");
    }

    /// A user action on shift+tab with the given priority, beside the bundled one.
    fn user_shift_tab(priority: i64) -> String {
        format!(
            r#"return {{ setup = function()
    mote.ui.register_action("user-cycle", function(_ctx) return "user" end,
        {{ scope = "global", shortcut = "shift+tab", priority = {priority} }})
end }}"#
        )
    }

    #[tokio::test]
    async fn user_shift_tab_action_follows_the_global_priority_rules() {
        let bundled = include_str!("../../bundled/effort/init.lua");
        let press = |loaded: Loaded| async move {
            let mut c = Composer::new();
            let ctx = RouteContext::composer();
            for ch in "keep".chars() {
                let _ = c.route_key(&loaded, &KeyStroke::character(ch), &ctx).await;
            }
            let out = c
                .route_key(&loaded, &KeyStroke::new("shift+tab"), &ctx)
                .await;
            assert_eq!(c.draft(), "keep", "routing never edits the draft");
            out
        };

        // Equal priority: a tie invokes neither action and reports the owners.
        let tied = load_plugins(&[
            ("bundled.effort", bundled),
            ("user.keys", user_shift_tab(0).as_str()),
        ])
        .await;
        match press(tied).await {
            RouteOutcome::ShortcutTie { stage, resolution } => {
                assert_eq!(stage, ShortcutStage::Global);
                let ShortcutResolution::Tie { warning, .. } = resolution else {
                    panic!("expected a tie resolution");
                };
                assert!(
                    warning.contains("bundled.effort") && warning.contains("user.keys"),
                    "{warning}"
                );
            }
            other => panic!("expected a shortcut tie, got {other:?}"),
        }

        // Higher priority: the user action overrides the bundled binding.
        let overriding = load_plugins(&[
            ("bundled.effort", bundled),
            ("user.keys", user_shift_tab(1).as_str()),
        ])
        .await;
        match press(overriding).await {
            RouteOutcome::ViewAction(action) => {
                assert_eq!(action.owner, "user.keys");
                assert_eq!(action.action_name, "user-cycle");
            }
            other => panic!("expected the user action, got {other:?}"),
        }

        // Lower priority: the bundled action keeps shift+tab.
        let losing = load_plugins(&[
            ("bundled.effort", bundled),
            ("user.keys", user_shift_tab(-1).as_str()),
        ])
        .await;
        match press(losing).await {
            RouteOutcome::ViewAction(action) => assert_eq!(action.owner, "bundled.effort"),
            other => panic!("expected the bundled action, got {other:?}"),
        }
    }
}
