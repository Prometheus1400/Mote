# 0032. Give outstanding work a short grace period on cancellation

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

## Context

Closing immediately can let the next turn read a file while a cancelled edit is still finishing. Waiting for every operation can leave the session stuck. In [two Pi checks](../../experiments/02-replaceable-services/cancellation.md), the same abort error accompanied different file contents.

## Decision

After [Rust signals cancellation](0018-rust-owned-cancellation.md), the session waits briefly for tracked work to settle. It closes the turn as interrupted as soon as that work settles or the grace period expires, whichever comes first. It reports any unresolved operations and allows a new turn to start. Rust remains responsible for cleanup.

## Consequences

An unresolved write can still affect the next turn. The timeout limits the wait for results and gives no guarantee of rollback. Choose its duration during [validation](../../experiments/README.md#02-replaceable-services). The [comparison](../research/cancellation.md) covers the alternatives.
