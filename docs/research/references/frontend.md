# How Codex and Pi update a terminal transcript

**Source walkthrough · 2026-12-17** · [Mote frontend proposal](../terminal-rendering.md)

We traced the inline paths in [openai/codex 16dc7ef](https://github.com/openai/codex/commit/16dc7ef1e1e334790a685683969d64c4190d66e7) and [earendil-works/pi 01ff087](https://github.com/earendil-works/pi/commit/01ff087bc6b839e10ddb984d2d59cb1ded8a0245). We read those revisions without building them. The local Pi tests and component counts below use installed packages. Documentation accessed 2026-12-17.

## Codex — leave stable rows with the terminal

The Rust TUI [sends typed turn requests](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/app_server_session.rs#L2487-L2510) and [receives events](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/app_server_session.rs#L1304-L1333). These roles can guide an in-process Mote interface without deciding on transport.

In inline mode the [stream controller](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/streaming/controller.rs#L1-L26) separates stable output from the part that can still change. A new table row can widen a column, so the table stays mutable while earlier prose can move on. The TUI [queues history lines](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/tui.rs#L1455-L1490) and [inserts them above the viewport](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/tui.rs#L1615-L1653).

The terminal owns emitted rows. Codex keeps [source for reflow](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/transcript_reflow.rs#L1-L18) and can [work backward from recent cells](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/app/resize_reflow.rs#L643-L677) when a row limit applies. Resize and ordinary frames have different costs. [Ratatui’s inline API](https://docs.rs/ratatui/0.30.2/ratatui/struct.Terminal.html#inline-viewport) offers insertion above the live area. Mote still needs to test terminal behavior before choosing an implementation.

## Codex — opening the full transcript

We checked the [Ctrl+T reader](https://github.com/openai/codex/blob/1009efd55b938f3e7c7e04d2ca19e4e54b2d389d/codex-rs/tui/src/chatwidget.rs#L6-L17) separately against the installed CLI’s version, 0.178.0 (commit `1009efd`, source inspected 2026-12-17). This is a source trace, with no timing measurements.

In inline mode, [opening the reader](https://github.com/openai/codex/blob/1009efd55b938f3e7c7e04d2ca19e4e54b2d389d/codex-rs/tui/src/app_backtrack.rs#L204-L245) normally switches to the alternate screen and copies a vector of shared references to loaded history cells. Copying the list scales with the number of loaded cells. Fullscreen mode switches the existing viewport to detailed presentation.

The reader [works backward from the end](https://github.com/openai/codex/blob/1009efd55b938f3e7c7e04d2ca19e4e54b2d389d/codex-rs/tui/src/transcript_view.rs#L937-L1001) to fill the initial view, [paints the visible rows](https://github.com/openai/codex/blob/1009efd55b938f3e7c7e04d2ca19e4e54b2d389d/codex-rs/tui/src/transcript_view.rs#L414-L459) and [caches nearby layouts](https://github.com/openai/codex/blob/1009efd55b938f3e7c7e04d2ca19e4e54b2d389d/codex-rs/tui/src/transcript_view/layout.rs#L1-L16). [Closing the inline reader](https://github.com/openai/codex/blob/1009efd55b938f3e7c7e04d2ca19e4e54b2d389d/codex-rs/tui/src/app_backtrack.rs#L248-L280) restores the normal screen and inserts any deferred lines. [Rebuilding scrollback after resize](https://github.com/openai/codex/blob/1009efd55b938f3e7c7e04d2ca19e4e54b2d389d/codex-rs/tui/src/app/resize_reflow.rs#L1-L18) is a separate operation.

## Pi — let plugins define how a call looks

Pi’s [interactive mode](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L3866-L3911) tracks pending tools by call ID, updates the corresponding component and requests a frame. A child call can be represented inside its parent. Plugins can supply [call and result components](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/types.ts#L708-L727) and [status text or widgets](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/types.ts#L191-L222).

Pi [reuses unchanged child output](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/tui/src/tui.ts#L450-L507). Finding that reusable output still visits the children. Its [main-screen renderer](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/tui/src/tui-main-screen.ts#L207-L237) walks the rendered rows and reuses prepared lines where possible. [Width changes](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/tui/src/tui-main-screen.ts#L431-L445) trigger a full redraw.

## Local Pi extensions — separate progress from the final record

We inspected `.pi/agent/extensions/` in the dotfiles checkout at `bb4747e71d1082b91a309bd5cd9b698f41627407`. Quiet Transcript uses a call store per transcript and caches completed rows (`quiet-transcript/tool-rows.ts`, lines 9–30 and 83–103). The working widget updates independently (`quiet-transcript/working.ts`, lines 52–91). [Code Mode child outcomes](code-mode.md#configured-pi-transcript) illustrate why the UI needs structured details. A separate adapter decorates existing messages (`native-transcript/insertion.ts`, lines 32–100).

From `.pi/`, `node --test tests/quiet-stability.test.ts tests/native-transcript.test.mjs` passed 21 tests with Node v26.11.1 and Pi TUI and coding-agent packages 1.10.0. One test exercised 30 calls against a mock terminal and checked for no additional full redraw or scrollback clear. A [separate component count](../../../experiments/03-inline-terminal-rendering/README.md) found 10,000 unchanged render calls for a 40-byte terminal update. Both results can hold at once.

Two cases in `tests/quiet-stability.test.ts` show three calls sharing a row across assistant messages (lines 57–67) and a visible reply or persistent tool separating groups (lines 86–99). Both passed again with `node --test --test-name-pattern='back-to-back calls|a reply between calls' tests/quiet-stability.test.ts`. These cases inform [Mote’s grouping rule](../../decisions/0020-live-tool-groups.md).
