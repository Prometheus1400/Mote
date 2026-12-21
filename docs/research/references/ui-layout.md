# Who places the composer and its neighbors?

**Source walkthrough and local Pi checks · 2026-12-17** · [Design question](../ui-layout.md)

We read the linked files at [earendil-works/pi 01ff087](https://github.com/earendil-works/pi/commit/01ff087bc6b839e10ddb984d2d59cb1ded8a0245) and [openai/codex 16dc7ef](https://github.com/openai/codex/commit/16dc7ef1e1e334790a685683969d64c4190d66e7) on 2026-12-17. We traced ordinary interactive layouts without building either revision. Local checks use the installed Pi packages.

## Pi fixes the outer order

The [document](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L784-L790) contains the startup header, loaded resources and conversation. [Interactive mode](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L1126-L1150) mounts the document, pending messages, status, widgets above, editor, widgets below and footer in that order. In [fullscreen mode](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/chat-viewport.ts#L21-L45) the document scrolls and the remaining areas share a fixed dock. An editor can [embed the working indicator](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L2562-L2580), so a status container does not always mean a separate visible row.

Extensions can [add widgets or replace the header and footer](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/types.ts#L212-L233), [replace the editor](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/types.ts#L284-L309) and [publish status text to the footer](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L2554-L2560). An [inline dialog](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L2970-L2980) temporarily occupies the editor’s position. An [overlay](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L3263-L3284) is presented separately.

Within each widget area, Pi [removes the old key and inserts the replacement](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L2655-L2695), then [visits the map in insertion order](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L2748-L2776). Replacing a widget can move it. Updating an existing component’s own state does not require replacing it.

## Codex fixes the structure and adapts it to available space

In the ordinary inline path, [live transcript cells precede the bottom pane](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/chatwidget/rendering.rs#L329-L376). The [bottom pane](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/mod.rs#L2787-L2861) places activity before approval and pending-input previews. It [yields spacing and hints before content](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/mod.rs#L2870-L2920). The [composer layout](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/chat_composer/composer_layout.rs#L126-L153) reserves draft space and fits suggestions and footer hints around it.

The status line is a concrete example of local configuration. Codex [reads an ordered list of items](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/chatwidget/status_surfaces.rs#L477-L495) and [skips unavailable values](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/chatwidget/status_surfaces.rs#L215-L235). [Temporary views](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/mod.rs#L2749-L2786) can replace the usual pane or [draw over a backdrop](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/view_stack.rs#L1-L43). This is evidence for host layout behavior. The paths inspected do not establish a Pi-style extension API in Codex.

## Local Pi extensions

Paths below are relative to `~/dotfiles/.pi/agent/extensions/` at `bb4747e71d1082b91a309bd5cd9b698f41627407`.

- `composer-layout/index.ts` lines 31–97 mounts an empty widget below the editor, finds sibling containers by index and overrides rendering. It also maps mouse input to the new rows. `composer-layout/dock-spacing.ts` lines 5–61 rank goals, reference rows, activity, turn summaries, working status and queued input above the editor. `composer/queue.ts` lines 55–77 supply a custom queue widget.
- `goal/index.ts` lines 58–65 and `quiet-transcript/working.ts` lines 69–78 mark their widgets with placement roles. `session-prs/index.ts` lines 52–70 and `stock.ts` lines 110–127 simply request placement above the editor. The fallback in `composer-layout/dock-spacing.ts` lines 16–30 treats both as reference rows, after the goal and before the working line.
- `work-dock/index.ts` lines 105–233 places the roster below the editor. `footer/index.ts` lines 95–96 and 154–184 compose statuses and contributed sections in a replacement footer. `btw/index.ts` lines 46–61 use an overlay for a side question.
- `startup.ts` lines 81 and 114 and `composer-layout/header-fill.ts` lines 1–14 use spare rows to pin the composer to the bottom when enabled. This is a separate choice from widget order.

From `~/dotfiles/.pi/`, all 14 tests passed with Node v26.11.1, macOS 27.2.1 arm64 and Pi TUI and coding-agent packages 1.10.0. They cover ordering, spacing, composer decorators and roster input. The [replacement check](../../../experiments/03-inline-terminal-rendering/widget-order.md) isolates the behavior when a widget is replaced.

```sh
node --test tests/composer-layout-spacing.test.ts tests/composer-decorators.test.mjs agent/extensions/work-dock/test/roster.test.ts
```
