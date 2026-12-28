# Composer editing keys

**Partly implemented · 2026-12-26** · [Ranking](../research/ux-gaps.md) · [Order and foundations](README.md) · Builds on [Decision 0026](../decisions/0026-composer-editing-behavior.md) and [Decision 0087](../decisions/0087-composer-editor-and-newline.md)

**Goal:** the editing keys people use in a shell, Pi, Codex and Claude Code work in Mote's composer without configuration.

## Status

The default keys are built. [Frontend design](../design/frontend.md#composer) lists them, and [0105](../decisions/0105-editing-key-choices.md) records the choice of Ctrl+W and redo keys. What is left lets Lua ask for an edit by name, which nothing needs until F1 is built.

## Remaining work

| Order | Change | Needs |
| --- | --- | --- |
| R7 | [Named edits](#named-edits) in Rust | — |
| R8 | Lua names in action results and editor responses | R7, [F1](README.md#f1-action-conditions-and-results), a `MoteComposerEdit` alias in `types/mote.lua` |

A kill ring with Alt+Y is not planned: [0087](../decisions/0087-composer-editor-and-newline.md) says there is none.

Not checked: the keys in terminal programs with a window of their own (Terminal, iTerm2, kitty, Ghostty, WezTerm, VS Code). Their bytes were simulated through tmux.

## Named edits

```rust
// src/frontend/composer_edits.rs (new)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposerEdit {
    Left, Right, WordLeft, WordRight, LineStart, LineEnd, DraftStart, DraftEnd,
    DeleteLeft, DeleteRight,
    KillWordLeft, KillWordRight, KillBigWordLeft, KillLineLeft, KillLineRight,
    Yank, Undo, Redo,
}
impl ComposerEdit {
    pub fn from_name(name: &str) -> Option<Self>;   // snake_case names of the variants
    pub fn default_for_key(key: &str) -> Option<Self>;
}

// src/frontend/composer.rs
impl Composer {
    pub fn apply_named_edit(&mut self, edit: ComposerEdit) -> bool; // true when anything changed
}
```

- `apply_default_key` looks up `default_for_key` before its final `Unhandled` arm. Existing key arms move behind the named edits, so there is one implementation.
- Kills go through `apply_edit_ops`, so undo, selection and clamping stay in one place.

### Lua

Two small additions, both through existing extension points:

- [F1](README.md#f1-action-conditions-and-results) accepts `edit = "<name>"` in an action result, so remapping needs no reimplementation:

```lua
mote.ui.register_action("delete-word", function() return { edit = "kill_word_left" } end,
  { scope = "global", shortcut = "ctrl+backspace" })
```

- Custom editors may return `edit = "<name>"` next to `ops` in their response. Apply `ops` first, then the named edit.

## Files for the remaining work

| File | Change |
| --- | --- |
| `src/frontend/composer_edits.rs` (new), `src/frontend/mod.rs` | Names and key table (R7) |
| `src/frontend/composer.rs` | `apply_named_edit`, editor response |
| `types/mote.lua` | `MoteComposerEdit` alias (R8) |

No saved format changes.
