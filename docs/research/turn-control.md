# Who decides what happens next in a turn?

**Steering timing, turn ownership and cancellation ownership accepted · Delivery details open · Updated 2026-12-18**

You ask Mote to fix a typo in README.md and CHANGELOG.md. The model requests both edits in one response. While the README edit is running, you say **“Only change README.”** The second edit is waiting to start.

[Decision 0006](../decisions/0006-steering-after-tool-batches.md) means both edits can run. The model sees the correction with the tool results. [Decision 0007](../decisions/0007-session-turn-ownership.md) gives the session responsibility for checking pending input before declaring the turn complete.

## Three ways to intervene

| User action | Intent | Effect |
| --- | --- | --- |
| Steer — “Only change README.” | Change the current task. | Finish the current batch and give the correction to the next model request in this turn. |
| Follow up — “Run tests afterward.” | Add another task. | Wait until the current turn finishes normally, then start a new turn. [Queued follow-ups expire on exit](../decisions/0005-queued-follow-ups.md). |
| Cancel | Stop this task. | [Rust stops dispatch and signals active work](../decisions/0018-rust-owned-cancellation.md). An edit may already be on disk. Report what completed or remains uncertain. |

### When should steering take effect?

| Policy | What happens to CHANGELOG.md? | Tradeoff |
| --- | --- | --- |
| **Finish the batch (accepted)** | The edit runs. The model sees your correction after both results. | Simple ordering, as in [Pi’s sequential tool test](references/turn-control.md#pi-cli-and-agent-loop). The correction can arrive too late. |
| Skip calls still waiting | If Mote receives the correction before dispatch, it records the second call as skipped. The model can request it again if appropriate. | Avoids a preventable edit. Even a harmless correction like “be concise” can cause extra work. |

Steering timing is built in. An extension could independently block a tool under its normal policy. The frontend should distinguish a queued correction from one the model has received.

## Who owns the turn?

Both [architectures compared](system-architecture.md#how-much-of-the-session-can-the-loop-access) can deliver steering after the batch. The deciding factor was how much of the session the loop needs to access.

- **B · Session-aware loop.** The loop can call the session directly to check for corrections, record results and test whether the turn can finish. This is easy to extend, but each new session feature becomes available inside the loop.
- **C · Explicit contracts (accepted).** Give the loop only the operations needed for this turn. The session still implements them. This makes timing guarantees visible and keeps unrelated session operations out of the loop. It costs a few explicit handoffs.

The session and loop coordinate at three points in a turn.

1. **Start.** The session assigns a turn ID and accepts steering or cancellation for that turn. The loop runs each model request and the tools it requests.
2. **Continue.** The loop checks for cancellation before dispatch and reports each tool outcome to the session. After the batch, the session makes the results and pending steering available to the context manager for the next request. The backend controls physical flush timing.
3. **Finish.** The loop proposes an outcome. The session checks for pending input and decides whether to close the turn. [Normal completion waits for the final save](../decisions/0035-confirm-save-before-completion.md). One proposed policy would keep the turn open for an accepted correction and return late steering to the client as undelivered. The exact cutoff remains open.

[Decision 0034](../decisions/0034-session-task.md) orders steering and closure in [one task per open session](../design/session-runtime-and-agent-loop.md#how-the-session-task-runs). The [Rust experiment](../../experiments/05-session-loop/README.md) exercised both sides of the cutoff. A short lock can enforce the same ordering. See the [Codex and Pi comparison](references/turn-control.md#input-and-step-handoff).

## Where extensions participate

A workflow extension could block a tool **before dispatch** or request another step **before normal completion**. The loop waits for those decisions. A lifecycle listener learns that a turn **has finished** and can update the UI. It cannot reopen the turn.

[Decision 0053](../decisions/0053-independent-completion-checks.md) combines independent reasons to continue. The [proposed handoff](../design/session-runtime-and-agent-loop.md#completion-checks) delivers them alongside a pending user correction. The session authorizes one continuation. Cancellation takes priority over both. What to do with queued follow-ups after cancellation remains open.

[Decision 0032](../decisions/0032-cancellation-grace-period.md) gives outstanding work a short grace period. The session records unresolved outcomes and [confirms the history save](../decisions/0075-turn-boundaries.md) before publishing interruption. Queued follow-ups stay paused. See the [comparison and Pi checks](cancellation.md).
