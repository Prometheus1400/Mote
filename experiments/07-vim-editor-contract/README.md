# 07 Can the editor contract carry Vim motions?

**Run · 2026-12-26 · Partly. See [the gap list](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/vim-motions.md#gaps)**

Three throwaway integration tests drive a small Lua editor through `Composer::route_key` and print what happens. They assert nothing and call no model.

## Run

Run the probes at the revision that recorded them, `12547bd`. The contract probe uses the editor's drawn cursor glyph from that revision.

```sh
git worktree add --detach .worktrees/vim-editor-probes 12547bd
cd .worktrees/vim-editor-probes
for probe in contract undo timer; do
  printf '#[path = "../../experiments/07-vim-editor-contract/%s.rs"]\nmod vim_%s;\n' $probe $probe >> tests/suites/bench.rs
done
cargo test --offline --features bench --test bench vim_ -- --nocapture
git restore tests/suites/bench.rs
```

## Results before Decision 0093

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

## Typing latency

**Run · 2026-12-26.** [Decision 0093](../../docs/decisions/0093-editor-contract.md) sends an editor the whole draft on every key. `latency.rs` times `route_key` with the finished plugin: 21 keys per case after one frame at 80 columns, with the cursor mid-draft.

In the same historical checkout:

```sh
printf '#[path = "../../experiments/07-vim-editor-contract/latency.rs"]\nmod vim_latency;\n' >> tests/suites/bench.rs
cargo test --release --offline --locked --features bench --test bench vim_latency:: -- --nocapture
git restore tests/suites/bench.rs
```

Median (maximum) milliseconds per key:

| Draft | No plugin, typing | Insert, typing | `l` `h` | `j` `k` | `x` |
| --- | --- | --- | --- | --- | --- |
| 200 B | 0.00 (0.01) | 0.03 (0.11) | 0.04 (0.05) | 0.03 (0.05) | 0.06 (0.11) |
| 10 KB | 0.01 (0.04) | 0.40 (1.39) | 0.38 (0.82) | 0.38 (0.77) | 1.23 (1.40) |
| 100 KB | 0.13 (0.14) | 3.39 (11.90) | 3.33 (6.27) | 2.88 (4.81) | 10.48 (12.61) |

One run on an Apple M3, macOS (Darwin 27.2.0), with other builds possibly running. It excludes drawing.
