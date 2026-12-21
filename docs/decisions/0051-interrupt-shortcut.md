# 0051. Treat Interrupt as an ordinary global action

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

A focused extension can consume the key a user expects to interrupt a turn. [Reserving a shortcut](../research/input-routing.md#interrupt-during-a-turn) would protect against a broken configuration, but it would also take that key away from working configurations.

## Decision

Interrupt follows the same [shortcut rules](0023-shortcut-precedence.md) as other global actions. Users can remap it, and extensions can override its binding. Mote reserves no interrupt key and provides no fallback binding.

## Consequences

Mote warns about competing registered bindings. A misconfiguration can still leave the user without a working keyboard shortcut for Interrupt. The user controls that tradeoff.

When Interrupt runs, the frontend sends `Cancel(turn)` to the session. [Rust owns cancellation](0018-rust-owned-cancellation.md) from there. An extension cannot veto an accepted cancellation.
