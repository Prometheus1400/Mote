# 0049. Keep widget state in Luau and return declarative views

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

A footer can combine several extensions’ sections. Work Dock can reorder jobs while the user has one selected. Both need to update their appearance while keeping subscriptions, selection and action handlers alive. The [comparison](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/extension-views.md) considers who manages the children inside each widget.

## Decision

Keep widget state, private child components and action handlers in Luau. On refresh, return one description per registered view. It can combine [built-in components and custom styled lines](0021-components-and-styled-lines.md) with references to separately registered actions.

Rust owns layout, clipping, terminal output and [reuse of the returned view](0048-reuse-live-views.md). It manages focus and [routes local actions](0022-scoped-ui-actions.md) to the focused component. The extension decides how to handle each action using its current state.

## Consequences

In [Work Dock](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/frontend.md#work-dock-after-a-row-moves), Inspect reads the current selection and leaves it unchanged. With no selection, it does nothing. The dock decides how to update selection when a job disappears.

A composite widget coordinates its own children. A section that needs independent placement and refresh can [register separately](0024-widget-ordering.md). The exact Luau helpers, component catalog and focus handling for multiple controls inside one widget remain open.
