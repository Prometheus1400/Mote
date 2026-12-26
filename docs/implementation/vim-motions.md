# Vim motions plugin

**Built · 2026-12-26** · [Plugin](../../plugins/vim/README.md) · [Contract](../decisions/0093-editor-contract.md) · [Gaps and rationale](../research/vim-motions.md) · [References](../research/references/vim-editors.md)

Add an opt-in Vim plugin in Lua, after closing the editor-contract gaps it needs. Kaleb approved building it in one Claude session instead of with the usual workers.

## No coupling

Rust must not know this plugin exists.

- Rust gains only general editor features. This work adds no line to Rust source, tests or build files that names Vim. A small test editor in `tests/support/editor_fixtures.rs` already used the name and is unrelated.
- The plugin is not embedded: `src/extensions/assets.rs` has no entry for it. `init.lua` loads `plugins/vim/init.lua` by path, as it would any user plugin.
- The plugin uses only the API in `types/mote.lua`.
- Its cases live in Lua beside it. A generic Rust harness runs the case file of any editor plugin.

## Before starting

Start from `main` at `ba48585` or later, which has the UX and plugin work this plan builds on.

## Contract

[Decision 0093](../decisions/0093-editor-contract.md) records what was built. It differs from the first draft of this plan in three ways:

- The input reports wrapped `rows`, and there is no `move_row` operation. The plugin owns all movement.
- `mote.text.graphemes` returns the characters, not their offsets.
- The cursor is `default` or `block`. `default` is whatever the look draws.

## Plugin scope

| Release 1 | Contents |
| --- | --- |
| Modes | Insert (initial, and after submit), Normal, Visual, V-Line |
| Motions | `h j k l`, `0 ^ $`, `w b e W B E`, `gg G`, `f F t T ; ,`, `%`, `{ }`, counts |
| Operators | `d c y` with motions and text objects, `dd cc yy D C Y` |
| Text objects | `iw aw iW aW`, quotes, brackets |
| Edits | `i a I A o O`, `x X s S r ~ J p P`, `u`, Ctrl+R, `.` |
| Options | `opts.keys`, such as `{ insert = { jj = "normal_mode" } }` (none by default), `opts.key_timeout_ms` (default 250) |

Not in release 1: `:`, `/`, Replace mode, named registers, macros, paging keys, system clipboard.

Input rules:

- **Escape** in Insert, Visual or a pending command changes only Vim state, and closes any menu. In Normal it is deferred during a turn, which stops it, and when the draft is empty, which leaves double-Esc [rewind](ux/rewind.md) reachable. Otherwise it is consumed, so it cannot clear the draft.
- **Enter** is consumed while a command is pending. Otherwise it is deferred, so menus and submit behave as usual.
- **Normal and Visual** consume printable keys and map arrows, Backspace and Delete to Vim commands. Default keys that would type or delete, such as Ctrl+W, do nothing there. Other modified keys are deferred, so global shortcuts and Ctrl+G keep working. Normal-mode Ctrl+R is redo. In Insert it is left for the proposed [history search](ux/prompt-history.md).
- **A new `draft_epoch`** clears pending state and counts, and returns to Insert. Registers survive.

## Work

| Order | Task | Files | Done when |
| --- | --- | --- | --- |
| 1 | Undo group and menu fixes (G1, G3) | `src/frontend/composer.rs`, `src/frontend/ui.rs`, `tests/composer_editor_contract.rs` | `cw`, type, Backspace and Ctrl+W, type, Escape, `u` restores the original. `x` in a command name leaves the menu closed |
| 2 | Context fields, rows, selection cursor, `graphemes` (G4–G7, G9) | `composer.rs`, `core.rs`, `ui.rs`, `src/extensions/host.rs`, `types/mote.lua`, same test | Tests cover a wrapped row, an emoji, a submit and an active turn |
| 3 | Block cursor and mode label (G2) | `composer.rs`, `native.rs`, `tests/composer_appearance.rs` | Block covers the character without shifting text, at end of line and on wide characters. The label shows in the native look and every preset, never adds or removes a row, and is dropped when it does not fit. Both clear on submit |
| 4 | Plugin core: Insert and Normal, motions, operators, counts, text objects, `keys` | `plugins/vim/`, `tests/editor_plugins.rs` (generic harness) | Table tests pass: draft with cursor, keys, expected draft, cursor and mode |
| 5 | Visual modes, `.`, registers and put, `J` | `plugins/vim/` | Table tests extended |
| 6 | Docs and a manual pass | `plugins/README.md`, a decision record for the contract (0093 or later), `docs/design/frontend.md` | The checks below are recorded |

Tasks 1–3 share `composer.rs`, so run them one at a time. Tasks 4 and 5 can start once task 2 has landed.

## Acceptance checks

Automated, offline, with no model calls:

- Vim cases run through the real host and `route_key`, using only the public API.
- Escape with suggestions open leaves Insert and does not cancel a scripted turn. A second Escape does.
- Idle Normal Escape keeps a non-empty draft. With an empty draft it is deferred.
- After Enter in Normal mode, the bar cursor returns and the label clears before the next key.
- With `jj` bound, a pasted `jj` is inserted as text. Typed `jj` slower than the timeout is too, with the timer run by the test.
- `d` then Enter does not submit.
- A failing editor callback leaves default editing and clears the block cursor and label.
- With the plugin off, the composer renders as before.

By hand, in tmux with the offline scripted model (2026-12-26): cursor and label in the native look and the `mote-status`, `quiet`, `codex` and `claude-code` presets, a 9-column terminal, `j` over a wrapped row, wide characters, a draft taller than the composer, the completion menu, `/reload`, Ctrl+G from Normal mode, `jj` typed fast and slowly, and invalid options.

This turned up two older faults, now fixed in `src/frontend/`: stopping a turn cleared the draft, and with a plugin host loaded a key press did not restart the cursor blink.

Not checked: Rex and other terminals directly, and typing while a Lua tool is busy.

## Risks

- Every key sends the whole draft to Lua. Measured: a median 3.4 ms per typed key at 100 KB ([results](../../experiments/07-vim-editor-contract/README.md#typing-latency)).
- Keys wait while the editor callback runs. Whether a busy Lua tool delays typing is not checked.
