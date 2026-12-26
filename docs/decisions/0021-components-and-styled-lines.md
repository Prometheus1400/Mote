# 0021. Combine built-in components with custom styled lines

Status: Accepted. [0081](0081-rebuildable-terminal-output.md) supersedes the resize rule for committed summaries as of 2026-12-23.
Date: 2026-12-17
Decision maker: Kaleb

## Context

A [live tool group](0020-live-tool-groups.md) can show counts, timing and failures on one line. When space runs out, the extension knows which details to keep. For example, it can drop timing and move counts to a second line while keeping failures next to the title.

## Decision

Bundled and third-party Luau extensions can mix built-in components and custom lines of styled text in the same view. Rust assigns space and exposes the same text measurement it uses for drawing. Luau chooses the content and line breaks of custom lines. Rust renders both kinds of content together, clips overflow and owns all terminal writes.

## Consequences

A plugin can place a sparkline between a standard heading and list. Restricting plugins to built-ins would require Mote to anticipate each layout. A grid with per-cell drawing would require additional rules for resizing and text selection. The [examples we reviewed](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/ui-components.md) fit the simpler line interface.

Extensions are responsible for fitting their custom lines. Once a summary [enters scrollback](0019-immutable-scrollback-and-transcript-viewer.md), resizing leaves it alone. [Experiment 03](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#03-inline-terminal-rendering) will check narrow layouts, wide characters and overflow.

[Decision 0022](0022-scoped-ui-actions.md) assigns focus and shortcut routing to the frontend. The component catalog and Luau API remain open.
