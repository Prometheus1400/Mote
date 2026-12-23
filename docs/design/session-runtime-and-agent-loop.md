# Session runtime and agent loop

**Component draft for review · 2026-12-20** · [Engineering overview](../engineering-spec.md) · [Rust experiment](../../experiments/05-session-loop/README.md)

> The agent has just answered. You send “also explain the change” before the terminal finishes drawing. Does the agent keep going?

[Decision 0007](../decisions/0007-session-turn-ownership.md) gives the session the final say. The loop runs steps and proposes completion. The proposed cutoff is when the session handles that proposal. If the session accepted your correction first, the same turn continues. If the session already decided to finish, the frontend gets the undelivered text back, even while the last save is pending. The time of the last redraw has no bearing on either result.

[Decision 0034](../decisions/0034-session-task.md) assigns each open session one Tokio task. [Decision 0072](../decisions/0072-session-extension-lifetime.md) makes the session VM process-local and rebuilds it on session switch. The Rust types and channel details below remain illustrative.

## One prompt, three steps

“Fix the typo in README and tell me what changed.” Assume an empty history and a context manager that includes all six entries. Numbers stand for positions in accepted history. A store can represent positions differently.

| Who acts | Entries the session accepts in order | What the loop learns |
| --- | --- | --- |
| Frontend submits | 1 · User prompt | Start turn 1 with history through 1. |
| Step 1 reads | 2 · Assistant requests read #1, then 3 · Read #1 returns `recieve` | Continue through 3. The model can see the typo. |
| Step 2 edits | 4 · Assistant requests edit #2, then 5 · Edit #2 confirms the write | Continue through 5. The model can tell the user the edit succeeded. |
| Step 3 explains | 6 · Assistant says it changed `recieve` to `receive` | With no pending correction, close turn 1 once the store confirms entries through 6. |

Now queue “run the tests” as a **follow-up** during the edit. It stays [in memory](../decisions/0005-queued-follow-ups.md) while the loop finishes. Under [Decision 0075](../decisions/0075-turn-boundaries.md), after a confirmed normal completion the session accepts the follow-up as entry 7 and starts turn 2 automatically. Cancellation pauses the queue until you resume it or remove the pending work. A **steer** instead joins the current turn after the [whole tool batch](../decisions/0006-steering-after-tool-batches.md).

## What crosses the boundary

### Frontend to session

Terminal and headless clients can invoke a session command by name and arguments through the [shared registry](../decisions/0068-shared-command-registry.md). The session checks availability and routes the operation to its owner. For example, `/compact` reaches the selected context manager and [`/reload` requires an idle session](../decisions/0015-idle-only-reload.md). Neither command submits its text as a prompt.

The following operations control turns. A reply tells the caller what the session did with the request. It can arrive while the model or a tool is still busy.

| Command | Successful reply | Session responsibility |
| --- | --- | --- |
| `Submit(input)` | `Started(turn)` | When idle, assign a turn ID, accept the prompt and start one loop. Return busy during a turn so the caller chooses steer or follow-up. |
| `Steer(turn, input)` | `Queued(turn)` | Match the active turn and hold the correction for the next step. Return unmatched input to the caller. |
| `FollowUp(input)` | `QueuedForLater` | Keep the prompt separate from the active context until its own turn starts. |
| `Cancel(turn)` | `Stopping(turn)` | Signal the matching turn before final saving begins. After work settles or the grace period expires, [confirm the save](../decisions/0075-turn-boundaries.md) before publishing interruption. |

The frontend observes turn start, live progress, accepted entries and one terminal outcome. Tag observations with session and turn identity, plus step and call identity where relevant. Drawing a token or tool update never acknowledges a command or commits history.

### Loop to session

The session starts the loop with a history position, a cancellation signal and a handle bound to one turn. The handle exposes only these operations. Error types and transport are illustrative.

```rust
trait ActiveTurn {
    fn progress(&self, update: Progress);
    async fn record(&self, entry: Entry) -> Result<HistoryPosition, TurnError>;
    async fn end_step(&self, reason: StepEnd) -> Result<Next, TurnError>;
}

enum StepEnd { Tools, Workflow(Vec<Feedback>), Answer, Failed(Failure), Interrupted }
enum Next { Continue { through: HistoryPosition }, Closed }
```

1. **Prepare.** Select the model and available tools. Rust calculates the [input budget](../decisions/0078-request-budget.md). The session [collects contributions and builds guidance once](../decisions/0079-prompt-timing.md). The context manager chooses input through the supplied history position. [New steering](../decisions/0075-turn-boundaries.md) waits for the next boundary. [Retries](../decisions/0037-bounded-model-retries.md) reuse this step’s prepared input and tool definitions.
2. **Stream.** Forward live updates without waiting for a reply per token. Once the [whole response succeeds](../decisions/0036-whole-response-before-dispatch.md), record the assistant message once, including any tool call IDs. Wait for acceptance before dispatching its calls.
3. **Execute.** Send each direct call through checks in [request order](../decisions/0009-code-mode-and-sequential-calls.md). Record each outcome against its call ID, including blocked calls. On [interruption](../decisions/0075-turn-boundaries.md), preserve completed results and record which calls never started or have unknown outcomes. Use [late results](../decisions/0076-implementation-defaults.md) only for cleanup once an outcome is recorded as unknown. Parallel children of a Code Mode call stay inside that step. The model receives [one parent result](../decisions/0011-code-mode-results.md).
4. **End the step.** Report why execution would continue or stop. The session orders that report against incoming commands. The loop either prepares one new step or returns. Only the session publishes completion.

A successful `record` makes the entry readable at that position. The [context manager](../decisions/0002-separate-context-and-storage.md) chooses what to send. A position lets it fetch a range without copying the transcript after each tool.

## How the session decides

Under the accepted cutoff, the session checks pending steering and chooses whether to continue or start finishing in **one operation**. Waiting for storage happens separately.

| At the decision | Result |
| --- | --- |
| A tool batch finished, a workflow requested continuation, or steering is pending | Accept any workflow feedback and pending corrections once, after the results. Return one `Continue` through the newest entry, even when several requests coincide. |
| The assistant answered and none of those conditions apply | Capture the final history position. Once the store confirms it, return `Closed`, publish completion once and consider the next follow-up. |
| Execution failed permanently or retries ran out | Surface the failure with the accepted history intact. A rejected record stops dispatch based on that record. A failed tool can still supply a normal result for the model to handle. |
| Cancellation before final saving | Stop dispatch. [Signal outstanding work](../decisions/0018-rust-owned-cancellation.md) and allow a [short grace period](../decisions/0032-cancellation-grace-period.md). Confirm the interrupted history before reporting interruption and pause follow-ups. |
| Cancellation during final saving | Finish saving and publish the original outcome once confirmed. |
| Any history save fails | Stop dispatch, report the failure and exit cleanly. |

### Completion checks

In the [verification example](../research/continuation.md#two-extensions-one-more-step), the assistant answers “Done” after a failed test. The loop records the answer and asks the extension host for feedback before proposing closure. The session remains free to accept steering or cancellation while the checks run.

[Decision 0053](../decisions/0053-independent-completion-checks.md) lets each Lua 5.4 check return its own reason to continue or stay silent. All checks see the same answer. None can overwrite another’s feedback.

In the handoff, the loop reports the reasons together in one `Workflow` result, or `Answer` if there are none. The session records accepted feedback with its sources and includes any pending steering in the same continuation. The bundled context manager presents that feedback to the model. The answer already in history stays intact.

[Decision 0054](../decisions/0054-extension-stopping-rules.md) lets each check decide when to stop. The checklist may go silent after the regression test is added while the test extension requests another fix. Mote puts no cap on those extra steps. Each step still has [bounded model retries](../decisions/0037-bounded-model-retries.md), and cancellation takes priority throughout.

[Decision 0055](../decisions/0055-completion-check-errors.md) requires the host to report a thrown error with the extension’s name so the frontend can show it to the user. If the test extension cannot parse its report and the checklist requests a regression test, the loop keeps the checklist’s reason. If the checklist stays silent and no steering is pending, the session can finish normally with the error visible.

A lifecycle listener sees the outcome after closure and cannot reopen the turn.

## What completion guarantees

[Decision 0035](../decisions/0035-confirm-save-before-completion.md) lets execution run ahead of storage. In the README example, the session tracks two positions for the same session.

| Accepted through | Store confirmed through | What the session can do |
| --- | --- | --- |
| 5 · Edit result | 4 · Edit request | Let step 3 read the successful edit. |
| 6 · Explanation | 5 · Edit result | Show the explanation and hold normal completion. The queued follow-up stays in memory. |
| 6 · Explanation | 6 · Explanation | Publish completion and start the follow-up. |

The store confirms a continuous range through a position. It can cover several entries in one reply. Each backend defines what a confirmed save guarantees on restart. A failed save leaves workspace effects in place. On [reopen](../decisions/0074-session-storage.md), the runtime records an unknown outcome for any unmatched saved top-level call before preparing another request.

## How the session task runs

One Tokio task owns the active session across turns. On [switch or fork](../decisions/0072-session-extension-lifetime.md), retire the old session’s live state and rebuild the VM and registrations. Late reports from the previous session cannot affect the new one. The frontend sends commands and the loop sends reports to the same inbox. While the loop waits on a tool, the task can still accept steering or signal cancellation. No dedicated OS thread is required.

Keep the decision to continue or close short. If a save needs confirmation, send the write to the store and let the task handle its reply as another message. The session can keep responding to commands while the write is in flight.

The [Rust experiment](../../experiments/05-session-loop/README.md) uses a bounded inbox and a separate reply channel per request. All five scripted tests passed, including a held save with a queued follow-up. They do not validate Decisions 0072–0076. Channel capacity and the behavior of a full inbox remain implementation questions.

## What still needs proof

- With a scripted provider, capture the actual next request after two edits and a correction. Verify the call IDs, both results and one correction in order. Interrupt a separate response after the first full call and verify no tools start.
- With a persistent backend, exit immediately after normal completion. Reopen the session and verify the edit result and explanation are available without rerunning the edit.
- Have two checks return independent reasons in both registration orders while one user correction arrives. Expect one next request containing all three contributions once with the bundled context manager.
- Make one check throw before and after another requests more work. Verify the user sees the extension name and error and the next request carries the other check’s reason once. With no other reason or steering, verify normal completion without another model call.
- Delay the final save and cancel. Verify that normal completion waits for confirmation. Fail a save and verify that the process exits without starting queued work.
- Cancel while a workflow callback waits. Verify no new dispatch, one interrupted outcome and no late result attributed to the next turn.

[Pi and Codex source notes](../research/references/turn-control.md#input-and-step-handoff) preserve the precedents behind these accepted rules.
