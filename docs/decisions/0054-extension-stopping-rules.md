# 0054. Let extensions decide when to stop requesting work

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

A [goal reminder](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/continuation.md#pi-and-the-local-goal-extension) may only need to run once. A verification extension may need several rounds of edits and tests. A shared limit would constrain both regardless of the progress each extension sees.

## Decision

Each completion check decides when to stop asking for another step. Mote imposes no limit on the number of steps requested by completion checks. At each completion attempt, the loop [combines the current reasons](0053-independent-completion-checks.md) and the session decides whether to continue.

## Consequences

A faulty extension can keep a turn running and spending tokens until interrupted. [Cancellation](0018-rust-owned-cancellation.md) still takes precedence. [Retries of a failed model request](0037-bounded-model-retries.md) remain bounded within each step.
