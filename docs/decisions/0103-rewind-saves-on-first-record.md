# 0103. Save a rewound session with its first record

Status: Accepted (2026-12-27)
Date: 2026-12-27
Decision maker: Kaleb

## Context

`/rewind` goes back to an earlier prompt by forking the session just before it. People often rewind, look, and change their mind, or rewind again further back. A new session is already [saved only with its first record](../design/context-and-session-store.md#resume-and-fork). Forking when the prompt is chosen would instead copy the history every time and fill `/resume` with copies that differ from the original in nothing.

A store chose a fork's ID, so the session could not be open before the store had made it.

## Decision

- A rewound session is read from its parent until its first record. Then the store forks it and saves the record.
- A fork request may carry the child's `id`. A store must use it. `/fork` sends none and still copies at once.
- The model and effort in use carry over, and are recorded before the first prompt where the history says otherwise.
- Files on disk are never changed.

[0003](0003-linear-history-and-forks.md) is unchanged: history stays linear and branching makes a new session.

## Consequences

A rewind that is never used leaves nothing behind. Quitting then prints the command that resumes the original.

A custom store that ignores `id` cannot save a rewound session: Mote reports the mismatch at the first prompt. A store without a working `fork` fails at the same point rather than when the prompt is chosen.

Forking eagerly needs no store change, but leaves a session for every rewind. Restoring files as well would need snapshots taken before each edit, which an extension can do from tool events.

Checks: `tests/terminal_controls/rewind.rs` on JSONL and `rewind_keeps_the_choices_on_sqlite` in `tests/reasoning_effort.rs`.
