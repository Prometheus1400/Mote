# 0023. Prefer local shortcuts and disable ties

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

## Context

[Scoped actions](0022-scoped-ui-actions.md) allow a global search and a local task filter to share `Ctrl+F`. A warning explains the overlap. The frontend still needs a predictable response when the user presses the key.

## Decision

For a given shortcut, the frontend first considers bindings on the focused component. It considers global bindings only if there are no matching local bindings.

If a single action wins, invoke it. If multiple actions tie at the highest applicable priority, warn the user, identify the competing bindings and disable that shortcut in the affected context until the user resolves the conflict. Never break a tie by extension load order or fall through to a lower priority.

## Consequences

With Work Dock focused, `Ctrl+F` filters tasks. Back in the composer it opens search. If a second local action also binds `Ctrl+F` in the dock, the shortcut invokes nothing there. Search still works from the composer.

A tie can require a remap, but changing plugin load order cannot silently change which action runs. [Experiment 03](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#03-inline-terminal-rendering) will check both load orders, focus changes and remapping.

This decision covers registered shortcuts. It also applies to [Interrupt](0051-interrupt-shortcut.md). [Decision 0052](0052-input-precedence.md) places direct input between local and global shortcuts.
