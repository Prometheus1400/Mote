# 0007. Separate step execution from turn completion

Status: Accepted
Date: 2026-12-16
Decision maker: Kaleb

## Context

The user can send a correction just as the agent loop finishes its last step. The component receiving that input needs to know whether the turn is still open. The [turn control investigation](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/turn-control.md) and [Codex trace](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/turn-control.md#codex) illustrate this race.

## Decision

Use [architecture C, explicit contracts](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/system-architecture.md#how-much-of-the-session-can-the-loop-access). The session runtime owns the turn from submission through closure. The agent loop runs its steps through a narrow set of operations for the active turn.

| Agent loop | Session runtime |
| --- | --- |
| Requests model output, dispatches tools and reports results. | Accepts and orders input and results in logical history. |
| Responds to steering and cancellation while executing steps. | Routes steering, follow-ups and cancellation to the appropriate work. |
| Proposes an outcome when execution would stop. | Checks pending input, decides whether the turn can close, and publishes the final outcome. |

## Consequences

The loop can run without access to unrelated session operations such as forking or storage management. Giving it the entire session would reduce the number of explicit handoffs but make those dependencies harder to see. The split is logical and leaves Rust crate boundaries and public extension APIs open.

[Experiment 02](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services) will exercise input arriving during completion. [Decision 0032](0032-cancellation-grace-period.md) covers outstanding work after cancellation. Late input and disk flush timing remain open.
