# 0034. Run one Tokio task per open session

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

[Decision 0007](0007-session-turn-ownership.md) gives the session authority to close a turn. A user can steer while a tool is running or just as the loop proposes completion. Both commands and step reports must reach the same decision maker while the loop waits for work.

## Decision

Give each open session one Tokio task. It owns the active turn, pending input and the order of accepted history. Frontends send commands and the loop sends reports through the same inbox. The task handles them one at a time and replies to the sender. The loop runs independently using [operations scoped to its turn](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/session-runtime-and-agent-loop.md#loop-to-session).

Direct methods with a short lock could protect the same transitions with fewer messages. We chose the task because it puts the ordering of input, results and closure in one place we can inspect and test.

## Consequences

The task lasts across turns and needs no dedicated OS thread. Keep model calls, tool execution, rendering and slow storage operations outside its command handler so it can keep receiving input. The implementation must manage replies and handle a full inbox.

[Experiment 05](../../experiments/05-session-loop/README.md) exercised steering during a held batch and on either side of closure. It established ordering for those schedules. It did not measure performance. [Decision 0035](0035-confirm-save-before-completion.md) requires confirmed history before normal completion, and [Decision 0075](0075-turn-boundaries.md) defines late input and save-failure behavior.
