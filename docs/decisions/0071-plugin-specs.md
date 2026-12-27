# 0071. Resolve plugin specifications before setup

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

Partly superseded by [0098](0098-git-plugin-manager.md): there is a plugin manager, and a plugin can need another. Deferred loading stays out.

## Context

The earlier loading example separated a load request from its settings. [Kaleb’s Neovim setup](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/extension-runtime.md#programmable-configuration) keeps plugin declarations and options together.

## Decision

Start with the [bundled defaults](0056-bundled-defaults.md). In `init.luau`, users can declare plugins with `opts` and `enabled` or explicitly import a collection of specifications. No implicit user directory scan. Keep [inline registrations](0041-inline-extensions.md) and ordinary module imports.

Resolve all specifications and options first. Call `setup(opts)` once for each enabled plugin per load. Disabled plugins never run setup. Collect successful registrations before choosing implementations. The initial contract needs no additional initialization phases, dependency manager or deferred loading.

## Consequences

An [explicit selection](0042-select-replacements.md) wins. Otherwise a sole replacement takes over. If several compete, warn with the role and owners, keep the built-in when available and activate no replacement until selected. A missing required service still prevents opening the session. This rule also covers [command names](0069-command-replacements.md). Check both plugin load orders in the [host example](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/extension-host.md#selecting-a-replacement).
