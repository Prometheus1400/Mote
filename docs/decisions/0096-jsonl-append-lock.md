# 0096. Lock a JSONL session while saving

Status: Accepted
Date: 2026-12-26
Decision maker: Kaleb, who delegated this review to Claude

## Context

Two Mote windows can open the same session. The JSONL store checked the file length and then wrote, in separate steps. Two saves at the same moment stored one position twice, and the session could not be opened again. SQLite was not affected.

## Decision

`mote.store.io.append` takes the length the caller expects. It checks the length, writes and flushes while holding an exclusive file lock. If the length differs, it writes nothing and the save fails with "changed on disk". A failed write is rolled back. Waiting for the lock is limited to 5 seconds.

The lock covers one save, not the whole session, so a session can still be opened twice.

## Consequences

One of two simultaneous saves wins, and the other window must restart and resume. A filesystem without file locks (some network drives) keeps only the length check, so two writers are not fully protected there. Refusing a second open remains an [open question](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/implementation/ux/sessions.md).

Checks: `jsonl_two_processes_race_one_saves_and_session_reopens` and `partial_write_rolls_back_and_session_reopens` in `src/store.rs`.
