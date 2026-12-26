# Composer editing keys

**Partly implemented · 2026-12-26** · [Ranking](../../research/ux-gaps.md) · [Order and foundations](README.md) · Builds on [Decision 0026](../../decisions/0026-composer-editing-behavior.md), [Decision 0087](../../decisions/0087-composer-editor-and-newline.md) and the [composer research](../../research/composer.md)

**Goal:** the editing keys people use in a shell, Pi, Codex and Claude Code work in Mote's composer without configuration.

## Status

Checked against `src/frontend/composer.rs` (`apply_default_key`), `src/commands.rs` (`help_controls`) and `tests/composer_editing.rs`, 2026-12-26. Not yet run in a real terminal or tmux.

### Done

| Key | Name | Notes |
| --- | --- | --- |
| Ctrl+A, Home | `line_start` | Logical line, not wrapped row |
| Ctrl+E, End | `line_end` | Same |
| Alt+B, Alt+Left, Ctrl+Left | `word_left` | Word classes, see [remaining](#remaining-work) |
| Alt+F, Alt+Right, Ctrl+Right | `word_right` | Same |
| Alt+Backspace, Ctrl+Backspace | `kill_word_left` | Same |
| Alt+D, Alt+Delete, Ctrl+Delete | `kill_word_right` | Same |
| Ctrl+U | `kill_line_left` | At a line start it deletes the preceding newline |
| Ctrl+K | `kill_line_right` | At a line end it deletes the following newline |
| Ctrl+Y | `yank` | Yanks the last deletion only |
| Ctrl+H | `delete_left` | Same as Backspace |
| Ctrl+-, Ctrl+_, Ctrl+7 | `undo` | Legacy encodings of Ctrl+_ |
| Ctrl+J | newline | [0087](../../decisions/0087-composer-editor-and-newline.md) |
| Shift+Enter | newline | Where the terminal reports it, [0087](../../decisions/0087-composer-editor-and-newline.md) |
| Backslash, then Enter | newline | Replaces the backslash, [0087](../../decisions/0087-composer-editor-and-newline.md) |
| Ctrl+G | external editor | [0087](../../decisions/0087-composer-editor-and-newline.md) |

Also done: a motion clears the selection, and a deleting key removes a selection first. Edits never split a grapheme. `/help` lists the composer keys. Without a UI host, `core.rs` sends keys through the same `apply_default_key`.

### Remaining work

| Order | Key or change | Current state | Work |
| --- | --- | --- | --- |
| R1 | Ctrl+B, Ctrl+F: one character left or right | Unbound | Add arms to `apply_default_key`. Extension bindings such as Vim's Ctrl+F still take the key first. |
| R2 | Ctrl+Home, Ctrl+End: draft start or end | Unbound | Add arms beside Home and End. |
| R3 | Ctrl+D: delete forward when the draft has text | Unbound. No Ctrl+D binding exists in `src`. | Add an arm that returns `Unhandled` on an empty draft, so any later exit rule can see it. |
| R4 | Alt+_: redo | `redo()` exists and nothing binds it | Bind `alt+_`. Check the encoding without the enhanced keyboard protocol first. |
| R5 | Ctrl+W stops at whitespace | Ctrl+W uses word classes, the same as Alt+Backspace. `open src/main.rs` loses only `rs`. `/help` says "delete back one word". | Recommended: Ctrl+W stops at whitespace, so it removes a whole path. Update `/help` and the test below. |
| R6 | Kill ring and Alt+Y | One slot. Ctrl+Y yanks the last deletion. | **Conflicts with [0087](../../decisions/0087-composer-editor-and-newline.md)**, which says there is no kill ring. Amend 0087 before building this, or drop it. The one-slot behaviour is what is implemented. |
| R7 | Named edits in Rust | Not started. There is no `composer_edits.rs`. | Add `ComposerEdit`, `from_name` and `apply_named_edit`, as in the design below. Needed by R8. |
| R8 | Lua names in action results and editor responses | Not started | Needs [F1](README.md#f1-action-conditions-and-results) and R7. Add a `MoteComposerEdit` alias to `types/mote.lua`. |

### Tests still to write

| Test | File | State |
| --- | --- | --- |
| `ctrl_w_removes_whole_path` | `composer.rs` or `tests/composer_editing.rs` | Not written. Expected to fail until R5 |
| `word_motion_handles_paths_punctuation_and_unicode` | `composer.rs` | Not written. Grapheme motion is covered by `word_and_line_keys_move_by_grapheme` |
| `consecutive_kills_yank_together`, `yank_previous_only_after_yank` | `composer.rs` | Wait for R6 |
| `each_kill_and_yank_is_one_undo_step` | `composer.rs` | Not written. Kills go through `delete_range`, so this is likely but untested |
| `ctrl_d_on_empty_draft_is_not_consumed` | `composer.rs` | Not written. Wait for R3 |
| `global_action_overrides_default_edit` | `tests/ui_hooks.rs` | Not written |
| `editing_keys_work_without_host` | `tests/terminal_controls.rs` | Not written. The no-host path exists in `core.rs` |

Covered already: line-edge joins and the kill-and-yank cases (`kill_keys_delete_words_and_lines_for_yank`), and the Ctrl+-, Ctrl+_ and Ctrl+7 undo variants (the same test and `backslash_enter_continues_the_line_in_one_undo_step`).

## Keys that stay as they are

| Key | Current use |
| --- | --- |
| Ctrl+J | New line |
| Ctrl+T, F2 | Transcript viewer |
| Ctrl+P | Cycle model, consumed before the composer. This rules out Ctrl+P and Ctrl+N as Up and Down. |
| Ctrl+G | External editor ([0087](../../decisions/0087-composer-editor-and-newline.md)) |
| Ctrl+C, Esc | Interrupt and clear |
| Ctrl+R | [Prompt history search](prompt-history.md) |

The transcript viewer, pickers and masked prompt keep their own key handling.

## Upstream

- **Codex** binds the same motions, deletions and yank in its [default keymap](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/keymap.rs#L2195), with [Ctrl+K](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/keymap.rs#L2252) and [Ctrl+Y](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/keymap.rs#L2253).
- **Pi** adds Alt+Y and Ctrl+- for undo (`docs/keybindings.md`).
- **Claude Code** documents [the same table](https://code.claude.com/docs/en/interactive-mode#text-editing), including Ctrl+W to whitespace and Ctrl+_ for undo.

## Terminal notes

- Ctrl+_ arrives from crossterm 0.29 as `ctrl+7` in terminals without the enhanced keyboard protocol, because byte `0x1F` maps to `7`. Accept `ctrl+7`, `ctrl+_` and `ctrl+-`.
- `normalize_key` splits names on both `+` and `-`. Test `ctrl+-` and `alt+_` directly before relying on them (R4).
- Alt keys on macOS need the terminal's "Option as Meta" setting. Ctrl+Left, Ctrl+Right and Ctrl+W cover the same needs without it.

## Design for the remaining work

This is default editing behaviour, which [Decision 0026](../../decisions/0026-composer-editing-behavior.md) gives to Rust. Lua can already replace any key: a selected editor sees keys first, then global actions, then these defaults.

### Named edits

```rust
// src/frontend/composer_edits.rs (new)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposerEdit {
    Left, Right, WordLeft, WordRight, LineStart, LineEnd, DraftStart, DraftEnd,
    DeleteLeft, DeleteRight,
    KillWordLeft, KillWordRight, KillBigWordLeft, KillLineLeft, KillLineRight,
    Yank, YankPrevious, Undo, Redo,
}
impl ComposerEdit {
    pub fn from_name(name: &str) -> Option<Self>;   // snake_case names as in the tables above
    pub fn default_for_key(key: &str) -> Option<Self>;
}

// src/frontend/composer.rs
impl Composer {
    pub fn apply_named_edit(&mut self, edit: ComposerEdit) -> bool; // true when anything changed
}
```

- `apply_default_key` looks up `default_for_key` before its final `Unhandled` arm. Existing key arms move behind the named edits, so there is one implementation.
- Kills go through `apply_edit_ops`, so undo, selection and clamping stay in one place.
- Any kill ring (R6) would live in `Composer`. `load_draft` leaves it alone.

### Lua

Two small additions, both through existing extension points:

- [F1](README.md#f1-action-conditions-and-results) accepts `edit = "<name>"` in an action result, so remapping needs no reimplementation:

```lua
mote.register_action("delete-word", function() return { edit = "kill_word_left" } end,
  { scope = "global", shortcut = "ctrl+backspace" })
```

- Custom editors may return `edit = "<name>"` next to `ops` in their response. Apply `ops` first, then the named edit.

## Files for the remaining work

| File | Change |
| --- | --- |
| `src/frontend/composer_edits.rs` (new), `src/frontend/mod.rs` | Names and key table (R7) |
| `src/frontend/composer.rs` | Arms for R1 to R5, `apply_named_edit`, editor response |
| `src/commands.rs` `help_controls` | Lines for new keys, and the Ctrl+W wording (R5) |
| `types/mote.lua` | `MoteComposerEdit` alias (R8) |

No saved format changes.

## Acceptance

1. In a real terminal and in tmux, type two lines, use each key in the done and remaining tables, and compare with the names above. Not run yet.
2. `/help` lists every key that is bound.
3. `cargo test --locked` for the composer unit tests and `terminal_controls`. Run after each change.

## Risks and open decisions

| Question | Recommendation |
| --- | --- |
| Which key redoes? Upstream products do not agree. | Alt+_ for now. Low use, easy to remap. |
| Should Ctrl+Z undo? | No. Users expect it to suspend. Leave it unbound until suspend is decided. |
| A user's plugin may already bind one of these keys. | It keeps winning, since global actions run before defaults. |
| Is there a kill ring? [0087](../../decisions/0087-composer-editor-and-newline.md) says no. | Decide first (R6). Until then keep the single slot. |
