# 0074. Let the selected store own discovery and recovery

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

A global catalog or discovery across all stores would couple backends that already own [their own history](0002-separate-context-and-storage.md). A reopened session also needs to know which files its relative paths refer to.

## Decision

Only the selected store lists and opens sessions. Changing stores changes what is discoverable. There is no cross-store lookup or automatic migration. Persist the original working directory and restore it on resume. Forks inherit it unless explicitly overridden.

Before using reopened history, the session runtime appends and saves one ordinary outcome marked **unknown** for each saved top-level call lacking a result. Use its original call ID. Never replay the tool. A missing result does not reveal whether a write occurred.

## Consequences

Select the old backend to find its sessions again. A worktree fork may set a different directory. Reopen a history with an unmatched edit twice and verify that the second open finds the [existing result](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/interrupted-batches.md) and adds nothing.
