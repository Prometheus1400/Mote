# 0019. Leave native scrollback intact and open details in a separate viewer

Status: Partially superseded by [0081](0081-rebuildable-terminal-output.md) on 2026-12-23. The viewer decision stands; the prohibition on rebuilding committed rows does not.

Note (2026-12-26): the viewer as the route to full tool output is superseded by [0088](0088-in-place-expansion.md); Ctrl+O expands in place.
Date: 2026-12-17
Decision maker: Kaleb

## Context

A compact tool group is useful while following a turn. Later, the user may want to inspect each call. Expanding old rows inline would require rewriting terminal history and could disturb a user reading or selecting earlier output.

## Decision

The frontend provides two views of the same conversation.

| View | Contract |
| --- | --- |
| Inline terminal | Keep unfinished output, active groups, widgets and the composer live. Commit stable output to native scrollback in order. Mote never rewrites committed rows, including on resize. The terminal controls their wrapping and retention. |
| Transcript viewer | Open a separate alternate-screen view for search, navigation and expanding groups. Lay out entries on demand around the visible portion. Use recorded data without running tools again. |

Closing the viewer restores the inline view. If work continued while the viewer was open, show new output in order without replaying previously committed rows.

## Consequences

The same group can have a compact inline rendering and a detailed viewer rendering. An extension can update a group while it is live. After commit, expanding it changes only the viewer. Details are limited to what the session retained, including [compact Code Mode child outcomes](0011-code-mode-results.md).

[Codex’s reader](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/frontend.md#codex--opening-the-full-transcript) demonstrates on-demand layout. Mote leaves native resize reflow to the terminal even where Codex would rebuild scrollback. The grouping API, history access strategy and cache limits remain open.

[Experiment 03](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#03-inline-terminal-rendering) will check that opening, scrolling, resizing and closing the viewer preserve the inline transcript and avoid duplicate output.
