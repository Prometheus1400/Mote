# Phase 3 · Terminal and turn controls

**Complete · 2026-12-21 · 275 offline tests passed, including 21 in `terminal_controls`** · [Delivery order](../implementation-plan.md#3-run-the-same-session-from-the-terminal) · [First-turn foundation](first-turn.md)

Connect the tested session to a terminal while keeping headless and interactive clients on the same commands and history. Tests use an injected scripted model, fixture store and captured terminal I/O. No automated test uses real credentials or makes a real model request.

Use DeepSeek V4.1 Flash 1214 (`opencode-go/deepseek-v4.1-flash`) with `high` reasoning effort for every worker.

Astra 6.3 reviews 3A after the [phase 2](extensions-and-storage.md) tests pass. Workers can implement 3B and 3C in parallel against that baseline. An integration worker connects both clients in 3D.

## 3A · Capture state and subscribe in one operation

The setup worker owns the manifests, module declarations, `src/contracts.rs` and initial changes to `src/session.rs`. Extend the phase 1 inbox. Capture state and register the receiver while handling one command, before awaiting any history reads. Expose these operations.

```text
attach() -> {session, turn, phase, through, pending, partial_reply, calls, receiver}
page(session, through, cursor, limit) -> {entries, next_cursor}
invoke(command, arguments) -> handled | missing_args | unavailable
```

Use [the handoff contract](../design/frontend.md#what-crosses-the-boundary). Include parent IDs and settled child outcomes in active calls. Coalesce disposable progress and signal overflow if the receiver falls behind. Hold a history read, finish an edit, then release the read. Verify the accepted result appears exactly once across snapshot and subscription.

## 3B · Turn control and commands

After setup hands off `src/session.rs`, the session worker also owns `src/commands.rs` and `src/agent_loop.rs`. Resolve built-in and plugin handlers in the shared registry. Separate literal prompt submission from command invocation. Dispatch `/fork`, `/compact` and `/reload` to their owners. The terminal can collect missing arguments. Headless callers supply them directly.

Use [the session replies](../design/session-runtime-and-agent-loop.md#frontend-to-session). During execution, hold steering until the batch ends and keep follow-ups in memory. During preparation, queue a correction for the following boundary. On cancel, stop dispatch, signal pending operations, retain real results and give unfinished work the short grace period. Pair each skipped or uncertain call with a single outcome. Confirm the save before publishing interruption. Pause follow-ups. Ignore cancellation once final saving starts.

Use held operations to test cancellation between two edits and during the second edit. Distinguish skipped from unknown. A failed save stops dispatch and exits cleanly. Verify no premature next turn or duplicate late results.

## 3C · Terminal client

The frontend worker owns `src/terminal.rs`, `src/frontend/` and `tests/support/terminal.rs`. Use a fixture clock, input queue and capturing writer. Render the draft, partial assistant response, status and provisional calls in the live area. Print stable blocks once. Mark interrupted printed output and discard unfinished previews. Keep committed rows outside resize redraws.

The separate viewer requests pages through its captured position. Check viewer, session and history boundary before displaying each reply. Keep the current page on read failure and allow retry. On overflow reacquire the snapshot and receiver together, resuming after the last printed entry ID for that session. Print a boundary on session switches.

## 3D · Connect the clients

The integration worker owns `src/main.rs`, `src/headless.rs` and `tests/terminal_controls.rs`. Both clients share the session and registry. Inject scripted dependencies before startup. Run `cargo test --locked --test terminal_controls` with no TTY. Compare both clients’ histories and terminal outcomes, including the phase 2 replacements. Cover save failure exit, interrupted resume without replay, overflow, resize and stale pages.

## Exit evidence

The [offline acceptance tests](../../tests/terminal_controls/acceptance.rs) compare terminal and headless history, outcomes and closure for the README edit with native defaults and each of the three Lua 5.4 replacements. They also exercise interrupted resume, failed saves, overflow, stale pages and resize.

On 2026-12-21, with the Phase 3 worktree based on `3815112`, three manual spinner ticks increased live writes from 45 to 48. Committed output stayed at five writes and seven lines. Reproduce with `cargo test --locked --test terminal_controls terminal_interrupt_resumes -- --nocapture`.

### First editable frame

The [PTY probe](../../experiments/03-inline-terminal-rendering/first_frame.py) times process launch to the composer marker, then types `Z` and checks the redraw. Each launch uses a fresh home and working directory, an empty session and the offline scripted model. This measures bytes at the PTY, not desktop paint time.

```sh
cargo build --release --locked --bin mote
for i in 1 2 3 4 5; do
  python3 experiments/03-inline-terminal-rendering/first_frame.py "$PWD/target/release/mote" --interactive
done
```

Apple M3, macOS 27.2.1 arm64, Rust 1.97.0-nightly (`d7f14d3d8`), Python 3.15.2, 100×30 PTY under Rex (`xterm-256color`), no tmux. Times in launch order: **169.5, 12.8, 11.2, 9.1, 10.6 ms**. All five echoed input in another 0.1 ms and exited cleanly. The first launch after the release build missed the 50 ms target. These runs do not establish startup performance with long histories or user plugins.
