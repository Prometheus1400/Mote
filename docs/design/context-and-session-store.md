# Context manager and session store

Code: [`src/context.rs`](../../src/context.rs), [`src/prepare.rs`](../../src/prepare.rs), [`src/store.rs`](../../src/store.rs), [`bundled/context/`](../../bundled/context), [`bundled/store/`](../../bundled/store)

The **store** keeps everything that happened. The **context manager** decides what the next request contains. They are [separate roles](../decisions/0002-separate-context-and-storage.md), and one plugin can fill both.

## History

A session is one [append-only list](../decisions/0003-linear-history-and-forks.md) of records: your messages, replies, tool outcomes and [extension entries](../decisions/0004-extension-history-entries.md). Each has a position. Extension entries carry their owner's name, are never sent to the model unless the context manager includes them, and are how plugins keep state across restarts.

A reader is fixed to one session and one last position. It combines saved and pending records, so a step sees results that are still being saved and never sees later ones.

## Building a request

The session calls the prompt builder, then the context manager.

1. **Guidance.** The [prompt builder](../decisions/0059-independent-prompt-builder.md) combines instructions from extensions. Two bundled ones supply `AGENTS.md` files and the list of skills in `.agents/skills`. Both look in the home directory, then from the project root down. Both are read [once per session](../decisions/0062-guidance-defaults.md) and again on `/reload`. The model opens a skill with `read`.
2. **Budget.** Rust [calculates it](../decisions/0078-request-budget.md) and supplies a token estimator.
3. **Selection.** The manager returns an ordered [mix of history references and new messages](../decisions/0077-context-input.md):

   ```lua
   return {
       { kind = "new", message = summary },
       { kind = "history", first = 102, last = 103 },
   }
   ```

   Rust resolves the references, keeps each call with its result, and checks that the whole request fits. New messages belong to that request only.

A replacement manager runs directly. Mote does not build a transcript or a summary for it first, so it can use its own index and read only what it needs. It must respect the reader's last position: material from after a fork point must not leak into the fork.

## The bundled manager

It keeps recent messages word for word and [summarises older ones](../decisions/0044-bundled-compaction.md). It does this when the input reaches 85% of the budget, or when you run `/compact`. Options are `compact_at`, `keep_recent` and `manual_keep_recent`.

A summary is saved as an [extension entry](../decisions/0043-bundled-context-summaries.md) that says which records it covers. The originals stay readable. A failed or cancelled summary is never saved. Only one context operation runs at a time.

[Reversible memory](memory.md) is the alternative, installed as a plugin.

## The store

A store implements `create`, `open`, `list`, `read`, `append` and `fork`. It confirms the highest position up to which everything is saved. An optional `latest` finds an extension's newest entry quickly. Without it, Rust reads backwards 64 records at a time.

| Backend | Select it with | Notes |
| --- | --- | --- |
| [SQLite](../decisions/0083-bundled-sqlite-session-store.md), the default | | One `sessions.sqlite3` per store directory |
| JSONL | `{ name = "bundled.store", opts = { backend = "jsonl" } }` | One readable file per session. [Each save takes a file lock](../decisions/0096-jsonl-append-lock.md) |

[Only the selected store](../decisions/0074-session-storage.md) lists and opens sessions, and nothing converts between them. The [SQLite example](../../examples/sqlite-store/README.md) shows a complete third-party store.

## Resume and fork

**Resume** continues the same session in its original directory. A tool call that was saved without a result is recorded as [unresolved](session-runtime-and-agent-loop.md#what-complete-promises).

**Fork** creates a new session that inherits everything up to a position, including summaries saved by then and nothing later. It is allowed only where no tool call is open and no prompt is unanswered. Forking does not touch your files, so a change made after the fork point is still on disk.
