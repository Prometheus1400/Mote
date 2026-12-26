# Phase 9 · Rebuild the inline transcript

**Complete · 2026-12-23** · [Decision 0081](../decisions/0081-rebuildable-terminal-output.md) · [Delivery order](../implementation-plan.md#9-rebuild-the-inline-transcript)

A user starts in a wide Rex pane, sends `herro`, then opens the session on a narrow screen. The message should have the same one-row padding as a fresh launch at that width. Scrolling up should show the same layout, not fragments of the old background. Editing a plugin and running `/reload` should update earlier messages as well as the next one.

## Rendering contract

| Event | Immediate response | Rebuild |
| --- | --- | --- |
| Width or height changes | Update input geometry, live views and viewer at the latest size. | Coalesce a drag into one replay after 75 ms of quiet. A repeated identical size does nothing. |
| `/reload` succeeds | Reattach and resolve the new host, hooks and palette. | Rebuild once with the installed host, even at the same width. Failed reloads report the error without clearing. |
| `/theme` | Preview live surfaces. Escape restores the prior palette. | Replay once after successfully saving a changed selection. No replay on highlight, cancel or failed save. |
| Typing, spinner, streaming delta, ordinary tool progress | Keep the incremental path. | None. Append newly stable output once. |
| Viewer open | Relayout the alternate screen in place. | Defer inline work until return. Merge pending updates into one current frame. Opening the viewer alone never triggers replay. |

```mermaid
flowchart LR
    A[Resize settled / reload / theme saved] --> B[Capture current session and display state]
    B --> C[Lay out retained source at target width]
    C --> D{Still current?}
    D -->|No| B
    D -->|Yes| E[Replace safe terminal output and draw live frame]
    E --> F[Continue incremental updates]
```

**Source, not terminal rows.** Reuse accepted records by session and position. Keep presentation-only facts that history cannot reconstruct: stable streamed ranges by turn, step and attempt, interruption markers, group boundaries and display-only notices. Never reconstruct Markdown from wrapped spans or treat a preview as accepted history. Keep open fences, provisional calls and unfinished tables live. Replace a stable prefix with its accepted source by identity; do not concatenate both.

**Bound the work.** Resume and rebuild keep the newest 1,000 terminal rows, including the notice that points to the history viewer. Read backwards in at most 17 pages, lay out source at the target width and emit rows in order. Cap accepted source at 256 KiB, transient streams at 32 KiB and display notices at 64 KiB. These are display limits, not a retention policy for the session store. See [measurements](../../experiments/03-inline-terminal-rendering/release-reflow.md#bounded-source-preparation).

**Keep one active session.** Reuse the existing subscription and bounded page API. Capture session ID, accepted boundary, stream offset, host generation, theme and dimensions. Reconcile newer events exactly once before handing back to incremental rendering. Discard stale work on switch, fork, newer resize or host replacement. A page failure leaves the current display intact and offers retry. Preserve draft text, cursor, selection, focus, queued input and picker highlight; never persist masked input in replay data.

## Work orders

Follow the [worker and offline rules](../implementation-plan.md#who-does-what). Run 9A first. After its interface review, 9B–9D can proceed in parallel. The 9A owner integrates in 9E. Keep one writer per file.

### 9A · Verify terminal replay and freeze the contract

Own `experiments/03-inline-terminal-rendering/` and the shared event/output interfaces in `src/frontend/{core,writer}.rs`. Reproduce 80×30 → 50×30 → 80×30 and a fresh 57-column launch with the same scripted transcript. Seed shell markers **before** Mote starts, both on screen and above it. Compare ordinary clear, scrollback purge and replay in an isolated Rex tab, tmux and a conventional terminal. Record raw bytes and captures including scrollback, versions and exact commands. Use only disposable panes.

**Verified policy:** Follow Codex in inline mode. Clear the visible pane and purge saved rows (`CSI 2 J`, `CSI 3 J`) immediately before replay. Document that prior shell output may disappear. Do not capture shell output, infer pane ownership or introduce a separate launch mode. The shell’s command history and saved Mote sessions are unaffected. Test terminals that ignore purge: if replay duplicates the transcript, limit those terminals to visible redraw and report the limitation. A successful write alone does not prove the terminal cleared saved rows.

Define one replacement operation distinct from appending a commit, plus a fake sink that tracks the resulting screen and saved rows. Agree on the source boundary, replay budget and stale-work checks. Gate: reproduce the failure, confirm the replay policy against the captures and keep existing geometry and spinner tests green.

The [sequence probe](../../experiments/03-inline-terminal-rendering/replay_probe.py) seeded 36 shell markers and 36 transcript markers. After 80×30 → 50×30 → 80×30, visible clear alone left 61 transcript markers in Rex, 108 in tmux and 50 in WezTerm. With purge, each capture after replay contained all 36 transcript markers once, in order, and no shell markers. A fresh 57-column launch retained both sets. Run `python3 -B experiments/03-inline-terminal-rendering/replay_probe.py run --terminals rex,tmux,wezterm --output /tmp/mote-sequences` on the [probe environment](../../experiments/03-inline-terminal-rendering/release-reflow.md).

### 9B · Retain and lay out transcript source

Own `src/frontend/core.rs`, `src/frontend/render/`, `src/frontend/tool_presentation.rs` and source fixtures. Reuse message, Markdown and tool renderers with the target width and current `mote.ui` hooks. Keep original IDs, call/result pairing and nested group order. Rerun only presentation logic on recorded data, never execution or lifecycle callbacks. Use bounded history reads to fill an underfull tail after widening.

**Gate:** Compare a rebuilt transcript with a fresh render at the same width. Include CJK, emoji, tabs, long links, fenced code, a widening table, diffs, a grouped read/edit and an interrupted retry. Test cap boundaries, oversized records, missing pages and a held page across a session switch. Count model, tool, save and setup calls.

### 9C · Replace terminal output safely

Own `src/frontend/writer.rs` and `tests/terminal_geometry.rs`. Implement the 9A policy. Prepare all rows before clearing; replace pending old-width writes rather than appending replay beside them. Use synchronized output where supported. Reset the viewport, cursor tracking, row accounting and diff buffer together. Repaint the live region directly below the transcript. Restore terminal modes on exit or write error; do not issue a blocking cursor query.

**Gate:** In the VT fixture check both screen and saved lines. Every retained marker occurs once and in order after repeated shrink/grow, including height-only changes. Record whether each terminal clears pre-launch shell markers; never replay them as Mote entries. Cover failed writes, unsupported clears, an empty transcript and returning from the viewer. Count replay writes separately from ordinary commits.

### 9D · Schedule redraws and refresh UI state

Own `src/frontend/{loop,ui,theme,clock}.rs` and scheduler fixtures. Use the existing clock and host identity. Invalidate width-dependent caches, resolve fresh hooks after reload and coalesce overlapping requests. Keep input responsive while a read is held. Do not run retired VM callbacks, reopen a provider, trigger discovery or execute `/reload` twice. Avoid a redraw loop when a widget requests refresh.

**Gate:** Advance a manual clock through a resize burst and assert one replacement at the final size. Race it with streaming, acceptance, retry, cancellation, overflow, a successful and failed reload, theme preview/confirm/cancel and viewer exit. Verify the latest event appears once, the draft survives and spinner ticks visit zero committed entries.

### 9E · Integrate and verify

After handoff, own cross-file integration, `tests/terminal_reflow.rs`, terminal probes and the exit report. Change a real temporary Lua 5.4 plugin’s message and tool hooks, run `/reload`, and verify past and future rows use the new hooks. Confirm an unchanged session log and no extra model or tool calls. Repeat with a broken hook: only that surface falls back, with an attributed diagnostic.

Run `cargo fmt --check`, `cargo check --locked --all-targets`, `cargo test --locked --test ui terminal_reflow::`, `cargo test --locked` and `cargo build --locked --release`. Run tests offline per [0080](../decisions/0080-offline-model-tests.md). Extend the [tmux probe](../../experiments/03-inline-terminal-rendering/appearance_probe.py) and repeat the 9A terminal matrix on the release binary. Verify the actual scrollback, not just the last frame.

Compare 10 and 10,000 scripted entries before and after. Record first editable frame, key echo during resize, time from final resize to stable output, replay count, rendered rows, bytes, reads and peak retained source. Separate debounce time from rendering time. Report missed targets, unsupported terminals and all unrun checks. No live provider or account is required.

## Exit evidence

The offline suite passed, including `terminal_reflow`, `reflow_source`, `reflow_scheduler` and `terminal_geometry`. A real plugin reload changed old and new rows without another model request, another edit or a byte change to the session log. A failed page left the current display intact for retry. Formatting, all-target checks and the locked release build passed.

The [release measurements](../../experiments/03-inline-terminal-rendering/release-reflow.md#release-results) cover 20 simultaneous keystroke/resize tests and 18 native scrollback captures. Rex, tmux and WezTerm preserved the draft and every retained marker once at 50, 57 and 80 columns. A 10,000-entry session settled within 104 ms of resize, including the 75 ms debounce, but missed the 50 ms first-editable target on all five launches.

`TERM=dumb` uses visible-only redraw. Other terminals that silently ignore scrollback purge may retain stale rows. The matrix did not cover Windows or other emulators. The opt-in provider startup and interactive preview tests were not part of this gate; all model responses were scripted.

## Codex reuse

Inspected `openai/codex` at `16dc7ef1e1e334790a685683969d64c4190d66e7` on 2026-12-23 by reading the local checkout, not by running Codex. Start with the [75 ms scheduler](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/transcript_reflow.rs), [source replay and tail budgeting](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/app/resize_reflow.rs), [terminal caps](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/terminal_capabilities/resize_reflow_cap.rs) and [tests](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/app/resize_reflow_tests.rs). Adapt compatible logic and tests with pinned attribution, modification notes and [notices](../../third_party/codex/NOTICE).

Codex’s [inline replay](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/tui.rs#L1524-L1536) uses a [terminal-wide clear](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/custom_terminal.rs#L688-L695). Verify that sequence against the 9A terminal matrix. Mote also needs Lua 5.4 host invalidation and paged session history. This phase does not introduce a full-screen chat mode, new storage schema or plugin replay API.
