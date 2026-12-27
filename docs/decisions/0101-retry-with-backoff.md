# 0101. Retry model failures with backoff, and show the wait

Status: Proposed
Date: 2026-12-27
Decision maker: Kaleb (not yet answered)

## Context

[0037](0037-bounded-model-retries.md) settled that transient failures are retried and left the count and timing open. Mote retried once, immediately, and discarded `Retry-After`. A rate limit or overload usually outlasts that, so the turn failed with only an error category.

Waiting makes a second question. [0089](0089-minimal-native-look-and-notices.md) removed progress text from the native look, which has no activity row. A wait of several seconds there would look like a hang.

## Decision

1. **Five attempts per step**, waiting about 1, 2, 4 and 8 seconds, each varied by up to 10%. This rides out roughly 15 seconds.
2. **The provider's delay is a minimum.** Mote waits for the longer of the backoff and the delay asked for, so a delay of zero cannot cause a burst. A delay over 60 seconds ends the step at once, and the report says how long the provider asked for.
3. **Only transient failures retry.** A usage limit, a refused credential, a cut-off reply and a rejected request do not.
4. **One live row in the native look while waiting**, with the reason, a countdown, the attempt and `Esc to stop`. It disappears when the request is sent and leaves nothing in the transcript. This amends 0089 point 1 for this case only.

This replaces the retry bound that 0037 left to the implementation. The rest of 0037 stands.

Alternatives:

- Three attempts, as Pi does, give up after about 6 seconds. Claude Code makes up to 10, which can hold a turn for minutes without telling the user anything new.
- Without a row, the native look stays as 0089 drew it, but a waiting turn cannot be told from a stuck one.
- A configurable policy has no asker yet. The numbers are in one place, `RetryPolicy::DEFAULT` in [`src/retry.rs`](../../src/retry.rs).

## Consequences

A short outage resolves without the user. A provider that stays down costs up to five requests and about 15 seconds before the report. A request that hangs until the read timeout can be repeated five times, so the worst case is five timeouts; Esc ends it at any point. Tests use Tokio's paused clock or a zero backoff, and never wait.
