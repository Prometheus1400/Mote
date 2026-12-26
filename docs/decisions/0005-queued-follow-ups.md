# 0005. Keep queued follow-ups in memory

Status: Accepted
Date: 2026-12-16
Decision maker: Kaleb

## Context

Kaleb usually keeps agents running in Rex. Recovering a waiting follow-up after process exit has little value in that workflow. Restoring it for review or continuing automatically would both require [saving pending work](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/mutable-session-state.md) and coordinating its delivery on restart.

## Decision

Keep follow-ups in memory while they wait. If the agent process exits with a follow-up still queued, reopening the session starts without that request. Reconnecting to the same running process leaves the queue alone.

After cancellation, queued follow-ups remain held until the user explicitly resumes or removes them. See [Decision 0075](0075-turn-boundaries.md).

## Consequences

A user may need to retype a pending follow-up after a crash or exit. Once a message enters conversation history, the usual history and persistence rules apply. Recovery of an active turn and handling of pending input during a live fork remain open.

[Experiment 02](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services) will check that reopening neither displays the pending request nor starts work on it.
