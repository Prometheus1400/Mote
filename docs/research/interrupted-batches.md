# What does the next request see after cancellation?

**Investigation · Contract settled by Decisions 0074–0076 · Updated 2026-12-20** · [Pi trace](references/pi-interrupted-batches.md) · [Codex trace](references/codex-interrupted-batches.md)

The model requests edits to README and CHANGELOG in one successful response. Mote records that assistant message, then runs the calls [sequentially](../decisions/0009-code-mode-and-sequential-calls.md). README succeeds. You cancel before CHANGELOG starts and then ask, “What changed?”

[Decision 0075](../decisions/0075-turn-boundaries.md) requires a confirmed save before publishing interruption or starting another turn. Hold queued follow-ups until explicit resume or removal. [Decision 0074](../decisions/0074-session-storage.md) covers missing results on reopen. After recording an unknown outcome, use [late results](../decisions/0076-implementation-defaults.md) only for cleanup.

## What the references do

Both references preserve evidence of completed work and give the model a result for a cancelled call.

| Reference | Recorded for the interrupted batch | Next model input |
| --- | --- | --- |
| Pi | The assistant containing both calls, README’s real result and a CHANGELOG error result reading `Operation aborted`. A later aborted assistant message is omitted during conversion. | Both calls and both results, followed by the new prompt. Ordinary cancellation does not apply Pi’s separate recovery omission. |
| Codex | Individual call items and outputs. Completed work keeps its real output; unfinished work receives a cancellation output. Codex also records a `<turn_aborted>` marker. | The recorded calls and outputs, the interruption marker and the new prompt. Missing outputs can also be repaired during prompt projection. |

Neither result stream proves the current contents of the workspace. An edit can report cancellation after its write landed. A later turn must inspect the file if that distinction matters.

## Compare the simple options (historical rationale)

| Option | Benefits | Cost |
| --- | --- | --- |
| Omit the interrupted assistant attempt and all its results from model input | The next request contains no cancelled plan. | Hides README’s success from the model and needs a separate context-omission rule. The model cannot answer “What changed?” from the conversation. |
| **Keep every call and record one result per call (recommended)** | Preserves the successful edit, explains the skipped edit and satisfies provider call/result pairing. Ordinary history handles resume and fork. | Mote creates a synthetic result for a call that never started. |
| Keep the calls but synthesize missing results only while preparing model input | Avoids storing generated cancellation outcomes. | Makes every context strategy responsible for repair and gives resume and fork more behavior to reproduce. |

A separate model-visible interruption marker, as in Codex, is optional. It is not needed for this scenario because the cancellation result already says what happened.

## Settled contract

For ordinary cancellation, retain the completed assistant message and every real result already accepted. For each requested call that did not produce a result, append one ordinary tool result with the original call ID and explicit cancellation content. Persist that result like any other.

With the bundled context manager, the next request includes the following entries.

1. The assistant message requesting both edits.
2. README’s successful result, including its normal tool details.
3. CHANGELOG’s synthetic result: `Cancelled by user before execution; this call made no changes.`
4. The new user prompt, “What changed?”

Mote does not start another model request merely to finish the cancelled turn, so there is no extra aborted assistant message. The session still publishes its interrupted outcome to the frontend.

If cancellation catches a call already running, its result must not claim that no changes occurred. When the outcome remains unresolved at the deadline, record that it was cancelled with an unknown outcome and may have external effects. The next model can inspect the workspace. Cancellation never rolls back a write.

Resume and fork after the interrupted turn inherit these ordinary entries through the selected [history boundary](../decisions/0003-linear-history-and-forks.md). They rerun no tools and need no special cancellation projection. If a save fails, Mote reports the failure and exits. On reopen the session records an unknown outcome for each saved call missing a result.

## Validation

Add one scripted sequential-tool check: complete README, cancel before CHANGELOG, then capture the request for “What changed?”. Assert both original calls, the real README result and the synthetic CHANGELOG result exactly once. Reopen and fork after the interruption and assert the same projection without another tool invocation. Repeat with a held README write to verify that its result says unknown rather than no changes.

The storage and turn-boundary decisions above govern persistence and cancellation. The exact validation plan remains implementation work.
