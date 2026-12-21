# How should Rust and Luau share execution?

**Shared VM and cooperative execution accepted · Lifetime clarified by Decision 0072 · Updated 2026-12-20** · [Pi and mlua evidence](references/extension-runtime.md)

[Decision 0014](../decisions/0014-shared-luau-runtime.md) gives each extension private globals within one shared Luau VM. [Decision 0072](../decisions/0072-session-extension-lifetime.md) sets one active session per process and rebuilds the VM when switching sessions. [Decision 0015](../decisions/0015-idle-only-reload.md), as clarified by 0072, allows reload only while idle and cancels outstanding extension work.

## What changes for an extension author?

Consider a plugin that registers a `review_changes` tool and counts the files it reviews. Its callbacks can keep the count in a local variable across calls. Another plugin can use the same variable name. If the count must survive a reload, the plugin needs [saved state](../decisions/0004-extension-history-entries.md).

| Choice | What it buys | What it costs |
| --- | --- | --- |
| **A. One VM with a private environment per extension** | One interpreter to initialize. A simple starting point for reloading the whole set together. | Extensions share a memory budget. A long stretch of Luau computation can delay other callbacks. |
| **B. One VM per extension** | Separate heaps and memory limits. Mote can discard one extension’s VM independently. | More interpreters to initialize and manage. Values that cross VMs need a host-defined representation. |

Both options can overlap native operations. Separate VMs alone do not make callbacks run in parallel. We chose A because the loaded extensions can share a lifetime. Startup cost remains unmeasured.

## What do other hosts share?

The [source comparison](references/lua-plugin-hosts.md) points to a practical question. **Which pieces of work need to start and stop independently?**

| Host | Where it creates a separate Lua state |
| --- | --- |
| Neovim | Ordinary plugins share the editor’s main state. Explicit worker threads get their own. |
| WezTerm | Plugins share the state for a configuration evaluation. A reload can replace that state. |
| Yazi | Synchronous plugins share application state. An asynchronous entry job gets a fresh state. |
| mpv | Each loaded script gets a state, thread and event loop of its own. |

Mote follows WezTerm’s approach to replacing a loaded set. A reviewer, a file reader and a check all participate in the same turn. They can pause for Rust without needing a VM each. [Code Mode](../decisions/0013-in-process-code-mode.md) has a separate lifetime because each model-written script starts fresh.

One choice remains even with private globals. If two plugins each ship a module called `helpers`, a shared cache keyed only by name could return the first plugin’s module to both. I’d test that case before settling module lookup.

## Proposed component contract

The [extension host spec](../design/extension-host.md) shows declarative specs and per-extension options under [Decision 0071](../decisions/0071-plugin-specs.md). The host resolves the complete set before setup; ordinary imports do not imply extension registration.

| When | Rust host | Luau extension |
| --- | --- | --- |
| Load | Resolve bundled defaults and explicitly declared user specs, then call setup for enabled entries. Collect registrations and check for [competing claims](../decisions/0008-extension-roles.md). | Register listeners, checks or implementations. Live session actions become available after loading. |
| Run | Invoke the selected callback with the operations its role permits. Track pending work and route cancellation. | Keep private state, request host operations and return a result to the calling component. |
| Reload | Stop old subscriptions, invalidate old handles and load the set again. | Rebuild live state from configuration and any saved entries it needs. |

If a reviewer is still waiting on a read, Mote rejects `/reload` and asks the user to retry after the turn. The reviewer finishes with the same callbacks. Nothing reloads automatically when the turn ends.

[Decision 0016](../decisions/0016-extension-load-failures.md) keeps a failed extension’s registrations out of the active set. For example, if a plugin registers a reader and then throws, Mote reports the plugin and error, discards its reader and continues loading. A session that needs a missing [store or context manager](session-and-context.md#scope-of-the-contract) cannot open.

## Why a waiting tool must give way

[Decision 0017](../decisions/0017-cooperative-luau-callbacks.md) lets other eligible callbacks run when a callback pauses for a host operation. In this example, both tools can belong to the same extension.

1. Rust invokes `review_changes`. The reviewer asks the tool system for `read` and pauses.
2. Rust validates the request, runs checks and invokes the selected Luau reader. The reader asks Rust for file contents and pauses for I/O.
3. Rust resumes the reader with the bytes. The reader returns its outcome, then the reviewer resumes and finishes.

If the host waits for the reviewer to finish before starting another callback, neither tool can finish. [Sequential direct calls](../decisions/0009-code-mode-and-sequential-calls.md) still work because this read belongs to the running reviewer. The same issue arises when [Code Mode](code-mode.md) starts two Luau reads.

A plugin author also needs to know that another callback can change shared plugin state during a wait. For example, increment the current count when a read completes. Restoring a count captured before the wait can erase a concurrent update.

## What happens if the user cancels during the read?

[Rust owns cancellation](../decisions/0018-rust-owned-cancellation.md). Suppose the reviewer and reader are both suspended. Rust signals the file operation and the host delivers a cancellation error to each waiting callback. The reviewer can clear its progress indicator. Even if it catches the error and returns normally, the next edit in the cancelled turn cannot start. Rust handles native cleanup independently.

If the file operation later returns bytes, the host must avoid resuming either callback again. The session’s handling of late results remains open.

## What needs verification?

[Experiment 01](../../experiments/README.md#01-rust-luau-boundary) should first show that the nested read completes, cancellation releases both callbacks and a reload leaves no old subscriptions. Measure startup and reload against the [project target](../brief.md#goals-and-constraints). Revisit VM ownership if sharing prevents reliable cleanup or makes unrelated extensions unresponsive.

Thread placement, module sharing, native stream delivery, typed bindings and tooling for extension authors remain open. No Mote prototype has run.
