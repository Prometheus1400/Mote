# 0045. Use plain JSONL for the bundled session store

Status: Superseded as the default by [Decision 0083](0083-bundled-sqlite-session-store.md); JSONL remains supported
Date: 2026-12-18
Decision maker: Kaleb

## Context

A long-running session appends results and reads recent history repeatedly. A saved index or database could speed up reopening large sessions, but would add maintenance to the [bundled store](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/session-storage.md).

## Decision

Retain JSONL as an explicitly selected bundled backend: one append-only file per session, scanned on open to build an in-memory lookup table. Update the table as entries arrive. On fork, copy the selected history through the fork position into a new file with its own identity and lineage. [Decision 0083](0083-bundled-sqlite-session-store.md) selects SQLite as the default.

Only the selected backend lists and opens sessions. There is no cross-store discovery or automatic migration ([Decision 0074](0074-session-storage.md)).

## Consequences

Repeated reads can use the table while the session is open. Cold resume costs grow with file size, and a fork duplicates the inherited history. The child can reopen independently of the parent file. There is no automatic JSONL-to-SQLite conversion.

The [storage research](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/session-storage.md) records the current backend decision. The precise crash recovery guarantee remains open. [Replacement stores and context managers](0002-separate-context-and-storage.md) remain free to choose their own formats, indexes and retrieval strategies.
