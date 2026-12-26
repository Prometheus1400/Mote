# Vim editing in Codex and Pi

**Reference notes · 2026-12-26 · Source reading only, nothing built or run** · Question: [Vim motions plugin](../vim-motions.md)

Earlier notes on undo and Enter handling are in the [composer walkthrough](composer.md).

## Sources

| Source | Version | Paths read |
| --- | --- | --- |
| [openai/codex](https://github.com/openai/codex) (Apache-2.0) | commit [`f8cc658d`](https://github.com/openai/codex/tree/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src) | `codex-rs/tui/src/`: `bottom_pane/textarea.rs`, `bottom_pane/textarea/vim*.rs`, `bottom_pane/chat_composer.rs`, `keymap.rs` |
| [pi-vim](https://github.com/lajarre/pi-vim) (MIT) | npm 0.16.0, installed copy. Commit not recorded | `README.md`, `index.ts` in part |
| Kaleb's Pi `composer` extension | dotfiles commit `fcd030c9` | `.pi/agent/extensions/composer/vim-escape.ts`, `config.ts`; `.pi/agent/settings.json` |

## Codex builds Vim into the textarea

- [`vim.rs`](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/bottom_pane/textarea/vim.rs) holds the state model: mode (Normal, Insert, Replace), pending command (operator, text object, find, replace), motions and text objects. There is no Visual mode.
- Dot repeat stores semantic edits, not keys. Counts multiply across operator and motion.
- Escape in Insert, Replace or a pending command is an editing key. It does not cancel a popup or interrupt the turn.
- A successful submission returns the composer to Insert mode. This is a setting, on by default.
- The cursor is a bar in Insert and follows the mode otherwise. The footer shows the mode.
- In Normal mode, `j` and `k` at the edge of the draft browse prompt history.
- [`vim_commands_tests.rs`](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/bottom_pane/textarea/vim_commands_tests.rs) is a useful list of behavior cases.

## pi-vim is an extension over Pi's editor

It offers Normal, Insert, Visual, V-Line and a small `:` line. The `:` line runs Pi slash commands and restores the draft afterwards. It mirrors the unnamed register to the system clipboard, colors the border and label by mode and changes the hardware cursor shape. Escape in idle Normal mode reaches Pi and aborts. A submit returns it to Insert.

It has no search, named registers or macros. Its README says it relies on runtime-checked Pi internals.

## What the local setup adds

pi-vim has no insert-mode mappings, so the `composer` extension watches raw terminal input. Typing `jj` within 250 ms acts as Escape. It holds the first `j` on a timer and inserts it if nothing follows. A paste is left alone. Settings also set every mode's border to follow the mode color.

## Takeaway for Mote

Follow [decision 0026](../../decisions/0026-composer-editing-behavior.md) and write Vim in Lua. This departs from Codex, which builds it into Rust, so that users can replace or change it. Take Codex's state model and behavior cases. Take pi-vim's feature set, and give as public API what it has to reach for privately. If code or tests are copied from either, record the attribution.
