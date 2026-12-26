# 0075. Confirm terminal history and pause cancelled work

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

The [two-edit example](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/interrupted-batches.md) shows why users need both a reliable record and control over what runs next. Continuing after a rejected save risks losing later work.

## Decision

**Steering.** Once context preparation starts, a new correction waits for the next [step boundary](0006-steering-after-tool-batches.md). Keep the current preparation intact.

**Cancellation.** Stop dispatch and give tracked work the [short grace period](0032-cancellation-grace-period.md). Keep accepted outcomes. As an implementation default, complete the record for each accepted top-level call using its original ID. Say when cancellation prevented execution. If an operation may have started and its effect is unknown, say so. Never claim rollback.

**Saving.** Wait for confirmation through the final entry before reporting completion or interruption and before starting another turn. Once final saving begins, cancellation cannot change the outcome. If any history save fails, stop dispatch, report the error and exit cleanly without automatic recovery. Never report a successful save or start queued work on that path.

## Consequences

After cancellation, keep [in-memory follow-ups](0005-queued-follow-ups.md) paused until explicitly resumed or removed. They still expire on process exit. A confirmed normal completion can start the next queued turn. Test with a delayed save, a failed save and cancellation between two calls. The grace period bounds the wait for running work, independently of storage confirmation.
