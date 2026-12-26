# Transcript expansion (Ctrl+O): cost and budgets

Status: Partial · 2026-12-26 · Question: does a Ctrl+O redraw stay under 100 ms at the default budget, and what do the expanded budgets cost?

Decision record: [0088](../decisions/0088-in-place-expansion.md). Design: [expansion section](../design/visual-language.md#expansion).

## Method

- Timed by `bench_toggle_to_finished_replay` in `tests/transcript_expansion.rs` (ignored test). Each round calls `TerminalCore::toggle_expanded()`, then awaits `prepare_replay` on a scripted in-memory port. It measures the core and replay work only. It excludes the terminal write, the Lua UI host (no `tool_group` or detail hooks) and tool records.
- Workload: alternating user questions and assistant answers (short Markdown with a list), 100, 1,000 and 10,000 records, width 100, height 40.
- Three rounds per size; the first round is a toggle from the current state, so rounds alternate expanded and collapsed.

## Environment

- Machine: Apple M3, macOS 27.2.0 (Darwin 27.2.0 arm64).
- Rust: `rustc 1.97.0-nightly (d7f14d3d8 2026-05-15)`.
- Repository state: worktree `/Users/kaleb/Projects/Mote-ux`, branch `feat/ux-plugins`, base commit `954c512` plus uncommitted changes.

## Command

```sh
cargo test --release --test ui transcript_expansion::bench_toggle -- --ignored --nocapture
```

## Results (single run, ms)

| records | round | mode | rows | retained records | elapsed |
|---|---|---|---|---|---|
| 100 | 0 | expanded | 449 | 100 | 2.48 |
| 100 | 1 | collapsed | 449 | 100 | 1.54 |
| 100 | 2 | expanded | 449 | 100 | 1.62 |
| 1,000 | 0 | expanded | 4000 | 1000 | 9.54 |
| 1,000 | 1 | collapsed | 1000 | 256 | 2.54 |
| 1,000 | 2 | expanded | 4000 | 1000 | 7.84 |
| 10,000 | 0 | expanded | 4000 | 1024 | 7.53 |
| 10,000 | 1 | collapsed | 1000 | 256 | 2.07 |
| 10,000 | 2 | expanded | 4000 | 1024 | 6.60 |

Every toggle at these sizes is under 10 ms. The 100 ms target is met for this workload, which has no tool groups and no Lua host. Tool-heavy sessions with a bundled UI host are not measured yet, so the 100 ms claim does not cover them.

## Viewer removal and live-toggle fix (2026-12-26)

- The alternate-screen viewer is gone; [0088](../decisions/0088-in-place-expansion.md) records the decision. Ctrl+T and F2 run `toggle-expanded` like Ctrl+O.
- Bug fixed: toggling twice during a live turn left one extra copy of the open tool group. The replacement rewrote the transcript through the turn boundary, but the UI bridge still held the open group and committed it again at turn end. The loop now resets the bridge's views after a replacement and re-seeds the open calls from the core. Covered by `toggle_twice_while_the_turn_is_live_matches_a_fresh_render` in `tests/transcript_expansion_terminal.rs`.
- <a id="viewer-removal"></a>Viewer test mapping: the core child-rows test became `expanded_replay_renders_persisted_child_calls`; the markdown viewer test became `expanded_replay_renders_accepted_markdown_independently_with_active_style`; the resize-deferral test became `expanded_resizes_merge_into_one_replay_at_the_final_geometry`; the tool-detail tests moved to `render_tool_history_styled` (raw-mode assertions dropped with the raw toggle); the appearance scenarios now use Ctrl+O and regenerated goldens. Dropped with their subject: viewer paging and page cache, viewer search, viewer raw mode, and the `v` toggle.
- New coverage: a 50,000-line result through a Lua host (budgets), detail hook order while expanded, a streamed text toggle, a rebound toggle key, a pointer-capture check, and a VT-emulator run where two toggles equal a fresh render.
- No new timings were taken. The table above is still the only measurement.

## Not measured yet

- Release timings with the offline fixtures in `tests/interactive_resume_bench.rs` (tool groups, Lua hooks).
- Expanded budgets with the Lua `tool_group` hook on every group.
- End-to-end key-to-screen time in the live terminal (see the live check in the final report).

These remain open. Planned experiments stay unrun until their numbers exist.
