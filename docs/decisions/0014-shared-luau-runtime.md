# 0014. Share one Luau VM and reload all extensions together

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb
Partial supersession: [Decision 0082](0082-lua54-extension-runtime.md) replaces the Luau language and `.luau` file contract with Lua 5.4 and `.lua`; the shared VM, reload and lifecycle contract remains accepted.

## Context

Bundled and user extensions work together on the same requests. A reviewer can wait for a reader while Rust handles file I/O. Neither extension needs an independent interpreter for that interaction. The [Lua host comparison](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/lua-plugin-hosts.md) shows how WezTerm replaces a shared configuration and how mpv gives independently running scripts separate interpreters.

## Decision

The extension host runs the loaded set of bundled and user extensions in one Luau VM. Each extension has private globals and owns its registrations. Rust coordinates asynchronous work. Reload replaces the entire VM and rebuilds the registrations for all enabled extensions. [Decision 0072](0072-session-extension-lifetime.md) clarifies that switching sessions also rebuilds this session-scoped VM.

## Consequences

After a successful reload, even unchanged extensions start with fresh in-memory state. Old callbacks must stop receiving events. An extension that needs continuity can reconstruct state from [saved session entries](0004-extension-history-entries.md). [Code Mode scripts](0013-in-process-code-mode.md) keep their separate JavaScript lifetime.

One VM per extension would allow independent resets and memory budgets. We chose a single interpreter to initialize and manage. Extensions share a memory budget, and long-running Luau code can delay other callbacks. [Experiment 01](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#01-rust-luau-boundary) will check scheduling, cleanup and reload cost.

[Decision 0015](0015-idle-only-reload.md) limits reloads to idle sessions. [Decision 0016](0016-extension-load-failures.md) covers load failures. [Module sharing](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/rust-luau-boundary.md#what-do-other-hosts-share) remains open.
