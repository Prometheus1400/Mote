# 0015. Reload extensions only while idle

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

## Context

[Reload replaces the shared Luau VM](0014-shared-luau-runtime.md). If a reviewer is waiting for a file read, replacing the VM would discard the callback that needs the result. A turn also depends on its extensions between tool calls.

## Decision

Accept `/reload` only while the session is idle. During an active turn, reject the request immediately and tell the user to retry once the turn finishes. Leave the turn and its extensions running. Do not queue a reload. [Decision 0072](0072-session-extension-lifetime.md) further requires idle reload to cancel outstanding extension work and drop stale callbacks before activating the rebuilt set.

## Consequences

The user chooses when to retry. Live replacement would require managing callbacks across VMs. Deferring the request would add pending work and could reset extension state later without another user action.

[Pi’s reload behavior](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/extension-runtime.md#pi-separates-loading-from-live-actions) informed this choice. [Experiment 01](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#01-rust-luau-boundary) will check rejection and explicit retry. [Decision 0016](0016-extension-load-failures.md) covers failed extension loads.
