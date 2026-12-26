# 0032. Give outstanding work a short grace period on cancellation

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

## Context

Closing immediately can let the next turn read a file while a cancelled edit is still finishing. Waiting for every operation can leave the session stuck. In [two Pi checks](../../experiments/02-replaceable-services/cancellation.md), the same abort error accompanied different file contents.

## Decision

After [Rust signals cancellation](0018-rust-owned-cancellation.md), wait for tracked work to settle or the grace period to expire, whichever comes first. Report unresolved operations with the interrupted outcome. Rust remains responsible for cleanup.

Preserve completed results, record skipped calls as cancelled before execution, and record unresolved calls as outcome unknown after the grace period. Confirm the history save before publishing interruption or beginning another turn. See [Decision 0075](0075-turn-boundaries.md).

## Consequences

An unresolved write can still affect the next turn. The timeout limits the wait for results and gives no guarantee of rollback. Choose its duration during [validation](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services). The [comparison](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/cancellation.md) covers the alternatives.
