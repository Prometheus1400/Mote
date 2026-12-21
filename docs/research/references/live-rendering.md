# How a spinner tick reaches the terminal

**Source walkthrough · 2026-12-18** · [Mote options](../live-rendering.md)

We traced ordinary inline text frames at the pinned revisions below. We also inspected the two local Pi widgets with `git show`. The only measurements cited here come from the existing Pi fixture. This review did not run or time the renderers.

## Codex schedules frames and caches selected measurements

In openai/codex at `16dc7ef1e1e3`, the [status row](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/status_indicator_widget.rs#L366-L390) requests a future frame when animation is enabled. [Incoming assistant text](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/chatwidget/streaming.rs#L883-L919) goes through the stream controller. A change to the live text can request a redraw. The [frame scheduler](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/tui/frame_requester.rs#L97-L140) combines requests, keeps the earliest allowed deadline and preserves requests made in response to the draw.

The [chat layout](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/chatwidget/rendering.rs#L329-L376) combines the active transcript cell, auxiliary cells and bottom pane. The [active cell renderer](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/chatwidget/rendering.rs#L592-L663) can reuse height calculations keyed by identity, revision, width, render mode and theme revision. It still requests display lines when painting. The [terminal draws into a buffer](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/custom_terminal.rs#L409-L429) and [compares it with the previous frame](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/custom_terminal.rs#L480-L482).

**Reuse candidate.** Adapt the [deadline limiter](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/tui/frame_rate_limiter.rs#L15-L36) and [burst test](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/tui/frame_requester.rs#L214-L245). The test also checks that a later request survives. Mote can choose its frame limit independently. Codex’s height cache illustrates why a cached measurement and cached extension output are separate choices.

## Pi reuses lines after visiting components

In earendil-works/pi at `01ff087bc6b8`, the [generic loader](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/tui/src/components/loader.ts#L77-L100) advances its animation and requests rendering. [Assistant updates](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L3768-L3818) also request rendering. The [scheduler](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/tui/src/tui.ts#L1266-L1295) combines pending requests.

The [container](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/tui/src/tui.ts#L460-L508) visits children and can reuse their previous output. The main-screen renderer [reuses prepared rows](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/tui/src/tui-main-screen.ts#L207-L232), [finds the changed range](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/tui/src/tui-main-screen.ts#L456-L485) and [writes that range](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/tui/src/tui-main-screen.ts#L580-L609) on the ordinary update path.

The [local Pi 1.10.0 fixture](../../../experiments/03-inline-terminal-rendering/README.md) changed one live row below 10,000 unchanged mock components. Their render methods ran 10,000 times. The mock terminal received 40 bytes. This establishes the cost in visits for that fixture. It gives no latency estimate for Luau.

## Two widgets from the local Pi setup

At dotfiles revision `bb4747e71d1082b91a309bd5cd9b698f41627407`, we inspected two files under `.pi/agent/extensions/`.

- `quiet-transcript/working.ts` lines 52–91 check the working row every 80 ms while active. An unchanged string skips widget replacement.
- `stock.ts` lines 8 and 109–144 default to refreshing data every 60 seconds. Drawing samples the chart at the available width. Fetching data happens separately.

These intervals illustrate independent refresh needs. They do not establish how often those two widgets actually ran together.

## Ratatui can compare fully composed frames

We matched the installed ratatui-core 0.1.2 files against ratatui/ratatui at `e665c36cb147`. [Drawing](https://github.com/ratatui/ratatui/blob/e665c36cb14752a61cd777fbd06dbef8474f2add/ratatui-core/src/terminal/render.rs#L189-L205) invokes the render callback before applying the buffer. [Flushing](https://github.com/ratatui/ratatui/blob/e665c36cb14752a61cd777fbd06dbef8474f2add/ratatui-core/src/terminal/buffers.rs#L97-L124) sends the difference between the previous and current buffers to the backend. Swapping resets the next drawing buffer. Mote can paint every live view into that buffer using cached output and still avoid asking every Luau extension to rebuild its view.
