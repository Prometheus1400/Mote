# 0081. Rebuild native terminal output from transcript source

Status: Accepted · 2026-12-23 · [Phase 9](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/implementation/terminal-reflow.md)

Note (2026-12-26): "The separate transcript viewer remains" no longer holds; [0088](0088-in-place-expansion.md) moves full tool output into the rebuilt transcript (Ctrl+O).

Decision maker: Kaleb

Supersedes the committed-row rule in [0019](0019-immutable-scrollback-and-transcript-viewer.md) and its application to custom summaries in [0021](0021-components-and-styled-lines.md). The separate transcript viewer remains.

## Context

In Rex, narrowing an 80-column pane to 50 columns expanded a three-exchange display from 19 to 28 rows. The text fit. The terminal wrapped the background cells of each padded user message. Redrawing only the composer also leaves old messages in the previous layout after `/reload`.

## Decision

Treat the terminal as a rendering destination. Rebuild the retained inline transcript, including native scrollback, after a resize settles, a successful `/reload` installs the new UI, or a different theme is confirmed. Keep routine updates incremental. Previewing a theme changes only live output.

Render from recorded entries and bounded frontend presentation state. Never turn a redraw into a session append, model request, tool invocation or second plugin setup. Preserve the [streaming contract](0047-streaming-markdown.md): a source range contributes once to the resulting transcript, even if the terminal has displayed it at several widths.

## Consequences

The terminal may drop a selection or move the reader during a rebuild. Replaying only the visible pane would leave malformed rows above it. Replaying an unlimited session on every resize would make long histories expensive. Use a bounded tail and keep older recorded entries accessible in the viewer.

Follow Codex: clear the pane’s visible output and saved rows before replay. This can remove shell output printed before launch, not the shell’s command history or the saved Mote session. In the [terminal probe](../../experiments/03-inline-terminal-rendering/replay_probe.py), clearing only the visible screen left duplicate transcript markers in Rex, tmux and WezTerm. Clearing both (`CSI 2 J`, `CSI 3 J`) left all 36 markers once, in order, after each resize.

For `TERM=dumb` or an embedder that disables scrollback purge, redraw only the newest rows that fit above the live frame. An unknown terminal can silently ignore `CSI 3 J`. In that case saved rows may contain duplicates; a successful write cannot confirm that the terminal honored the purge.
