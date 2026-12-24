# Who decides what the model sees next?

**Separate contracts accepted · History access under discussion · Updated 2026-12-18**

Imagine a long session where the model reads README.md and then edits it. The next request needs to account for the edit. **Does Mote have to assemble the entire conversation before asking a context extension what it needs?**

**[Decision 0002](../decisions/0002-separate-context-and-storage.md)** gives the context manager control over what to read through a separate history access contract. A simple implementation can read the active conversation. An incremental strategy can reuse earlier work.

The [component draft](../design/context-and-session-store.md) applies this split to a warm request, a cold resume and an earlier fork. [The follow-up source trace](references/context-reuse.md) covers all four reference approaches.

[Decision 0043](../decisions/0043-bundled-context-summaries.md) puts bundled summaries in history while leaving replacement managers free to keep their own state and use other strategies.

[Decision 0044](../decisions/0044-bundled-compaction.md) gives the bundled Luau manager automatic compaction and `/compact`. Both preserve recent messages verbatim.

## What the references teach us

| Reference | How it prepares context | Consequence for Mote |
| --- | --- | --- |
| [Pi standard CLI](references/history-and-context.md#pi-standard-cli--a-tree-of-entries) | Builds messages from the active branch before the context extension runs. Compaction changes which messages survive. | A hook that replaces the final messages still pays the earlier preparation cost. |
| [Pi Durable](references/history-and-context.md#pi-durable--committed-records-and-reusable-context) | This experimental harness can reuse a saved range in memory and read only new entries. Edits or compaction can invalidate prior work. | Give context implementations a way to identify what changed and when to rebuild. |
| [Codex](references/history-and-context.md#codex--stored-history-and-a-separate-resume-path) | Paginated storage can restore model context from a usable checkpoint and later records. Missing or incomplete checkpoints can require full replay. | Loading enough to continue and browsing old transcript pages are separate operations. |
| [Bili](references/context-reuse.md#bili--restore-details-from-a-summarized-range) | Summarizes ranges and can restore details on demand. | Expose stable references and bounded reads so a strategy can retrieve the original entries. |

These observations identify where each implementation does work. The performance impact remains unmeasured.

## Three ways to connect the components

| Design | What the context extension receives | Tradeoff |
| --- | --- | --- |
| Prepared messages | A ready-to-use list that it can filter, replace or summarize. | Easiest to author. Mote chooses what to load before the extension gets control. |
| **History access (selected)** | A way to read selected entries or changes. | Storage and context can be swapped independently. Mote must define ordering, visibility and recovery. |
| Combined backend | One implementation stores history and supplies model context. | It can optimize both operations together. If the backend is the only owner of the history, switching context strategies may require migrating that history. |

The middle option can still offer a prepared list on demand. One extension could also implement both contracts and share its own data internally.

## Proposed contracts

| Component | What it owns | What it owes its callers |
| --- | --- | --- |
| Session runtime | Active session and the order in which it accepts results | Identify exactly which history the next model request may use. Distinguish an accepted result from one confirmed saved. |
| Session store | Saved entries, fork lineage, indexes and retrieval | Return the requested range of session history. Distinguish confirmed writes, failures and unknown outcomes. Preserve earlier entries after context compaction. |
| Context manager | Selection, summaries and any cached or external representation | Prepare model input for the requested position. Rebuild or report a failure if its saved state is stale or includes entries outside this session’s history. |
| Agent loop | Execution of the current step | Report the tool outcome and request fresh context before continuing. Leave file formats and external synchronization to the other components. |

## Worked example — resume and fork after an edit

Suppose a context manager has processed the first 100 entries. Entry 101 is a read result. Entries 102 and 103 are the edit request and its successful result. These numbers illustrate order within one session.

| Action | History available to the request | What the context manager can do |
| --- | --- | --- |
| Continue after the edit | Parent session through 103 | Reuse state through 100 and process 101–103. The next request can account for the completed edit. |
| Compact and reopen | Same session, with a valid saved summary through 100 | Restore the summary and apply newer entries. Older messages remain available for browsing. |
| Fork at 101 | Child inherits history through the read | Reuse compatible state through 100 and apply 101. State already containing the edit would leak future information into the fork. |

Forking the conversation does **not** rewind the workspace. A child that only knows about the read may still find the edited file on disk. Likewise, if the process dies after writing the file but before saving 103, the next turn should verify the file before retrying.

## When should a turn count as complete?

**[Decision 0035](../decisions/0035-confirm-save-before-completion.md) · Wait at normal turn close.** Suppose the store has confirmed entries through 102. The editor changes README, the session accepts the result at 103 and the model explains the change at 104. The store is still saving 103 and 104.

The [session task](../decisions/0034-session-task.md) can track two positions. Context can read **through 104** in the live session. A new process can only count on recovery **through 102** under this backend’s guarantees. The session could keep pending entries available alongside saved history so context can fetch just the range it needs.

| Policy | While the store is slow | If Mote exits just after reporting completion |
| --- | --- | --- |
| A · Wait at turn close | Show the answer immediately. Finish the turn once the store confirms history through 104. | The store has acknowledged the edit result and explanation under its recovery contract. |
| B · Finish before confirmation | Show the answer and finish the turn immediately. Surface save status and any later failure separately. | Resume may lack the edit result and explanation even though README changed. |

**A accepted.** Start saving during the turn. Allow the model to use accepted results immediately. Wait only for outstanding saves at normal completion. A slow store can delay the next queued turn. A save failure precludes normal completion. The workspace edit still stands. How to present the save failure remains open.

The store defines what its acknowledgement guarantees. This choice concerns the timing of normal completion. It leaves the file format, physical flush policy and [cancellation deadline](../decisions/0032-cancellation-grace-period.md) separate.

## Scope of the contract

If the required store or context manager is missing, [Mote refuses to open the affected session](../decisions/0016-extension-load-failures.md) and names the missing component. This makes no promise of a second copy, offline browsing or migration to another backend.

[Decision 0003](../decisions/0003-linear-history-and-forks.md) gives each session one ordered history. For example, a simple strategy might request recent messages up to entry 103. An incremental strategy might ask only for changes since 100. Both need to respect the same fork boundary.

## How to test the proposal

The broader [replaceable-services experiment](../../experiments/README.md#02-replaceable-services) remains unrun. Storage measurements are available separately in the [session-resume report](../../experiments/06-session-resume/README.md) and [interactive startup/resume report](../../experiments/06-session-resume/interactive/README.md); they do not replace measurements of context preparation or external calls.

The [session experiment](../../experiments/05-session-loop/README.md) checks acknowledgement ordering in memory. Verify what survives a restart when implementing the first persistent backend.
