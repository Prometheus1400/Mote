# Context manager and session store

**Component draft for review · 2026-12-20** · [Engineering overview](../engineering-spec.md) · [Source comparison](../research/references/context-reuse.md)

> You spend an afternoon debugging, compact the conversation and come back tomorrow. Can Mote pick up the work without reading every message? Can you still fork from before the fix?

The [session store](../decisions/0002-separate-context-and-storage.md) preserves the ordered record. The context manager chooses what the next model request needs. A summary can shorten the next request while the original read, edit and explanation remain available for inspection and forks.

[Only the selected store](../decisions/0074-session-storage.md) lists and opens sessions. Mote restores the original working directory on open. A fork inherits it unless explicitly overridden.

**[Decision 0043](../decisions/0043-bundled-context-summaries.md) applies the summary storage rule only to the bundled manager.** Replacements control their own strategy and state. The entry fields, read operations, compaction thresholds and precise crash recovery guarantee remain open.

## Follow one edit

Session A already contains 96 entries. This example uses the [bundled manager](#bundled-summaries-in-history). The numbers illustrate order within a session. An implementation can use opaque positions.

| Entry in A | Accepted history | What the next request needs |
| --- | --- | --- |
| 97 | Context manager saves a summary through 96. | The summary can stand in for the earlier conversation. |
| 98–99 | User asks to fix README. Assistant requests read `r1`. | Keep the request and its call ID. |
| 100–101 | Checklist records an open task. Read `r1` returns `recieve`. | Include the result with its call. The checklist stays out unless selected. |
| 102–103 | Assistant requests edit `e1`. The tool confirms the write. | The model can now explain the change. |
| 104–105 | Checklist records completion. The assistant explains the edit. | The session waits for the store to confirm through 105 before reporting normal completion. |

**While running**, suppose the context manager already processed through 101. For the next step, it asks for changes through 103. If the store has saved only through 102, the session supplies 103 from pending history. The context manager receives two new entries once each. The provider may still need a much larger request.

**On resume**, a fresh manager can find summary 97 and read 98–105. It can rebuild without reopening README, rerunning the editor or replaying live extension callbacks. The transcript viewer can independently request a page from the morning’s conversation.

**On fork**, B inherits A through 101 inclusive. It can reuse summary 97 and the read. Suppose A later adds a summary covering the successful edit. B cannot use that summary, even if it is the newest one in a shared cache. B’s next entry can occupy position 102 without being A’s edit. [Forking leaves the workspace unchanged](../decisions/0003-linear-history-and-forks.md).

## What crosses each boundary

| Component | Receives | Returns or guarantees |
| --- | --- | --- |
| Session runtime | User input, accepted assistant messages, tool outcomes and extension entries | Assigns order, tracks accepted and confirmed positions, and supplies instructions from the [Lua 5.4 prompt builder](../decisions/0059-independent-prompt-builder.md) alongside a bounded history reader. |
| Session store | Ordered appends, range reads, open and fork requests | Confirms the saved position, returns requested records and preserves lineage. Reports failed or uncertain writes. |
| Context manager | A reader, current model, [input budget and token estimator](#how-much-fits), [current instructions](../research/instructions.md) and optional prior state | Returns [ordered references and new messages](#what-the-manager-returns) and any reusable state it owns. Chooses what to fetch, summarize or omit. |
| Agent loop and model layer | Prepared input and available tool definitions | The loop combines them. The model layer translates provider formats and preserves required metadata. |
| Frontend | Live activity and access to recorded entries | Renders or inspects history without asking the context manager to reconstruct model input. |

### Entries and reads

The proposed entry envelope carries a stable identity, position, kind and data. Include turn, step and call IDs where relevant. A completed assistant message retains its calls and provider metadata. Each tool result refers to the original call and carries [compact child records](../decisions/0038-nested-tool-visibility.md). An [extension entry](../decisions/0004-extension-history-entries.md) carries its owner and payload. Live token fragments and spinner updates need no separate history entries.

The following Rust sketch shows what a context extension could request through the host. The session binds the reader to a session and an inclusive upper bound before invoking Lua 5.4.

```rust
struct At { session: SessionId, through: Position }

trait HistoryView {
    fn at(&self) -> At;
    async fn read(&self, range: Range, limit: usize) -> Result<Page, ReadError>;
    async fn latest(&self, owner: ExtensionId, key: Key) -> Result<Option<Entry>, ReadError>;
}
```

A page contains entries and a continuation cursor. The reader can fetch a recent page, changes after a known position, or an older range by reference. All reads, including `latest`, respect the same boundary. Entries accepted while preparation runs belong to a later view. A read failure must be distinguishable from an empty range.

This lets a simple extension request the whole conversation, an incremental extension fetch two new entries, and a retrieval extension fetch selected original passages. One plugin can supply both storage and context while exposing the same contracts.

### How much fits?

Suppose the selected model has a shared 128,000-token window. If tools and request formatting cost about 8,000 tokens and Rust reserves 16,000 for output, the manager has about 104,000 for its input. If it retains 4,000 tokens of instructions, about 100,000 remain for conversation and retrieved content.

[Rust calculates that allowance](../decisions/0078-request-budget.md) and supplies a token estimator. The manager can shorten instructions, summarize history or change retrieval. Adding tools can reduce the allowance even when the conversation is unchanged. These numbers illustrate the calculation. Mote has no fixed reserve yet.

### What the manager returns

[Decision 0077](../decisions/0077-context-input.md) lets a manager mix new messages with original entries in any order. Suppose it wants to summarize the earlier debugging, retain the edit and include the assistant’s explanation. In this illustrative Lua 5.4 sketch, `summary` constructs a new message.

```lua
return {
    summary("The user asked to fix the README typo after a read found ‘recieve’."),
    history.range(102, 103),
    history.entry(105),
}
```

Rust resolves the range to the edit request and result, both carrying `e1`. It includes the explanation and leaves out the private checklist update at 104. The new message belongs to this request alone. A reader for the fork at 101 cannot resolve the later entries.

## Replacing the context manager

Mote calls the selected manager with the current instructions, history access and the request constraints. The manager can use, adapt or omit those instructions. Replacing the manager leaves the configured prompt builder in place. The host does not first build a full conversation, run bundled compaction or require a particular summary schema. [The reference comparison](../research/references/context-reuse.md) illustrates why that ordering matters.

For example, a retrieval extension can keep its own index, ignore entry 97 and fetch two original passages alongside recent messages. It can also operate on a session that has never contained a summary. The extension owns its index and must exclude material beyond the requested cutoff. A fork at 101 cannot use an index result derived from the edit at 103.

The same extension can implement storage too. Replacing context alone leaves the existing session store in place.

## Bundled summaries in history

The bundled manager appends summaries as [namespaced extension entries](../decisions/0043-bundled-context-summaries.md). The session orders and saves them like other entries. The manager interprets its payload. The store needs no special summary format.

In the example, entry 97 summarizes entries through 96. A fork at 96 inherits the original entries but no summary. A fork at 101 inherits both. The proposed payload identifies the covered history and strategy version so the manager can reject stale or incompatible summaries.

[One context operation runs at a time](../decisions/0076-implementation-defaults.md) in a session. If a user requests manual compaction during preparation or compaction, report that the manager is busy.

### Bundled compaction policy

[Decision 0044](../decisions/0044-bundled-compaction.md) gives the bundled Lua 5.4 manager two triggers. It compacts automatically as input approaches the model’s limit. Users can also run `/compact` earlier. Both paths summarize older conversation and keep recent messages verbatim. The manager can [request the summary directly](model-layer-and-loop.md#direct-requests-from-lua-54) using just the entries it selects, without starting another turn.

For example, after the explanation at 105, the user could run `/compact`. If the manager summarizes through 101, entry 106 can hold that summary. The model can use it alongside the original edit request, result and explanation. The reader can still retrieve the full text of entry 101. A fork at 101 excludes summary 106 because the summary was recorded later.

Use the supplied budget to choose a cutoff that keeps each assistant tool request with its results. The precise trigger and retention window remain open.

If preparation started with a reader through 96, saving the summary at 97 leaves that reader unchanged. The manager can use the summary it just computed for the current request. Future readers can find the saved version.

## What the bundled store should do

[Decision 0045](../decisions/0045-bundled-jsonl-store.md) selects one JSONL file per session. On cold resume, the bundled store scans that file once and keeps record locations in memory until close. It can then return summary 106 and entries 102–105 without sending the entire transcript to the context manager. A fork at 101 copies the prefix into a new file. [Possible improvements](../research/session-storage.md#when-to-revisit-storage) depend on measured costs. The following contract applies to every backend.

| Operation | Caller can rely on |
| --- | --- |
| Open a session | Return identity, working directory, lineage and confirmed position. Let the caller request history in pages. |
| Append a batch | Preserve session order and acknowledge the highest contiguous saved position. |
| Read through a position | Return only entries visible at that boundary, including inherited entries. |
| Fork at a position | Create a distinct session with the selected inclusive prefix and its own future writes. |

The session owns visibility while saves are outstanding. The store can batch writes and must state what its acknowledgement promises on restart. [Completion and interruption wait for confirmation](../decisions/0075-turn-boundaries.md). The session offers forks at [confirmed turn or complete call group boundaries](../decisions/0076-implementation-defaults.md).

If a crash leaves the request for `e1` but no result, the workspace may already have changed. Before using the reopened history, the session runtime appends and saves an unknown outcome under `e1`. It never reruns the edit. The store handles this like any other append.

An existing session may depend on its original backend. [A missing required store blocks that session](../decisions/0016-extension-load-failures.md). A store can copy a fork’s inherited entries or keep a reference and retain the data the child depends on.

## Checks for implementation

- Replace `edit` with a patch tool, then switch context managers. Verify both managers receive the same project instructions and patch guidance. Have the replacement omit the guidance and verify the tool system still supplies the patch tool’s definition.

- Trigger automatic compaction near the limit and manual compaction earlier. Verify both preserve recent exchanges verbatim, leave original history readable and invoke only the selected manager.
- Compare a warm continuation, cold resume and resume without a usable summary. Count bytes read, copied across the Lua 5.4 boundary and sent to the model separately.
- Fork at 101 after the parent has compacted past 103. Verify that the child sees the open checklist, the earlier read and no evidence of the later edit in its inherited context.
- Replace the bundled manager with one that queries an external index. Run against sessions with and without bundled summaries. Verify zero bundled compaction calls, no required full-history read and no later parent material in a fork.
- Swap only the context manager, then only the store on a fresh session. Verify that neither replacement requires changing the other component or rebuilding Rust.

These are acceptance checks for implementation. No Mote storage or context performance has been measured.
