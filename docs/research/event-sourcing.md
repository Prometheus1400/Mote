# Which state should Mote rebuild on resume?

**Extension history entries accepted · Separate mutable storage open · 2026-12-16**

[Decision 0004](../decisions/0004-extension-history-entries.md) lets extensions append their own namespaced data to the conversation. The extension chooses how to represent its state. The context manager decides what reaches the model.

## What a fork inherits

Take the [README edit](session-and-context.md#worked-example--resume-and-fork-after-an-edit). The checklist extension saves its whole list twice.

```text
Parent   100 □ Fix typo → 101 Read result → 102 Edit request → 103 Success → 104 ✓ Fix typo
                                  │
Child                             └─ /fork here
```

When the child reopens, the latest checklist it can read is entry 100. The parent can read 104. Saving only the current list would have lost the earlier version.

## What event sourcing would change

[Decision 0003](../decisions/0003-linear-history-and-forks.md) settles the order of entries and which entries a fork inherits. With [event sourcing](references/state-recovery.md#background), the changes themselves are the source of truth. An extension can rebuild a lost checklist by applying “added task” and “completed task” in order. It must keep interpreting those events correctly as the extension evolves.

We can also append the **whole list** each time it changes, as in [Pi’s todo example](references/state-recovery.md#pi-cli--save-a-complete-value-in-history). Read the last saved list at or before the requested position. This costs more space for large lists but saves the extension from having to understand every past operation.

## Do extensions also need a mutable session store?

Imagine widening the checklist panel after entry 104. Should the child use that width when you fork at 101?

| Where the extension saves the width | What the child sees |
| --- | --- |
| In history | The last width recorded through 101. |
| In user preferences | The same width across sessions, including unrelated ones. |
| In a separate mutable session value | The parent’s latest width if copied once, or a default if reset. |

The third option would let each session keep its own current value without recording every change in history. It also requires a rule for copying or resetting each value. [Pi Durable](references/state-recovery.md#pi-durable--choose-what-a-fork-inherits) supports both. The [follow-up investigation](mutable-session-state.md) compares pending input, drafts and other concrete examples.

## Proposed responsibilities

- **Session runtime** identifies the session and position to restore. It reads recorded messages, calls and outcomes without issuing model requests, running tools or firing the original action hooks again.
- **Session store** returns entries through that position, including namespaced extension data. The same backend can store both.
- **Extension** interprets its own records. It can save complete lists or replay smaller changes. If a crash leaves 103 without 104, the edit succeeded but the last saved checklist still has an open task.
- **Context manager** can load a checkpoint through 100 and apply 101 for the child. Check that the checkpoint covers the same entries and uses a compatible format. A checkpoint through 103 includes the edit and is invalid.
- **Frontend** redraws from saved content. Spinner ticks and intermediate text updates can expire.

One way to tell a checkpoint from a required record is to ask what happens if we delete it. Losing a cache may make the next load slower. Losing the only copy of a model-generated summary means we cannot recover its exact wording. [Codex](references/state-recovery.md#codex--restore-model-input-independently) saves compaction results for later use.

## What if the file changed before Mote crashed?

If Mote saved 102 and wrote the file but never saved 103, **the outcome is unknown**. Reopening the conversation should leave the file alone. A later turn can inspect it before deciding whether to retry. [Pi Durable’s interrupted tool test](references/state-recovery.md#pi-durable--choose-what-a-fork-inherits) illustrates why retry policy belongs to execution.

[Experiment 02](../../experiments/README.md#02-replaceable-services) would compare recovery with and without checkpoints and count external calls. It remains unrun.
