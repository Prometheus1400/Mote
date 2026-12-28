# 0088. Expand tool output in place instead of in an alternate-screen viewer

Status: Accepted (2026-12-26); the alternate-screen viewer code, its keys and `/viewer` were removed in the same change (2026-12-26)
Date: 2026-12-26
Decision maker: Kaleb

Supersedes the viewer as the route to full tool output in [0019](0019-immutable-scrollback-and-transcript-viewer.md), and the separate-viewer rule in [0081](0081-rebuildable-terminal-output.md).

## Context

Full tool output lived in an alternate-screen viewer (Ctrl+T or F2). The viewer had its own paging, search and raw mode, and it kept the terminal's native scrollback out of reach while open. [Decision 0081](0081-rebuildable-terminal-output.md) already redraws the transcript from source on resize and `/reload`, so the same replacement can show more or less detail without a second screen.

## Decision

- **Ctrl+O** switches the whole transcript between collapsed and expanded. It requests the same replay a resize or `/reload` uses, so the normal screen is redrawn with its native scrollback. The default is wired like `external-editor` (Ctrl+G): a global action named `toggle-expanded` replaces the key when a plugin registers it.
- **Expanded rendering** passes `expanded = true` to native tool groups, to the Lua `tool_group` context and to custom detail renderers. Each call shows at most 500 rows, with the cut announced. The open (live) group and later live output follow the current mode. The draft, cursor, queue, streaming and the current turn are untouched.
- **Budgets.** Collapsed replay keeps its budget (1000 rows, 256 KiB of source). Expanded replay has 4000 rows and 2 MiB of source, so one large result cannot evict the conversation. The newest part of the session is kept.
- **History.** When older records are left out, the notice reads `older messages hidden · /history <n> or /history all`. `/history n` redraws with the newest `n` records. `/history all` redraws up to 5000 records and names that cap in the notice. Both keep the current mode, and the depth resets when the session changes.
- **Hints.** `(ctrl+o to expand)` appears only in collapsed output.

## Consequences

- A redraw replaces the terminal's scrollback. Text above the transcript that the terminal kept from before Mote started is lost too. This is the same cost a resize already has.
- Viewer search and raw mode are dropped in favour of the terminal's own scrolling and search. Raw arguments and results are not available as a separate view.
- Older history beyond the replay caps needs `/history`. There is no paging through a second screen.
- Expanded replay is slower than collapsed replay. Its cost is measured in [transcript expansion](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/transcript-expansion.md).
- The alternate-screen viewer and `/viewer` are removed. Public API removed: `InputEvent::OpenViewer`, `Effect::{EnterViewer, Viewer, ExitViewer}`, `WriteKind::{Viewer, EnterViewer, ExitViewer}`, the viewer methods of `OutputSink`, `ViewerState`, `ToolHistoryViewer`, `HelpFocus::Viewer`, the `viewer` field of the Lua UI snapshot, and the keyboard argument of `restore_terminal_output`. F2 shares the `toggle-expanded` action with Ctrl+O; registering the action replaces both. Ctrl+T toggles [readable thinking](../design/frontend.md#streaming-replies) separately.
- Viewer tests were ported to the transcript where their subject still matters (detail hook order, large results, child rows, sanitising, pointer capture, rebinding) and dropped where the subject is gone (viewer paging, viewer search and raw mode). The mapping is in the [expansion research note](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/transcript-expansion.md#viewer-removal).
