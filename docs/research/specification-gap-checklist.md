# Specification gap checklist

**Updated 2026-12-20** · [Historical review and rationale](specification-gap-review.md)

All 33 findings have a decision, documentation fix or delegated default. Checkmarks track design work. [Implementation checks](../engineering-spec.md#what-to-build-and-verify-first) are still pending.

## Extension and session ownership

- [x] **GAP-01 — Reject reload during turns and cancel idle extension work on reload.** [0072](../decisions/0072-session-extension-lifetime.md)
- [x] **GAP-02 — One active session per process with a fresh VM on switch.** [0072](../decisions/0072-session-extension-lifetime.md)
- [x] **GAP-03 — Extension invocation lifetime.** [0072](../decisions/0072-session-extension-lifetime.md)
- [x] **GAP-04 — Store-owned session discovery.** [0074](../decisions/0074-session-storage.md)
- [x] **GAP-05 — Restore the working directory and inherit it on fork.** [0074](../decisions/0074-session-storage.md)

## Turn and history behavior

- [x] **GAP-06 — Save failure terminates cleanly.** [0075](../decisions/0075-turn-boundaries.md)
- [x] **GAP-07 — Confirm interrupted history before publication.** [0075](../decisions/0075-turn-boundaries.md)
- [x] **GAP-08 — Hold cancelled follow-ups for explicit action.** [0075](../decisions/0075-turn-boundaries.md), [0005](../decisions/0005-queued-follow-ups.md)
- [x] **GAP-09 — Ignore cancellation once final save begins.** [0075](../decisions/0075-turn-boundaries.md)
- [x] **GAP-10 — Preparation-time steering waits for boundary.** [0075](../decisions/0075-turn-boundaries.md)
- [x] **GAP-11 — Record missing results as unknown without replay.** [0074](../decisions/0074-session-storage.md)
- [x] **GAP-12 — Fork only at complete groups or turn boundaries.** [0076](../decisions/0076-implementation-defaults.md)

## Model and tool contracts

- [x] **GAP-13 — Mix history references and provider-neutral messages.** [0077](../decisions/0077-context-input.md)
- [x] **GAP-14 — Bind aliases to exact model and connection.** [0076](../decisions/0076-implementation-defaults.md)
- [x] **GAP-15 — Separate tool registration identity from display name.** [0073](../decisions/0073-tool-exposure-and-children.md)
- [x] **GAP-16 — Filter all tool sources at discovery and dispatch.** [0073](../decisions/0073-tool-exposure-and-children.md)
- [x] **GAP-17 — Settle Code Mode children before parent completion.** [0073](../decisions/0073-tool-exposure-and-children.md)
- [x] **GAP-18 — Prevent direct and indirect Code Mode recursion.** [0073](../decisions/0073-tool-exposure-and-children.md)
- [x] **GAP-19 — Budget the proposed request in Rust.** [0078](../decisions/0078-request-budget.md)
- [x] **GAP-20 — Handle truncation and overflow without blind retry.** [0076](../decisions/0076-implementation-defaults.md)
- [x] **GAP-21 — Serialize context operations per session.** [0076](../decisions/0076-implementation-defaults.md)

## Command and presentation behavior

- [x] **GAP-22 — Gather interactive command arguments in frontend.** [0076](../decisions/0076-implementation-defaults.md)
- [x] **GAP-23 — Keep previews provisional until dispatch.** [0076](../decisions/0076-implementation-defaults.md)
- [x] **GAP-24 — Recover slow clients by snapshot and subscription.** [0076](../decisions/0076-implementation-defaults.md)
- [x] **GAP-25 — Validate displayed action target at invocation.** [0076](../decisions/0076-implementation-defaults.md)
- [x] **GAP-26 — Restore focus and scope default input.** [0076](../decisions/0076-implementation-defaults.md)
- [x] **GAP-27 — Treat late results as cleanup only.** [0076](../decisions/0076-implementation-defaults.md)
- [x] **GAP-28 — Ignore stale history pages and allow retry.** [0076](../decisions/0076-implementation-defaults.md)
- [x] **GAP-29 — Preserve scrollback across resize.** [0076](../decisions/0076-implementation-defaults.md)
- [x] **GAP-30 — Print session boundaries and track positions.** [0076](../decisions/0076-implementation-defaults.md)

## Consistency

- [x] **GAP-31 — Warn on conflict and retain the built-in until selection.** [0071](../decisions/0071-plugin-specs.md)
- [x] **GAP-32 — Collect prompt contributions once per agent step and reuse prepared input on retry.** [0079](../decisions/0079-prompt-timing.md)
- [x] **GAP-33 — Remove stale decision statements.** [0010](../decisions/0010-nested-tool-calls.md), [0034](../decisions/0034-session-task.md)
