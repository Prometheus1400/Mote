# Does the bundled session store need a database?

**[Decision 0045 accepted](../decisions/0045-bundled-jsonl-store.md) · 2026-12-18** · [Component draft](../design/context-and-session-store.md) · [Pi, Codex and OpenCode source traces](references/session-storage.md)

**Mote starts with A, one plain JSONL file per session.** Accept one sequential scan of the selected file when reopening it. Keep a small lookup table in memory while the session runs. This fits a long-lived agent that appends results throughout the day and occasionally resumes or forks.

The deciding question is how often we need to locate old entries **after closing the file**. While the session is open, all three designs can go straight to a known range. A persistent index earns its keep when we repeatedly reopen large histories or query across sessions.

## What changes with each option?

| Option | Opening an existing session | Appending and maintaining it |
| --- | --- | --- |
| **A. Plain JSONL** | Scan the selected file to locate records. Keep offsets in memory until close. | Append lines and update the in-memory table. Only the log survives a restart. |
| **B. JSONL plus a saved index** | Load the relevant offsets after checking the index matches the log. | Append to the log and maintain a second file. Catch up or rebuild if it’s stale or missing. |
| **C. SQLite** | Query indexed rows for the requested session and range. | Insert rows in transactions. Provide database access to Luau and maintain the schema and migrations. |

C is appealing if Mote needs frequent queries across many sessions or atomic changes across several tables. B is a narrower fix for slow reopening when we still want standalone files. Neither capability is required to append a tool result and prepare the next model request.

## Follow the same file through a day

Use the [edit and compaction example](../design/context-and-session-store.md#follow-one-edit). The first line identifies the session, format version and any parent and fork position. Each subsequent line holds one ordered entry. File offsets stay private to the store.

1. **Keep working.** After entry 101 the agent edits README. The session accepts 102 and 103. The manager can ask for those two entries immediately, even if 103 is awaiting a save. The store appends the batch and updates its offsets. [Completion waits for confirmation](../decisions/0035-confirm-save-before-completion.md).
2. **Resume tomorrow.** The store scans A once, recording line locations and the positions of namespaced entries by owner and key. The manager asks for its latest summary, 106. That summary covers only through 101, so it also asks for 102–105. Reading only lines *after* the summary would lose the edit. The store can read the whole file on disk while delivering only five entries to the manager.
3. **Fork at 101.** Write a fresh header for B and copy entries 1–101 inclusive, preserving their identities. B can use summary 97. Summary 106 is outside the fork even though its coverage ends at 101. B can now reopen without A. The cost is time and space proportional to the copied prefix.

## Where the work belongs

The bundled Luau store chooses the record layout, lookup policy and fork behavior. Rust should expose buffered file scanning, byte-range reads, copying and batched writes through the same public facilities available to replacements. A scan can return line offsets and selected JSON fields in batches, keeping large tool payloads out of Luau until requested. The [crate guide](../design/source-map.md#context-and-storage) lists starting points.

The store treats summaries like any other extension record. A replacement context manager can keep an external index or fetch arbitrary ranges. A replacement store can use SQLite or share immutable history between forks.

## When to revisit storage

Mote has no storage timings yet. During [implementation checks](../design/context-and-session-store.md#checks-for-implementation), time cold resume separately from new-session startup and warm reads. Count bytes scanned on disk and bytes delivered to Luau separately. A new session should open without scanning past transcripts.

| If measurements show… | First improvement to investigate | Tradeoff |
| --- | --- | --- |
| Cold resume spends most of its time scanning old entries, and the manager needs only recent history | [Read backwards in chunks](references/session-storage.md#codex-can-read-recent-context-backwards) and locate older pages on demand. | Summary 106 still needs entries 102–105. Follow its coverage and fall back to a full scan when necessary. |
| Repeated opens need scattered older records | Save a rebuildable offset index alongside the log (B). | Validate the index on open and recover from stale or missing data. |
| Queries routinely span many sessions | Evaluate an indexed SQLite store (C). | Maintain a database schema and migrations. |
| Forks copy substantial amounts of history | Share the immutable prefix by reference. | Retain shared data for as long as any child needs it. |

These are options for later. The initial implementation needs only the JSONL file and in-memory table.
