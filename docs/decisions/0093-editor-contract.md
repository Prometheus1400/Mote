# 0093. Give composer editors turn, draft, row and presentation facts

Status: Accepted; partly superseded by [0119](0119-terminal-cursor.md)
Date: 2026-12-26
Decision maker: Kaleb (approved the plan and required that Rust not know the plugin; delegated the details below)

## Context

[0026](0026-composer-editing-behavior.md) lets a Lua extension replace composer editing. Building a [Vim plugin](../../plugins/vim/README.md) on it showed [what a modal editor could not do](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/vim-motions.md#gaps): keep one undo step across keys it defers, show its state, keep the completion menu shut, or know whether a turn runs or the draft was sent.

## Decision

Extend the public editor contract. Every addition describes the composer, not a particular editor.

**Input** gains `turn_active`, `draft_epoch` and `rows`. The epoch changes when the draft is submitted, cleared, restored, loaded or edited externally. `rows` holds the start and end of each row as wrapped on screen. Unset fields are now `nil`, as the types always said, not `mote.null`.

**The response** gains `presentation = { cursor = "default" | "block", label = "…" }`. It stays until the editor returns another, and resets when the epoch changes, on reload and when the editor fails. A block covers the character without moving text. The label goes in the bottom border, the bottom padding or the last draft row. It never adds a row, in line with [0089](0089-minimal-native-look-and-notices.md), and is left out when there is no room.

**Undo.** A group an editor begins stays open while it defers keys. It ends when the editor ends it, on undo, redo or a new draft, or when the editor fails.

**Menu.** `menu = "dismiss"` also stops that response's edits from reopening the menu.

**Also:** `set_selection` takes an optional `cursor`, and `mote.text.graphemes(text)` splits text into visible characters.

## Alternatives

- **Vim in Rust**, as Codex does. Rejected: 0026 puts editing behavior in Lua, and users could not change it.
- **A `move_row` operation.** Rejected for `rows`: the editor can then move, select and keep a column by its own rules, and Rust holds no movement policy.
- **A timer in the input.** Not needed: `mote.ui.after` works from an editor.
- **`mote.ui.set_look`, a footer or notices for the mode.** They redraw the transcript, replace the look's footer or add rows.

## Consequences

- An editor receives the whole draft and its rows on every key. With the Vim plugin, a release build took a median 3.4 ms per typed key and 10.5 ms per deletion in a 100 KB draft, and 0.4 ms and 1.2 ms at 10 KB ([measurement](../../experiments/07-vim-editor-contract/README.md#typing-latency)).
- Rust gains a `reverse` text attribute for the block cursor. Lua cannot set it.
- Checks: `tests/composer_editor_contract.rs`, the `loop_editor_*` tests in `src/frontend/loop.rs`, and the key cases in `plugins/vim/tests/keys.lua`, in a format that any editor plugin can use.
