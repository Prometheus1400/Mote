# How much of the frontend should extensions control?

**Transcript views, grouping and streaming accepted · Extension API proposed · Updated 2026-12-18** · [Codex, Pi and local extension evidence](references/frontend.md)

**I’d let extensions design individual views while Rust owns the terminal and the order of the transcript.** A plugin could show a checklist, render a diff or combine the child calls of one Code Mode request. Scrolling, resizing and updating a spinner should still work without asking every plugin to redraw its old results.

## Follow one checklist update

A tool marks a second task complete. The model needs a tool result, the user wants a live count and the session may need to restore the list tomorrow. Those are three uses of the same change.

| Component | Proposed contract |
| --- | --- |
| Session runtime | Accept the result and make ordered updates available to clients. Identify the turn, tool call and parent where applicable. Own cancellation and completion. |
| Tool extension | Implement the operation and return the result. Use [extension history entries](../decisions/0004-extension-history-entries.md) for checklist state that must survive resume. The tool works headlessly. |
| UI extension | Turn the update into a view such as “2 of 3 complete”. It can supply a tool-specific result view and a separate live count. |
| Rust frontend | Route input, request views as needed, lay them out and write terminal output. Keep a usable default if the custom view is absent or fails. |

If the count later becomes “3 of 3”, only the live count changes. The earlier result still describes the second task. A headless client can consume the same outcome without mounting a widget.

## Where should customization stop?

| Option | What a plugin can do | Main cost |
| --- | --- | --- |
| A. Fill predefined fields | Supply a label, status, summary or diff using layouts built into Mote. | A new kind of result view may require a Rust change. |
| **B. Supply components in areas managed by Mote** | Design a tool result, group consecutive calls or supply a widget. Mote owns placement, input routing and when a group leaves the live display. | We need a public way to describe a group and request updates. |
| C. Replace the transcript layout | A plugin controls composition across the entire transcript. Rust still owns terminal writes. | A plugin can depend on old messages. Mote needs rules for revisiting content already in scrollback. |

[Decision 0020](../decisions/0020-live-tool-groups.md) requires support for grouping across model responses. The [local Pi extensions](references/frontend.md#local-pi-extensions--separate-progress-from-the-final-record) illustrate the use case. [Decision 0021](../decisions/0021-components-and-styled-lines.md) allows built-in components and custom styled lines in the same view. [Decision 0022](../decisions/0022-scoped-ui-actions.md) scopes actions to the focused component by default and allows explicit global actions.

The [placement proposal](ui-layout.md) compares fixed areas with control over the entire layout.

## What stays live?

[Decision 0019](../decisions/0019-immutable-scrollback-and-transcript-viewer.md) keeps the composer, active tools, status widgets and unfinished text in the live area. Move stable content into native scrollback in order. For example, commit the paragraph before a streaming Markdown table and hold the table until later rows can no longer widen its columns.

Suppose a plugin groups reads during one turn. The inline view could evolve like this.

| Event | Live group | New scrollback |
| --- | --- | --- |
| First response requests two reads | `read 2` | None |
| Second response requests two more | `read 4` | None |
| Third response requests one more | `read 5` | None |
| Assistant starts a visible reply after the reads | Closed | `read 5` once, before the reply |

A tool presented separately also closes the group, as does turn completion or cancellation. Once committed, the summary leaves routine updates. The separate viewer can expand it into individual recorded calls without executing them again.

Like [Codex’s full transcript reader](references/frontend.md#codex--opening-the-full-transcript), the alternate-screen viewer lays out visible entries on demand. Closing it restores the inline view and catches up on new output. The [frontend contract](../design/frontend.md) supports paged history. [Decision 0047](../decisions/0047-streaming-markdown.md) keeps printed blocks visible and marks interruptions before a retry. Viewer cache limits remain open.

The [live rendering comparison](live-rendering.md) distinguishes building a Luau view, composing the live area in Rust and writing terminal changes.

## How to check the boundary

In an [isolated Pi check](../../experiments/03-inline-terminal-rendering/README.md), updating one live row visited all 10,000 unchanged components despite writing only 40 bytes. For Mote, hold the live area constant and count visits to committed entries, Luau callbacks, terminal bytes and frame time separately. An ordinary spinner tick should visit zero committed entries. Measure resize and resume separately.

[Experiment 03](../../experiments/README.md#03-inline-terminal-rendering) also covers Unicode, scrolling, selection and interrupted output in real terminals and multiplexers. No Mote renderer has been built or timed.
