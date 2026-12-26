# 0017. Let Luau callbacks yield while waiting for Rust

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb
Partial supersession: [Decision 0082](0082-lua54-extension-runtime.md) replaces the Luau language and `.luau` file contract with Lua 5.4 and `.lua`; cooperative yielding behavior remains accepted.

## Context

A Luau reviewer can [call a reader](0010-nested-tool-calls.md) registered by the same extension. Both use the [shared VM](0014-shared-luau-runtime.md). If the host blocks that VM until the reviewer finishes, the reader never gets to run and the reviewer waits forever.

## Decision

Use cooperative execution. When a Luau callback waits on a pending host operation, suspend that callback. Rust can run other eligible callbacks in the meantime, including another callback from the same extension. Once the operation completes, the host can resume the waiting callback with its result or error.

The tool system still runs [direct model calls in order](0009-code-mode-and-sequential-calls.md). If the model requests a review followed by an edit, the nested reader can run during the review. The edit waits for the review to finish.

## Consequences

State held by the extension can change during a wait. A callback that updates a shared counter should use its current value after resuming. Long-running Luau code that never yields can still delay other callbacks.

[mlua’s async support](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/extension-runtime.md#how-mlua-lets-a-callback-wait) offers a way to implement this contract. [Decision 0018](0018-rust-owned-cancellation.md) covers cancellation while a callback waits. [Experiment 01](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#01-rust-luau-boundary) will check nested calls, shared state and cancellation. The executor choice remains open.
