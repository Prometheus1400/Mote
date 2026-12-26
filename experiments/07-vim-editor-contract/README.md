# 07 Can the current editor contract carry Vim motions?

**Run · 2026-12-26 · Partly. See [the gap list](../../docs/research/vim-motions.md#gaps)**

Three throwaway integration tests drive a small Lua editor through `Composer::route_key` and print what happens. They assert nothing and call no model.

## Run

From the repository root:

```sh
cp experiments/07-vim-editor-contract/contract.rs tests/vim_probe.rs
cp experiments/07-vim-editor-contract/undo.rs tests/vim_undo_probe.rs
cp experiments/07-vim-editor-contract/timer.rs tests/vim_timer_probe.rs
cargo test --offline --test vim_probe --test vim_undo_probe --test vim_timer_probe -- --nocapture
rm tests/vim_probe.rs tests/vim_undo_probe.rs tests/vim_timer_probe.rs
```

## Results

Environment: macOS (Darwin 27.2.0), debug profile. Output was from `main` at `ba48585`. The first six cases and both undo cases printed the same before the UX and plugin work, at `403bcae`. The timer case needs `ba48585`.

| Case | Observed |
| --- | --- |
| `x` in `/modz` with `menu = "dismiss"`, then the suggestion refresh the UI runs after a draft change | Menu closed by the response, reopened by the refresh |
| Editor returns `{handled = false, key = "down"}` for `j` | `j` is typed into the draft. A deferral cannot substitute another key |
| Cursor at offsets 0 and 1 of `abc` | `› █abc` and `› a█bc`. The glyph takes its own column |
| `set_selection` from 0 to 2 | `› ab█c`. The cursor is drawn after the selected text |
| Fields in the editor context | `cursor, draft, key, menu_open, menu_selected, selected_suggestion, selection, suggestion_count, text, token` |
| Standard libraries in the plugin | `io`, `os` and `utf8` present, including `io.popen` |
| Begin a group at `C`, type `abc`, Escape, `u` | Restores `old text` |
| The same with one Backspace while typing | `u` leaves `a`. The default Backspace ended the editor's group |
| Editor calls `mote.ui.after` on `j`, and the test then runs the queued callback | One request is queued. The pending flag is true before the callback and false after |

The timer case drives `take_after_requests` and `run_after` itself. It does not show that the frontend loop schedules them; that was read from `src/frontend/ui.rs` and `loop.rs`.
