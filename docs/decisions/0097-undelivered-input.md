# 0097. Give undelivered messages back to the user

Status: Accepted
Date: 2026-12-26
Decision maker: Kaleb, who delegated this review to Claude

## Context

Steering that a turn had not delivered was dropped when the turn stopped or failed, while the queue row stayed on screen. `/remove-followup` counted differently from the screen. After a failed turn, adding a follow-up started an older one. `/steer` and `/followup` lost line breaks.

## Decision

- Undelivered steering goes back into the composer when a turn stops or fails, in send order, above any draft. Nothing is sent by itself. The session hands over each batch with its own id, so the frontend restores it exactly once, also after a reconnect or a session switch.
- A message the session refuses goes back above the draft in the same way.
- When a save error ends the session, the unsent text is written to the transcript, marked "Not sent".
- A failed turn holds queued follow-ups, as [cancellation](0075-turn-boundaries.md) already does. The queue says it is paused and how to resume. A follow-up added when nothing is held still starts at once.
- Only follow-ups are numbered. `/remove-followup` takes the number on screen, names the message it removed, and refuses if the queue has changed.
- `/steer` and `/followup` send the text as typed.

This extends [0005](0005-queued-follow-ups.md) and [0006](0006-steering-after-tool-batches.md).

## Consequences

Plugins that draw the queue receive a kind, text, held flag and number for each message instead of a plain string. Plugin commands and `/models` still split their arguments at spaces. Queued messages are still lost when Mote exits.

Checks: `port_undelivered_steering_returns_for_each_interrupt_across_session_switch` and `port_failed_turn_holds_followups_until_resume` in `tests/terminal_controls.rs`, and the tests in `src/session.rs` and `src/frontend/core.rs`.
