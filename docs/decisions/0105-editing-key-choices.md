# 0105. Follow the shell for Ctrl+W and redo with Alt

Status: Proposed
Date: 2026-12-26
Decision maker: Kaleb (not yet reviewed)

## Context

Ctrl+W stopped at punctuation like the other word keys, so `open src/main.rs` lost only `rs`. The composer could redo but no key did it, and there is no common redo key to copy: Claude Code and Pi list none, and [Codex pairs Shift with its undo keys](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/keymap.rs#L2081), which Mote does not use.

## Decision

- Ctrl+W deletes back to the previous whitespace, as shells and Claude Code do. Alt+Backspace and Ctrl+Backspace still stop at punctuation. Codex stops Ctrl+W at punctuation instead.
- Alt+- and Alt+_ redo: the undo chords with Alt for Ctrl. They arrive distinctly with and without a keyboard protocol.

Rejected for redo: Ctrl+Shift+- sends the same byte as undo in legacy terminals, Ctrl+Y puts back a deletion, Ctrl+R is for prompt history and Ctrl+Z should stay free for suspend.

These are default keys, so a selected editor or a global shortcut can take any of them.

## Consequences

One Ctrl+W can remove a long path or URL; undo or Ctrl+Y brings it back. Editors that defer Ctrl+W, such as the Vim plugin in Insert mode, get the same behavior. On macOS the redo keys need "Option as Meta".

Checks: `tests/composer_editing.rs`.
