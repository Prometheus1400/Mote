# Who decides where an extension appears?

**Widget ordering and bundled widgets accepted · Other areas proposed · 2026-12-17** · [Pi, Codex and local findings](references/ui-layout.md) · [Component contract](ui-components.md)

[Decision 0024](../decisions/0024-widget-ordering.md) lets a Luau extension order independently registered widgets within a Mote area. The layout below illustrates one possible arrangement.

## Compare the same busy turn

Read each column from top to bottom. Empty areas collapse. The examples show possible content, with borders and spacing omitted.

| Stock Pi | Local Pi extensions | Codex inline |
| --- | --- | --- |
| Conversation | Conversation | Live transcript |
| Pending messages | Goal, references and activity | Working status |
| Status or embedded indicator | Turn summary or working line | Approvals and pending input |
| Widgets above editor | Custom queue widget | Suggestions when open |
| Editor | Editor | Composer |
| Widgets below editor | Work Dock | Footer hints and status |
| Footer | Custom footer | |

[Pi](references/ui-layout.md#pi-fixes-the-outer-order) supplies two general widget areas. [Codex](references/ui-layout.md#codex-fixes-the-structure-and-adapts-it-to-available-space) makes more of these choices in Rust, including which hints give way as the draft grows. Both keep the overall structure under host control.

The [local Pi check](../../experiments/03-inline-terminal-rendering/widget-order.md) exposed a second decision. Replacing the goal widget moved it below the queue in stock Pi. The local layout helper kept it first. Giving plugins a place to render solves only half the problem.

## Proposed Mote layout

```text
Startup header and committed conversation      terminal scrollback
─────────────────────────────────────────────────────────────────
Streaming reply or active tool group           live transcript
Goal · Finish search                          above composer
PR #42 · Checks passing
Working · 2 reads
Queued · Run the tests
› Draft a changelog entry                     composer
2 agents · 1 process                          below composer
Model · Context · Branch                      footer
```

These are example contents. Mote would know where the above-composer area belongs. It would have no built-in concept of a PR row or a Work Dock.

- **Transcript.** Extensions supply presentations for recorded items and live groups. Rust owns sequence and [commit to scrollback](../decisions/0019-immutable-scrollback-and-transcript-viewer.md). The startup header scrolls away with the conversation.
- **Above and below the composer.** Multiple widgets can coexist. The [working indicator and queue preview](../decisions/0025-working-and-queue-widgets.md) start above the composer and follow the same ordering rules as other widgets.
- **Composer and footer.** Each has one active implementation. A footer can collect status contributions from many extensions. A temporary picker could occupy the composer area and return the draft and focus on close.
- **Overlays and fullscreen views.** A side question can cover part of the UI. The transcript viewer uses a separate screen. Neither adds a permanent row. Whether to expose arbitrary fullscreen views to extensions remains open.

Rust would allocate space, keep the draft usable on short terminals and use the same positions for drawing and mouse input. Luau would compose each contribution using [components and styled lines](../decisions/0021-components-and-styled-lines.md). Empty widgets would use no rows.

## How much control should an area allow?

| Choice | Can the user keep queued input next to the draft? | Cost |
| --- | --- | --- |
| Fixed areas, insertion order | Only if the queue happens to come last | Replacing a widget can change its location. |
| **Fixed areas, stable configurable order** | Yes. Set the queue last and preserve each widget’s place on updates. | Contributions need stable identities and a default position for newcomers. |
| Extension controls the entire layout | Yes. It can also put the queue beside the editor. | The host and layout extension must coordinate transcript boundaries, focus, sizing and mouse positions. |

## Who orders independent widgets?

A meta widget can collect cooperating providers and manage them as one unit. Work Dock needs this for a shared selection across processes and agents. Other widgets can appear before or after that unit.

Suppose the goal and working indicator are children of one meta widget. An [independent PR widget](references/ui-layout.md#local-pi-extensions) cannot land between those children unless it joins the meta widget. With area ordering, all three register separately and the layout extension can put ordinary contributions between the goal and working indicator. Work Dock can still manage its own children.

## What if the queue disappears?

Suppose a tool is running with one follow-up waiting. Hide the queue preview and replace the working indicator with a detailed tool summary. The tool keeps running and the follow-up remains queued. If the session delivers it while the preview is hidden, restoring the preview shows an empty queue. The widget never needs to replay delivery events.

The exact default order and short-terminal policy remain open. [Decision 0026](../decisions/0026-composer-editing-behavior.md) keeps the draft in Rust and lets Luau replace editing behavior. [Experiment 03](../../experiments/README.md#03-inline-terminal-rendering) proposes a check for placement and resizing.
