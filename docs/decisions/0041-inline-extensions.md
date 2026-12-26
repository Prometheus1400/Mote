# 0041. Give init.luau the full public extension API

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

A personal shortcut may take only a few lines. Requiring a separate extension file for it adds setup work before the user has any reason to share the code.

## Decision

The [user configuration entry point](0040-luau-configuration.md) can register anything available through the public extension API directly, including tools, hooks, actions, shortcuts and UI components. Users can move those registrations into a standalone extension when they want to reuse them. [Decision 0071](0071-plugin-specs.md) keeps these registrations alongside configured plugins.

## Consequences

Inline registrations follow the same ownership, conflict and [reload](0015-idle-only-reload.md) rules as extension files. A shortcut declared inline follows [ordinary shortcut precedence](0023-shortcut-precedence.md). Configuration code can register callbacks during setup. Operations that need a live session still run in the appropriate callback.

The [shortcut example](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/extension-host.md#personal-customizations) illustrates the transition. Exact Luau names remain open.
