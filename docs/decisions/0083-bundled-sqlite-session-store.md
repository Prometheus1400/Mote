# 0083. Bundle SQLite as the default session store

Status: Accepted; [0114](0114-central-session-storage.md) proposes a different default store location
Date: 2026-12-24
Decision maker: Kaleb

## Context

The default store needs indexed session discovery and transactional history writes while keeping storage replaceable through the public Lua contract. [Decision 0045](0045-bundled-jsonl-store.md) selected JSONL before SQLite was approved. Storage timings are documented separately in the [session-resume measurements](../../experiments/06-session-resume/README.md) and [interactive startup/resume measurements](../../experiments/06-session-resume/interactive/README.md); each report describes its workload and scope.

## Decision

Bundle `rusqlite` statically and make the bundled `bundled.store` SQLite backend the default. It owns a public asynchronous session-store contract, with one `sessions.sqlite3` database under the root selected by `--store` (default `.mote/store`). Its history writes are transactional.

`store.latest` is an optional store operation that accelerates the existing `HistoryView.latest` contract; it is not a separate backend. Rust checks pending in-memory writes first, then asks `store.latest` about the confirmed prefix when the selected store implements it. If the operation is absent, Rust falls back to reverse reads in 64-entry ranges. A `nil` result or error from an implemented `store.latest` is authoritative; Rust does not retry through range reads.

JSONL remains available by explicitly selecting the bundled JSONL implementation:

```lua
return {{name='bundled.store',opts={backend='jsonl'}}}
```

The plugin-spec shape follows the public extension configuration contract in [Decision 0071](0071-plugin-specs.md); the backend option names the implementation within that bundled store. There is no automatic conversion between JSONL and SQLite. A user opens a session with the backend that owns it. [Decision 0074](0074-session-storage.md) continues to govern discovery: only the selected backend discovers its sessions.

The public `mote.sqlite` API is available to trusted Lua extensions. `mote.sqlite.open(path)` returns an asynchronous database handle with `execute`, `query`, `query_one`, `transaction`, and `close`; SQL values bind through parameter arrays, and `mote.sqlite.NULL` represents SQL NULL. Relative paths are rooted under the active store root. See the [Lua API declarations](../../types/mote.lua) for signatures.

## Consequences

New sessions use SQLite unless configured otherwise. Existing JSONL sessions remain readable through explicit JSONL selection. Switching backend does not copy, import or convert history. SQLite becomes part of the statically linked executable; the public contract still permits a replacement store. The [JSONL decision](0045-bundled-jsonl-store.md) is superseded only as the default, not as a supported backend.
