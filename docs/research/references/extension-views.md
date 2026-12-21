# What three Pi extensions need from a renderer

**Source walkthrough and focused checks · 2026-12-18** · [Mote alternatives](../extension-views.md)

We traced registration, rendering and input in the local dotfiles checkout at `bb4747e71d1082b91a309bd5cd9b698f41627407`. Paths below are relative to `.pi/agent/extensions/`. We also read the pinned upstream Pi and Codex files below without building those revisions.

## Quiet Transcript chooses what survives at narrow widths

`quiet-transcript/tool-rows.ts` lines 68–109 cache a settled row by call identity, view and other inputs including width and theme. In `call-renderer.ts` lines 59–97, one row represents the group and other members can return no lines. Expanded and collapsed views use different renderers.

In `summary.ts` lines 354–426, the grouped renderer counts nested calls and failures. It reserves space for failures, drops timing when necessary and can stack child counts under the parent. The choice of which detail to omit belongs to the extension. The host needs to provide consistent text measurement and preserve the individual call records.

## Work Dock keeps selection across updates

`work-dock/index.ts` lines 55–85 pair each provider ID with its row ID. When fresh rows arrive, the dock looks up the previously selected key in the new order. The current implementation falls back to an available index if the key disappears.

Lines 127–187 handle focus, navigation and inspection. Inspect captures the row and calls its provider asynchronously. Lines 190–228 build the visible window and take focus when opening. The selected job, owning widget and keyboard focus are three different pieces of information.

## The footer composes independently authored sections

`footer/api.ts` lines 6–33 let another extension publish a section with a stable ID and order. The footer collects and sorts sections. In `footer/index.ts` lines 95–117 and 141–184 it mounts sections, manages subscriptions, combines their output with the session row and forwards cleanup. One registered widget can compose other authors’ content while managing its own children.

## Two upstream patterns

- In earendil-works/pi at `01ff087bc6b8`, the [component interface](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/tui/src/tui.ts#L124-L155) puts rendering, optional keyboard and mouse handlers and cache invalidation on one object.
- In openai/codex at `16dc7ef1e1e3`, [UiNode](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/ui_tree.rs#L35-L115) describes nested elements such as rows, lists and styled text. Rust [prepares the tree](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/ui_tree/render.rs#L37-L57) and [retains layout for reuse](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/ui_tree/render/cache.rs#L15-L84). This is a display reference. Mote’s action routing is a separate design choice. Mote can consume in-process Luau values without adopting Codex’s JSON protocol.

## Local checks

Run from `~/dotfiles/.pi` on macOS 27.2.1 arm64 with Node v26.11.1 and installed Pi TUI and coding-agent packages 1.10.0.

```sh
node --test --test-name-pattern='codemode stacks distinct|out-of-order completions|up moves to the first row|x kills the selected row|the footer renders published sections|session row drops statuses' tests/quiet-stability.test.ts agent/extensions/work-dock/test/roster.test.ts agent/extensions/footer/test/footer.test.ts
```

Six tests passed. They covered nested summaries at 160, 64 and 24 columns, completion order, keyboard focus, duplicate stop requests against a mock provider, footer section ordering and cleanup, and status layout. The selection-on-reorder observation comes from source inspection. These checks exercise the Pi extensions. The [Mote contract](../../decisions/0049-declarative-extension-views.md) still needs implementation checks.
