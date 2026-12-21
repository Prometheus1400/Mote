# 0045. Use plain JSONL for the bundled session store

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

A long-running session appends results and reads recent history repeatedly. A saved index or database could speed up reopening large sessions, but would add maintenance to the [bundled store](../research/session-storage.md).

## Decision

Keep one append-only JSONL file per session. On cold resume, scan the selected file once to build an in-memory lookup table. Update the table as entries arrive and discard it on close. On fork, copy the selected history through the fork position into a new file with its own identity and lineage.

Only the selected backend lists and opens sessions. There is no cross-store discovery or automatic migration ([Decision 0074](0074-session-storage.md)).

## Consequences

Repeated reads can use the table while the session is open. Cold resume costs grow with file size, and a fork duplicates the inherited history. The child can reopen independently of the parent file.

Measure these costs before pursuing the [possible improvements](../research/session-storage.md#when-to-revisit-storage). The precise crash recovery guarantee remains open. [Replacement stores and context managers](0002-separate-context-and-storage.md) remain free to choose their own formats, indexes and retrieval strategies.
