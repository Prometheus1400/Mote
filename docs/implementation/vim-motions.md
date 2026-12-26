# Vim motions plugin

**In progress · 2026-12-26** · [Gaps and rationale](../research/vim-motions.md) · [References](../research/references/vim-editors.md)

Add an opt-in Vim plugin in Lua, after closing the editor-contract gaps it needs. Kaleb approved building it in one Claude session instead of with the usual workers.

## No coupling

Rust must not know this plugin exists.

- Rust gains only general editor features. No Rust source, test or build file names Vim or one of its modes.
- The plugin is not embedded: `src/extensions/assets.rs` has no entry for it. `init.lua` loads `plugins/vim/init.lua` by path, as it would any user plugin.
- The plugin uses only the API in `types/mote.lua`.
- Its cases live in Lua beside it. A generic Rust harness runs the case file of any editor plugin.

## Before starting

Start from `main` at `ba48585` or later, which has the UX and plugin work this plan builds on.

## Contract

Settle these names before any worker starts. All are additions except the two behavior fixes.

```lua
-- editor context: new fields
ctx.turn_active   -- boolean
ctx.draft_epoch   -- integer; changes when the draft is submitted, restored, loaded or edited externally

-- editor response: new field, kept until the next one.
-- Cleared when draft_epoch changes, on reload and on editor failure
presentation = { cursor = "bar" | "block", label = "NORMAL" }

-- edit ops
{ op = "move_row", delta = -1 }                              -- by screen row
{ op = "set_selection", anchor = 0, head = 3, cursor = 2 }   -- cursor is optional

-- host function
mote.text.graphemes(text)   -- scalar offsets of grapheme boundaries, including 0 and the end
```

- An editor-opened undo group survives deferred typing, Backspace, Delete, paste, newline and cursor keys.
- `menu = "dismiss"` in a response suppresses the suggestion refresh for that key.
- The `jj` timeout needs no new API: the editor calls `mote.ui.after`.

## Plugin scope

| Release 1 | Contents |
| --- | --- |
| Modes | Insert (initial, and after submit), Normal, Visual, V-Line |
| Motions | `h j k l`, `0 ^ $`, `w b e W B E`, `gg G`, `f F t T ; ,`, `%`, `{ }`, counts |
| Operators | `d c y` with motions and text objects, `dd cc yy D C Y` |
| Text objects | `iw aw iW aW`, quotes, brackets |
| Edits | `i a I A o O`, `x X s S r ~ J p P`, `u`, Ctrl+R, `.` |
| Options | `opts.escape_chord` (default `"jj"`, `false` disables), `opts.chord_timeout_ms` (default 250) |

Not in release 1: `:`, `/`, Replace mode, named registers, macros, paging keys, system clipboard.

Input rules:

- **Escape** in Insert, Visual or a pending command changes only Vim state, and closes any menu. In Normal it is deferred during a turn, which stops it, and when the draft is empty, which leaves double-Esc [rewind](ux/rewind.md) reachable. Otherwise it is consumed, so it cannot clear the draft.
- **Enter** is consumed while a command is pending. Otherwise it is deferred, so menus and submit behave as usual.
- **Normal and Visual** consume printable keys and map Backspace and Delete to Vim motions. Unused modified keys are deferred, so global shortcuts, Ctrl+G and the default editing keys keep working. Normal-mode Ctrl+R is redo. In Insert it is left for the proposed [history search](ux/prompt-history.md).
- **A new `draft_epoch`** clears pending state and counts, and returns to Insert. Registers survive.

## Work

| Order | Task | Files | Done when |
| --- | --- | --- | --- |
| 1 | Undo group and menu fixes (G1, G3) | `src/frontend/composer.rs`, `src/frontend/ui.rs`, `tests/composer_editor_contract.rs` | `cw`, type, Backspace and Ctrl+W, type, Escape, `u` restores the original. `x` in a command name leaves the menu closed |
| 2 | Context fields, `move_row`, selection cursor, `graphemes` (G4–G7, G9) | `composer.rs`, `core.rs`, `ui.rs`, `src/extensions/host.rs`, `types/mote.lua`, same test | Tests cover a wrapped row, an emoji, a submit and an active turn |
| 3 | Block cursor and mode label (G2) | `composer.rs`, `native.rs`, `tests/composer_appearance.rs` | Block covers the character without shifting text, at end of line and on wide characters. The label shows in the native look and every preset, never adds or removes a row, and is dropped when it does not fit. Both clear on submit |
| 4 | Plugin core: Insert and Normal, motions, operators, counts, text objects, chord | `plugins/vim/`, `tests/editor_plugins.rs` (generic harness) | Table tests pass: draft with cursor, keys, expected draft, cursor and mode |
| 5 | Visual modes, `.`, registers and put, `J` | `plugins/vim/` | Table tests extended |
| 6 | Docs and a manual pass | `plugins/README.md`, a decision record for the contract (0093 or later), `docs/design/frontend.md` | The checks below are recorded |

Tasks 1–3 share `composer.rs`, so run them one at a time. Tasks 4 and 5 can start once task 2 has landed.

## Acceptance checks

Automated, offline, with no model calls:

- Vim cases run through the real host and `route_key`, using only the public API.
- Escape with suggestions open leaves Insert and does not cancel a scripted turn. A second Escape does.
- Idle Normal Escape keeps a non-empty draft. With an empty draft it is deferred.
- After Enter in Normal mode, the bar cursor returns and the label clears before the next key.
- A pasted `jj` is inserted as text. Typed `jj` slower than the timeout is too, with the timer run by the test.
- `d` then Enter does not submit.
- A failing editor callback leaves default editing and clears the block cursor and label.
- With the plugin off, the composer renders as before.

By hand, in Rex and in tmux: cursor and label in each mode, wrapped `j`/`k`, wide characters, a multi-line draft taller than the composer, `/reload` in Normal mode, and Ctrl+G from Normal mode.

## Risks

- Every key sends the whole draft to Lua. Measure typing latency with a large pasted draft in task 4, and record it.
- Keys wait while the editor callback runs. Check that a busy Lua tool does not delay typing.
