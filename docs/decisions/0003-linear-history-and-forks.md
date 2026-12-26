# 0003. Use linear, append-only session history with explicit forks

Status: Accepted
Date: 2026-12-16
Decision maker: Kaleb

## Context

Kaleb uses `/fork` to explore alternatives. A [tree within a session](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/session-history.md) would also support switching paths in place, but would require the frontend, runtime, context manager and extensions to track the selected path. The fork workflow needs only one timeline per session.

## Decision

Each session has a stable identity and one ordered history. New entries append to that history. Accepted entries stay unchanged.

Reopening preserves the session identity and [restores the working directory](0074-session-storage.md). A fork inherits that directory unless explicitly overridden. [Switching sessions](0072-session-extension-lifetime.md) rebuilds the VM.

`/fork` creates a new session with its own identity. It records the parent session and the position where it forked. The child inherits the parent’s history through that position, inclusive. Each session then accepts new entries independently.

## Consequences

Resuming a session requires no branch selection. A user can return to either conversation by its session identity. Forking leaves workspace files untouched.

The [session store](0002-separate-context-and-storage.md) may copy or reference shared entries. [Decision 0004](0004-extension-history-entries.md) covers inherited extension entries. [Decision 0028](0028-session-local-communication.md) keeps live registrations separate. Physical storage, retention and recovery details remain open.

In [experiment 02](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services), fork before an edit, append to both sessions and reopen each. Verify that the child retains its lineage, both sessions share the same history through the fork point, and neither sees the other’s later entries.
