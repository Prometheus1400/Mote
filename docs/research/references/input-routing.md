# How Pi, Codex and Neovim route composer input

**Source walkthrough and local observations · 2026-12-18** · [Design question](../input-routing.md)

We read the linked revisions on 2026-12-18. The local checks exercised installed Pi editors and Neovim. We did not run Codex or interrupt a live agent.

## Pi and the local jj mapping

In earendil-works/pi at `01ff087`, [CustomEditor](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/components/custom-editor.ts#L88-L125) checks extension shortcuts first. While suggestions are open it sends the interrupt key to the [base editor](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/tui/src/components/editor.ts#L813-L841), which can dismiss the menu. Otherwise [the application callback](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L3319-L3346) can abort streaming or a shell command.

In lajarre/pi-vim at `3011576`, [the outer editor](https://github.com/lajarre/pi-vim/blob/3011576e49ef21a60a47ea341619f4e53bbc5672/index.ts#L1738-L1770) handles Escape in Insert mode itself. In our [isolated check](../../../experiments/03-inline-terminal-rendering/composer.md), the first Escape left Insert mode, the second dismissed suggestions and the third reached the callback. The standard Pi editor reached it on the second press.

In the [dotfiles checkout](composer.md#local-composer-additions) at `bb4747e71d1082b91a309bd5cd9b698f41627407`, `.pi/agent/keybindings.json` leaves Escape alone. Under `.pi/agent/extensions/composer/`, `config.ts` lines 31–39 default to `jj` within 250 ms. In `vim-escape.ts` lines 18–80 a terminal listener tracks mode and focus, holds the first key and turns a matching pair into Escape before editor dispatch. The isolated check starts at the editor, downstream of this listener.

## Codex

In openai/codex at `16dc7ef`, [the bottom pane](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/mod.rs#L1057-L1138) routes input to the active view. Its [interrupt check](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/mod.rs#L2033-L2041) requires a running task and excludes active popups and Escape needed by Vim Insert mode. The [composer](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/chat_composer.rs#L2117-L2135) dispatches by popup type. The [file menu](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/chat_composer.rs#L2299-L2339) remembers the dismissed token and can apply a selected path on Tab or Enter. This gives Rust direct knowledge of both popups and Vim.

## Neovim

In neovim/neovim at `f330de5`, the [Insert help](https://github.com/neovim/neovim/blob/f330de5e5ddab1b64555c72bc0862b1287f39f54/runtime/doc/insert.txt#L1371-L1385) distinguishes a highlighted match from one already inserted. [Completion keys and mappings](https://github.com/neovim/neovim/blob/f330de5e5ddab1b64555c72bc0862b1287f39f54/runtime/doc/insert.txt#L1413-L1452) show how Enter depends on that state and how a mapping can inspect `pumvisible()`.

On macOS arm64 with Neovim 0.12.6, both Escape and Ctrl+E closed the menu and kept the typed `t`. Escape returned to Normal and Ctrl+E stayed in Insert. No candidate was selected. To reproduce, save the following as `probe.lua` and run `nvim --headless -u NONE -i NONE -n --noplugin -l probe.lua`. The command prints mode, menu visibility and text immediately after each key.

```lua
vim.o.completeopt = "menuone,noselect"
vim.keymap.set('i', '<F5>', function()
  vim.fn.complete(1, { 'test', 'time' })
  assert(vim.fn.pumvisible() == 1)
end)
for _, key in ipairs({'<Esc>', '<C-E>'}) do
  vim.api.nvim_buf_set_lines(0,0,-1,false,{''})
  vim.api.nvim_feedkeys(vim.keycode('it<F5>' .. key .. '<Cmd>lua print(vim.fn.mode(), vim.fn.pumvisible(), vim.fn.getline(1))<CR>'), 'xt', false)
end
```
