# 0120. Refuse to fork or reload while messages are queued

Status: Accepted
Date: 2026-12-29
Decision maker: Kaleb

## Context

Queued follow-ups are [only in memory](0005-queued-follow-ups.md), and after Esc or a failed turn they wait there paused. `/fork` and `/reload` both go on in a session with an empty queue, so a waiting message was lost without a word. `/new`, `/resume` and `/rewind` already refuse while messages are queued.

0005 left the handling of pending input during a live fork open.

## Decision

Refuse `/fork` and `/reload` while messages are queued, because the queue is only in memory and `/new`, `/resume` and `/rewind` already refuse. `/resume-followups` runs the messages and `/remove-followup` drops them. The check is part of the fork and reload operations, not of the terminal, so every way to reach them has it. A refused fork creates no session.

This settles the open point of 0005 on pending input during a fork.

Alternatives:

- **Carry the queue over** to the new session.
- **Drop it**, as before.

## Consequences

- Forking or reloading with messages queued takes one more step.
- The check counts the queue only. A plugin's message that waits for a turn is not in it and is still lost.
- Checks: `tests/terminal_controls.rs` and `tests/terminal_controls/sessions.rs`.
