# 0018. Give Rust responsibility for turn cancellation

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

## Context

A Luau reviewer can be [suspended](0017-cooperative-luau-callbacks.md) while another tool waits for a shell command. Relying on each extension to forward cancellation would let one missed handler leave the command running.

## Decision

When the [session cancels a turn](0007-session-turn-ownership.md), Rust stops dispatching new work for it and signals every outstanding operation belonging to that turn, including nested tools and Code Mode scripts.

The extension host resumes suspended Luau callbacks for that turn with a cancellation error. Extensions may catch the error to clean up their own state. They cannot veto cancellation or restart the turn. Rust remains responsible for releasing native resources even if extension cleanup fails.

## Consequences

Cancellation does not undo [an edit already written](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/one-request.md#interrupt-while-the-edit-is-writing). An outstanding operation may finish after receiving the signal. Once a callback resumes with a cancellation error, a late result cannot resume it again.

[Experiment 01](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#01-rust-luau-boundary) will check cleanup and late completion. [Decision 0032](0032-cancellation-grace-period.md) limits the wait for outstanding work. Late result recording and queued input remain open.
