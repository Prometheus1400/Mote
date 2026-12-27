# Large pastes

**[Next round](README.md#next-round) · checked against `96ed416`, 2026-12-26** · [Ranking](../research/ux-gaps.md) · [Order and foundations](README.md) · Builds on decisions [0077](../decisions/0077-context-input.md), [0078](../decisions/0078-request-budget.md) and [0093](../decisions/0093-editor-contract.md)

**Goal:** paste a log and still see your prompt.

The composer needs a short placeholder that stands for larger text and behaves as a single unit. It is built on `feat/attachments` (`12270c7`) and not merged. The unfinished image work in that worktree follows [an older design](../decisions/0111-images-are-read-from-files.md) and is not needed.

## Today

- `insert_text` puts the whole paste into the draft (`src/frontend/composer.rs:563`). A 500-line log fills the live area.

## Behaviour

A paste of more than 10 lines or 1,000 characters becomes a placeholder:

```text
> why does this fail? [Pasted text #1 +312 lines]
```

- The model, session history and transcript receive the full text in its original position.
- The cursor steps over a placeholder. Backspace, Delete, a word deletion or a cut that touches it removes all of it. Undo and yank bring it back.
- Pasting the same text again straight after replaces the placeholder with the full text, for people who want to edit it.
- The external editor opens with the full text. Text that comes back is not collapsed again.
- The transcript shows the first lines and a count, with in-place expansion.
- Typing something that looks like a placeholder does nothing special. Only ranges the composer created count.

## Upstream

- **Codex** collapses pastes over [1,000 characters](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/bottom_pane/chat_composer.rs#L523) into [numbered placeholders](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/bottom_pane/chat_composer.rs#L2035).
- **Pi** collapses over 10 lines or 1,000 characters into `[paste #1 +123 lines]` and treats the marker as one unit (`pi-tui/dist/components/editor.js:11`, `:1069`).
- **Claude Code** [collapses pastes over 800 characters or 3 lines](https://code.claude.com/docs/en/terminal-config#paste-large-content), removes a placeholder whole, and restores it with Ctrl+Y.

Use Pi's thresholds. Three lines is too eager for short snippets that people want to read before sending.

## Design

```rust
// src/frontend/composer_elements.rs
pub struct Element { pub id: u32, pub range: Range<usize>, pub text: String } // scalar offsets

impl Composer {
    pub fn insert_element(&mut self, label: String, text: String);
    pub fn expand(&self) -> String;
}
```

- The draft remains an ordinary string that contains the label. Existing editors and widgets keep working.
- `splice` (`composer.rs`) is the only place text changes. It shifts later ranges and widens any edit that cuts into an element to cover all of it.
- Undo snapshots (`Snapshot`) and the single Ctrl+Y slot (`killed`) carry the elements they contain.
- `take_draft` becomes `take_expanded`. If submission is rejected, the core restores the unexpanded draft with its elements, not the expanded text.
- Custom Lua editors receive `elements = { { start, stop, kind, label } }` in their input table, beside `rows`. Edits they return go through the same `splice`. A cursor or selection end they place inside an element moves to its nearer edge, so Vim motions need no changes. Add Vim cases for `x`, `dw` and `p` on a placeholder.
- A paste arrives in two places, `apply_default_key` (`paste`) and `TerminalCore::on_input`. Both call one new method that decides whether to collapse.

- The collapse thresholds are options on the bundled composer default.

## Files

| File | Change |
| --- | --- |
| `src/frontend/composer_elements.rs` (new), `composer.rs` | Elements and atomic edits |
| `src/frontend/core.rs`, `input.rs` | Paste handling, submit, restore |

## Tests

| Test | File | Asserts |
| --- | --- | --- |
| `large_paste_collapses_and_submits_full_text` | `composer_elements.rs` | Thresholds on both sides; text in place |
| `edits_touching_element_remove_it_whole` | `composer_elements.rs` | Every deleting edit, then undo and yank |
| `typed_placeholder_text_is_plain` | `composer_elements.rs` | No expansion |
| `rejected_submit_restores_elements` | `core.rs` | Collapsed draft returns intact |
| `random_edits_keep_ranges_valid` | `composer_elements.rs` | A seeded edit sequence never leaves a bad range |

## Acceptance

1. Paste a 500-line log. The live area stays small and the scripted request contains every line.
