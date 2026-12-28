# 0092. Retry a provider overflow once with a smaller request

Status: Accepted
Date: 2026-12-26
Decision maker: Kaleb

## Context

Mote's token counts are estimates. A request can fit the [calculated budget](0078-request-budget.md) and still be rejected by the provider as too long. The turn then failed, although the context manager could have chosen less history.

## Decision

After a context-overflow error, the loop prepares the same step again, once. The manager receives `ctx.overflow = true` and a `remaining_tokens` of at most three quarters of the rejected request's estimate. If the new request differs, the loop sends it. If it is unchanged or cannot fit, the provider's original error stands. This is a new, smaller request, not a repeat under [0037](0037-bounded-model-retries.md).

A manager that only honors `remaining_tokens` needs no change: `bundled.context` summarizes, and `bundled.memory` shortens old large messages.

## Consequences

A low estimate costs one failed request instead of the turn. Recovery may lose detail from the model's view, never from history. The loop makes one attempt, so a much larger mismatch still fails.

Checks: `a request the provider found too long is made smaller and tried once more` in `plugins/infinite-context/tests/session.lua`, and `an_overflow_is_summarized_and_asked_again` in `tests/context_overflow.rs`.
