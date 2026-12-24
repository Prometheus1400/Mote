# Does the bundled session store need a database?

**Decision settled · 2026-12-24** · [Decision 0083](../decisions/0083-bundled-sqlite-session-store.md) · [Decision 0074](../decisions/0074-session-storage.md)

The approved default is the bundled SQLite backend, statically bundled through `rusqlite`, with one `sessions.sqlite3` under the selected `--store` root. History writes are transactional. Optional `store.latest` accelerates the existing `HistoryView.latest` contract; it is not a backend. Rust checks pending writes first, then calls it over the confirmed prefix. It uses 64-entry reverse reads only if the operation is absent. A nil result or error from an implemented operation is authoritative.

JSONL remains an explicit bundled option:

```lua
return {{name='bundled.store',opts={backend='jsonl'}}}
```

Only the selected backend discovers sessions. Backend switching does not discover, migrate or convert histories. See [Decision 0045](../decisions/0045-bundled-jsonl-store.md) for the retained JSONL policy. Mote timing evidence is reported separately in the [session-resume storage measurements](../../experiments/06-session-resume/README.md) and [interactive startup/resume measurements](../../experiments/06-session-resume/interactive/README.md).
