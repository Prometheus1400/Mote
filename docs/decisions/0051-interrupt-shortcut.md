# 0051. Treat Interrupt as an ordinary global action

Status: Accepted; the Escape rule below added 2026-12-26
Date: 2026-12-18
Decision maker: Kaleb

## Context

A focused extension can consume the key a user expects to interrupt a turn. [Reserving a shortcut](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/input-routing.md#interrupt-during-a-turn) would protect against a broken configuration, but it would also take that key away from working configurations.

## Decision

Interrupt follows the same [shortcut rules](0023-shortcut-precedence.md) as other global actions. Users can remap it, and extensions can override its binding. Mote reserves no interrupt key and provides no fallback binding.

Escape is also an interrupt in the default keymap, for a turn that is running. It is handled in order:

1. An open menu, picker, masked prompt or collecting prompt closes first. The turn keeps running.
2. Otherwise an active turn is interrupted with `Cancel(turn)` and the draft is kept, so the user can edit it and send it again.
3. When idle, Escape clears a non-empty draft and does nothing else. It never quits. Ctrl+C keeps its own behaviour: it interrupts, then clears the draft, then quits.

A user or plugin binding for `escape` wins over all three steps. crossterm 0.29 (`event/sys/unix/parse.rs`) returns a lone Esc byte as soon as no further input is buffered, and reads `ESC` followed by a key as Alt+key. So a lone Escape is prompt, and Alt+key bindings are never taken for Escape.

The "esc to interrupt" hints in the first-party presets describe this behaviour.

## Consequences

Mote warns about competing registered bindings. A misconfiguration can still leave the user without a working keyboard shortcut for Interrupt. The user controls that tradeoff.

When Interrupt runs, the frontend sends `Cancel(turn)` to the session. [Rust owns cancellation](0018-rust-owned-cancellation.md) from there. An extension cannot veto an accepted cancellation.
