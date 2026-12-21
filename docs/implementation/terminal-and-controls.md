# Phase 3 · Terminal and turn controls

**Proposed worker plan · 2026-12-21 · Unrun** · [Delivery order](../implementation-plan.md#3-run-the-same-session-from-the-terminal) · [First-turn foundation](first-turn.md)

Connect the tested session to a terminal while keeping headless and interactive clients on the same commands and history. Tests use an injected scripted model, fixture store and captured terminal I/O. No automated test uses real credentials or makes a real model request.

Astra 6.3 reviews 3A after the [phase 2](extensions-and-storage.md) tests pass. DeepSeek V4.1 Flash 1214 high workers can implement 3B and 3C in parallel against that baseline. A DeepSeek V4.1 Flash 1214 high integration worker connects both clients in 3D.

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

Advance when clients agree on history, outcomes and closure. Record revision, test result and a render trace showing spinner progress redraws no committed rows. Measure first editable frame separately and report terminal/multiplexer. Automated tests remain offline.
