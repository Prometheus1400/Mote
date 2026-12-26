# 0048. Reuse unchanged live views

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

A working indicator can animate many times between updates to a stock chart. Rebuilding every Luau view on each tick makes an unrelated widget part of the cost of animation. [The comparison](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/live-rendering.md) also considers tracking every value a view reads.

## Decision

Rust keeps the latest output of each independently registered live view. It asks for new content on first display and when a host input used by the view changes, such as available space, theme or focus. An extension requests a refresh when its own state changes what the view should show.

Combine pending refresh requests into a frame while preserving the order of session updates. Rust composes the live area from new and reused output and writes the resulting terminal changes. Retiring a view or reloading its extension releases the cached output.

## Consequences

A spinner can advance without calling the chart renderer. An extension that changes private data without requesting a refresh can leave stale content on screen. The [author example](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/frontend.md#when-your-extension-needs-a-refresh) shows where to request it.

A composite widget manages its own children. Reordering preserves [widget identity](0024-widget-ordering.md). Content committed to [native scrollback](0019-immutable-scrollback-and-transcript-viewer.md) leaves the live rendering path. The exact API and frame timing remain open.
