# 0072. Run one active session per process

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

A [shared Luau VM](0014-shared-luau-runtime.md) lets extensions cooperate. Keeping several live sessions in that VM would require separate mutable state and coordination across reloads. Independent Mote processes already allow concurrent agents.

## Decision

One Mote process runs one active session. Switching sessions, including entering a fork, rebuilds the VM and registrations. A plugin can reconstruct state from the new session’s history. A parent’s live closures never become the child’s state.

During an agent turn, [reject reload](0015-idle-only-reload.md). Otherwise cancel outstanding extension work and rebuild. On reload, switch or close, Rust cancels work owned by the retiring instance and discards its late callbacks. This includes idle UI, command and direct model requests.

## Consequences

A widget waiting for a model cannot update a newly opened session. Rust still owns cleanup and cancellation cannot undo external effects. Check by switching sessions with an edit counter and reloading while a widget waits. See [the lifetime review](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/extension-simplification.md#what-the-gap-review-changes).
