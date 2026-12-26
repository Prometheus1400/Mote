# 0076. Set defaults for implementation

Status: Delegated implementation defaults
Date: 2026-12-20
Decision maker: Codex, delegated by Kaleb

## Context

These defaults close routine questions from the [gap review](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/specification-gap-checklist.md). They give implementers a common starting point. Revisit them if implementation exposes a conflict with an accepted contract.

## Decision

| Area | Initial behavior |
| --- | --- |
| Forks · 12 | Offer confirmed turn boundaries and confirmed positions after complete top-level call groups. Never split calls from their results. |
| Model selection · 14 | Resolve a configured alias to one model ID and connection ID, including for Luau requests. Expose connection type, capabilities and known limits. Fail if unavailable. Never silently switch billing paths. |
| Incomplete responses · 20 | Report distinct truncation and context overflow errors. Dispatch no tools from the failed response and never automatically retry the same input. |
| Context operations · 21 | Run one preparation or compaction at a time per session. Reject overlapping manual compaction as busy. |
| Command arguments · 22 | Interactive frontends gather missing arguments before execution. Headless callers supply required arguments explicitly. |
| Tool previews · 23 | Keep previews provisional until the response is accepted and dispatch starts. Discard previews from failed attempts. |
| Slow clients · 24 | Coalesce disposable progress. On overflow, reacquire a snapshot and subscription together and resume from the last printed entry ID. |
| Actions and focus · 25–26 | Check the displayed target and view before acting. No selection means no action. Refresh stale views. Restore focus to a surviving parent or the composer. Default typing and submission require composer focus. |
| Late results · 27 | After recording an unknown outcome, use late completions only for cleanup. Never append a second result or imply rollback. |
| History pages · 28 | Match replies to the session, viewer instance and requested boundary. Ignore stale replies. Retain the current page on error and allow retry. |
| Terminal output · 29–30 | Redraw only the live area. If resize makes its position uncertain, start below existing output. Print a session boundary on switches and track the last printed position per session. |

## Consequences

These choices preserve [turn ordering](0075-turn-boundaries.md) and [frontend continuity](../design/frontend.md) without specifying buffer sizes, wire types or terminal algorithms. [Decision 0077](0077-context-input.md) settles model input. [Decision 0078](0078-request-budget.md) assigns budgeting to Rust. [Decision 0079](0079-prompt-timing.md) sets prompt contribution timing.
