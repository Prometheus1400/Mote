# Working on the Rust core

Read the rules for the component even when the file sits beside its directory:

| For | Read |
| --- | --- |
| `extensions.rs`, `extensions/`, `runtime.rs` | [Extension host](extensions/AGENTS.md) |
| `tools.rs`, `tools/` | [Tools](tools/AGENTS.md) |
| `providers.rs`, `providers/`, `effort.rs` | [Providers](providers/AGENTS.md) |
| `terminal.rs`, `frontend/` | [Terminal](frontend/AGENTS.md) |

- The [session](../docs/design/session-runtime-and-agent-loop.md) orders input, accepts history and decides when to continue or finish. The loop runs a step. Make ordering decisions in the session, not by racing callbacks or comparing timestamps.
- **Accepted** means a record is readable. **Confirmed** means the store has acknowledged it and every earlier record. Decide which one the operation needs. Neither says what has been printed or sent to a model.
- Keep [history, model input and terminal output](../docs/design/architecture.md#three-views-of-a-conversation) separate. Core behavior must work without a terminal. Check invariants on the data Rust will use, including data a replacement Lua component supplies.
- Keep interfaces small. Pass only the capabilities a caller needs. Prefer an enum with data on its variants to a tag and several optional fields that must agree.
- For each spawned task, identify its owner, what stops it and who cleans up if the caller goes away. Dropping a future doesn't stop blocking work that has started.
- Know what bounds a queue or cache and when it releases its contents. If it can grow without a limit, explain why. Check the cost of cloning or converting a large result at each boundary.
- Parse a closed set of names once, into an enum, and derive help, completion and dispatch from it. If adding a case means finding a second list, join them. Names that users or plugins add stay open strings, and flags that vary independently stay separate.
- Match every case of a decision, nested ones too. A wildcard arm hides the next variant.
- A module that grows should still have one owner, one job you can name and tests for it. Past about 1,500 lines of implementation, name that job in the pull request; past 2,500, split it or say why it stays together. Move code to a private child when the child can keep its own invariant, not by widening visibility or adding a lock.
