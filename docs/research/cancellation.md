# When can the next turn start after cancellation?

**Investigation · 2026-12-17 · Short grace period accepted** · [Pi and Codex source trace](references/turn-control.md#cancellation-and-readiness) · [Offline Pi check](../../experiments/02-replaceable-services/cancellation.md)

You ask Mote to fix README and CHANGELOG. You cancel during the README write, then type “Check what changed.” The frontend can accept typing immediately. **When may the session start the new request?** If the check runs too early, it can read the old README just before the cancelled write lands.

## What is already decided

The [session runtime](../decisions/0007-session-turn-ownership.md) decides when the turn closes. [Rust stops new dispatch](../decisions/0018-rust-owned-cancellation.md), including the waiting CHANGELOG edit, and signals work already running. Suspended Luau callbacks receive cancellation errors. They can clean up, but a late result cannot resume a callback twice. This also covers [Code Mode children](../decisions/0011-code-mode-results.md).

[Decision 0032](../decisions/0032-cancellation-grace-period.md) limits the wait for tracked work. Once it settles or the deadline passes, [confirm the history save](../decisions/0075-turn-boundaries.md) before reporting interruption and accepting another turn. Rust continues cleanup.

## What the references tell us

In [two offline Pi runs](../../experiments/02-replaceable-services/cancellation.md), cancellation during a read left the typo in place. Cancellation after the editor handed off the write let the fix land. Both returned the same abort error. Both rejected a second direct prompt until the held operation finished. Pi’s [interactive editor](references/turn-control.md#pi-separates-the-editor-from-the-active-run) can still restore queued text immediately.

[Codex](references/turn-control.md#codex-bounds-one-part-of-shutdown) gives the task a brief opportunity to finish before aborting its handle. Cleanup can take longer and external effects may outlive the task. Neither reference supplies a universal time after which the workspace is safe to assume unchanged.

## Three possible policies

| Policy | If the write finishes promptly | If the tool stops responding |
| --- | --- | --- |
| A. Wait for tracked work | The next turn waits for the write to settle. | A stuck tool can hold the session indefinitely. |
| **B. Short grace period (accepted)** | Finish recording outcomes as soon as tracked work settles. | At the deadline, report any unresolved outcomes as unknown. A late write can overlap the next turn. |
| C. Close immediately | The next request may race even an ordinary write. | A stuck tool cannot delay turn closure, but the session must still track cleanup. |

The [experiment plan](../../experiments/README.md#02-replaceable-services) leaves the duration for validation. The deadline limits the wait for results. A late write may still land. Recording late evidence, handling queued input and coordinating cleanup with reload can wait for detailed design.
