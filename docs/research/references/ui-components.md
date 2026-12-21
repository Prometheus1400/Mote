# Where plugins need control over layout

**Source walkthrough and focused Pi checks · 2026-12-17** · [Mote design options](../ui-components.md)

We inspected the local dotfiles repository at `bb4747e71d1082b91a309bd5cd9b698f41627407`. Local paths below are relative to `.pi/agent/extensions/`. We also read pinned Yazi source and WezTerm documentation on 2026-12-17 without building either project. The examples test the proposed boundary. They do not prescribe Mote’s appearance.

## Quiet Transcript

`quiet-transcript/summary.ts` lines 373–414 measure a group, keep failure counts visible, drop timing when space runs out and move nested tools to indented rows when needed. The test in `.pi/tests/quiet-stability.test.ts` lines 126–178 checks 160, 64 and 24 columns, including a tool name with wide characters. The key capability is choosing *which information survives* at a given width.

The footer composes sections supplied by other plugins (`footer/api.ts` lines 14–20 and `footer/index.ts` lines 154–184). A narrow custom component can also be a chart. In `stock.ts` lines 63–75 and 109–126, the plugin samples data to the available width and returns a sparkline as text.

## Work Dock and side questions

`work-dock/index.ts` lines 127–185 track selection, run an asynchronous inspection and restore focus. The widget checks Enter directly to inspect a row and forwards Ctrl+C and Ctrl+D to the editor after closing. In `btw/popup.ts` lines 161–204, the popup handles keyboard and mouse input and reserves room for the editor as height shrinks. These cases need interaction and focus management independently of the drawing method.

## Two other Lua hosts

- [Yazi’s status component](https://github.com/sxyazi/yazi/blob/2e93ed7c780a6dbb134077b75c4e710161e8fbd6/yazi-plugin/preset/components/status.lua#L138-L149) measures a section and arranges styled lines with other elements. [Rust supplies the area and paints the returned elements](https://github.com/sxyazi/yazi/blob/2e93ed7c780a6dbb134077b75c4e710161e8fbd6/yazi-fm/src/renderer.rs#L35-L59). This shows how Lua layout decisions and Rust drawing can coexist.
- WezTerm’s [tab title callback](https://github.com/wezterm/wezterm/blob/d8534fdfc9c359c2053c0cc331fadabfaf2570f9/docs/config/lua/window-events/format-tab-title.md#L66-L84) receives a width and can return text or formatting items. It falls back to a default on error. Its [synchronous execution](https://github.com/wezterm/wezterm/blob/d8534fdfc9c359c2053c0cc331fadabfaf2570f9/docs/config/lua/window-events/format-tab-title.md#L5-L15) illustrates the risk of running slow plugin work while drawing.

## Local checks

From the dotfiles checkout’s `.pi/` directory, using Node v26.11.1, macOS 27.2.1 arm64 and Pi TUI and coding-agent packages 1.10.0, run the following.

```sh
node --test --test-name-pattern='codemode stacks distinct|out-of-order completions|up moves to the first row|the popup stays within narrow|scroll position is shown at both edges|the footer renders published sections|session row drops statuses' tests/quiet-stability.test.ts agent/extensions/work-dock/test/roster.test.ts tests/btw.test.ts agent/extensions/footer/test/footer.test.ts
```

Six of seven tests passed. The failure at `tests/btw.test.ts:323` concerns a 50-column popup. The test expects `alt+c`. Pi returned `option+c` on macOS. The hints then occupied 46 cells instead of 43, exceeding the 44 available. The plugin dropped the scroll hint as its priority rule directs (`btw/popup.ts` lines 141–152, 197–209 and 233–234). The later short-height assertions in this test did not run. No dotfiles were changed.

This illustrates why extensions need the actual key labels and the same width measurement as the host. These checks do not establish the performance or feasibility of a Rust–Luau UI.
