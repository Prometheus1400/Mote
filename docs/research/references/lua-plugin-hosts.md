# Which Lua plugins share an interpreter?

**Source comparison · 2026-12-17** · [Mote’s VM options](../rust-luau-boundary.md#what-changes-for-an-extension-author)

Neovim and WezTerm share a Lua state across ordinary plugins. They differ in how long that state lives. Yazi creates new states for some jobs. mpv gives each loaded script its own state and thread.

We traced interpreter creation, plugin entry and state lifetime in the linked upstream revisions. We read source and documentation on 2026-12-17 without running the applications or measuring performance. Here a VM means an independent interpreter state. A coroutine can pause and resume within one VM.

## Neovim — one main editor state

Neovim [creates its main Lua state](https://github.com/neovim/neovim/blob/f330de5e5ddab1b64555c72bc0862b1287f39f54/src/nvim/lua/executor.c#L1009-L1045) and uses it when [sourcing Lua files](https://github.com/neovim/neovim/blob/f330de5e5ddab1b64555c72bc0862b1287f39f54/src/nvim/lua/executor.c#L2087-L2094). Within that state, [module lookup](https://github.com/neovim/neovim/blob/f330de5e5ddab1b64555c72bc0862b1287f39f54/runtime/doc/lua.txt#L194-L212) takes the first matching module and caches the result. Two plugins asking for `require("helpers")` can therefore get the same table. [Requiring it again](https://github.com/neovim/neovim/blob/f330de5e5ddab1b64555c72bc0862b1287f39f54/runtime/doc/lua-guide.txt#L171-L178) ordinarily reuses that table.

[Explicit worker threads](https://github.com/neovim/neovim/blob/f330de5e5ddab1b64555c72bc0862b1287f39f54/runtime/doc/lua.txt#L583-L594) get separate interpreters without direct editor access. For ordinary [event loop callbacks](https://github.com/neovim/neovim/blob/f330de5e5ddab1b64555c72bc0862b1287f39f54/runtime/doc/lua.txt#L477-L492), plugins schedule most editor operations back onto the main loop.

## WezTerm — plugins share a configuration

WezTerm [creates a Lua context when evaluating a configuration file](https://github.com/wezterm/wezterm/blob/d8534fdfc9c359c2053c0cc331fadabfaf2570f9/config/src/config.rs#L1143-L1156). Its [context constructor](https://github.com/wezterm/wezterm/blob/d8534fdfc9c359c2053c0cc331fadabfaf2570f9/config/src/lua.rs#L211-L217) calls `Lua::new()`. [Plugin loading](https://github.com/wezterm/wezterm/blob/d8534fdfc9c359c2053c0cc331fadabfaf2570f9/lua-api-crates/plugin/src/lib.rs#L187-L205) uses the caller’s existing `require`.

After a successful reload, WezTerm [publishes the new context](https://github.com/wezterm/wezterm/blob/d8534fdfc9c359c2053c0cc331fadabfaf2570f9/config/src/lib.rs#L611-L623). A [main-thread callback](https://github.com/wezterm/wezterm/blob/d8534fdfc9c359c2053c0cc331fadabfaf2570f9/config/src/lib.rs#L261-L277) takes a reference to the latest context. Configuration may run several times on different threads. [`wezterm.GLOBAL`](https://github.com/wezterm/wezterm/blob/d8534fdfc9c359c2053c0cc331fadabfaf2570f9/docs/config/lua/wezterm/GLOBAL.md#L11-L25) separately preserves selected data across reloads in the same process.

## Yazi — shared interactive state and separate jobs

[Synchronous plugin calls](https://github.com/sxyazi/yazi/blob/2e93ed7c780a6dbb134077b75c4e710161e8fbd6/yazi-actor/src/app/plugin_do.rs#L35-L59) use the application’s shared Lua state. An asynchronous [entry job](https://github.com/sxyazi/yazi/blob/2e93ed7c780a6dbb134077b75c4e710161e8fbd6/yazi-runner/src/entry/entry.rs#L14-L39) [creates a fresh state](https://github.com/sxyazi/yazi/blob/2e93ed7c780a6dbb134077b75c4e710161e8fbd6/yazi-runner/src/runner.rs#L11-L25). To reach shared state, [`ya.sync`](https://github.com/sxyazi/yazi/blob/2e93ed7c780a6dbb134077b75c4e710161e8fbd6/yazi-plugin/src/utils/sync.rs#L130-L155) transfers arguments, runs a callback in the application and transfers results back. The boundary follows the job. One plugin can use both paths.

## mpv — one state per loaded script

mpv’s [Lua loader](https://github.com/mpv-player/mpv/blob/af46702b0501c33c3affee36bd0b2ea871528b83/player/lua.c#L422-L475) creates a state, runs the script and closes the state on exit. Each script has [its own thread and event loop](https://github.com/mpv-player/mpv/blob/af46702b0501c33c3affee36bd0b2ea871528b83/DOCS/man/lua.rst#L75-L98). Scripts can [exchange messages](https://github.com/mpv-player/mpv/blob/af46702b0501c33c3affee36bd0b2ea871528b83/DOCS/man/lua.rst#L616-L625). This works for independently active clients of a player. A stuck script can still delay shutdown.

## Lune — a Rust and Luau reference

Lune [creates one Luau VM per runtime](https://github.com/lune-org/lune/blob/1608bcd453faa49090f3fc41a7b0b4121f5fc948/crates/lune/src/rt/runtime.rs#L63-L89) and gives its scheduler a handle to that VM. [Custom libraries](https://github.com/lune-org/lune/blob/1608bcd453faa49090f3fc41a7b0b4121f5fc948/crates/lune/src/rt/runtime.rs#L193-L220) can be loaded within it. This illustrates embedding and scheduling. It leaves the choice of how many Mote extensions belong in a runtime open.
