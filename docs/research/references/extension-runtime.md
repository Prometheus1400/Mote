# Loading extensions in Pi and running callbacks with mlua

**Source walkthrough · 2026-12-17** · [Mote design options](../rust-luau-boundary.md)

We inspected the TypeScript source at [earendil-works/pi 01ff087](https://github.com/earendil-works/pi/commit/01ff087bc6b839e10ddb984d2d59cb1ded8a0245), the published [mlua 0.12.3 crate](https://docs.rs/crate/mlua/0.12.3) and its tests at [mlua-rs/mlua cbd45a7](https://github.com/mlua-rs/mlua/commit/cbd45a79ffdcf424314eaf43b51dcb6807ef5297). Documentation accessed 2026-12-17. We read the tests without running them.

## Pi separates loading from live actions

The [loader](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/loader.ts#L673-L716) creates an extension record and awaits its factory. [Handlers and tools](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/loader.ts#L291-L322) belong to that record. If initialization throws, the loader discards pending changes. The [load loop](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/loader.ts#L747-L773) records a path and error, then continues. This does not undo arbitrary side effects of extension code.

[Session actions start unavailable](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/loader.ts#L170-L201). The [runner later binds them](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/runner.ts#L422-L451) to the shared runtime. Pi also supports registering tools later. Mote could adopt the split without deciding on dynamic registration yet.

On [reload](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L3940-L3981), Pi rejects the request during streaming or compaction. Otherwise it signals shutdown, invalidates the old runner, reloads resources and rebuilds the runtime. When extensions were bound, the new runner receives a start event. [Invalidation](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/runner.ts#L735-L748) lets the host reject calls through stale handles.

## How mlua lets a callback wait

Rust can [call a Luau function asynchronously](https://docs.rs/mlua/0.12.3/mlua/struct.Function.html#method.call_async). When Luau calls a [Rust async function](https://docs.rs/mlua/0.12.3/mlua/struct.Lua.html#method.create_async_function) whose result is pending, the coroutine yields. An executor must keep driving the work. A coroutine is a callback that can pause and resume within the VM.

The crate includes [a nested async call](https://github.com/mlua-rs/mlua/blob/cbd45a79ffdcf424314eaf43b51dcb6807ef5297/tests/async.rs#L901-L913), [a scheduled callback](https://github.com/mlua-rs/mlua/blob/cbd45a79ffdcf424314eaf43b51dcb6807ef5297/tests/async.rs#L738-L766) and [a timeout that releases a lock](https://github.com/mlua-rs/mlua/blob/cbd45a79ffdcf424314eaf43b51dcb6807ef5297/tests/async.rs#L644-L677). Mote still needs to verify that its dispatcher can run a child while the parent waits and that cancellation reaches work launched separately by Rust.

## What a shared VM shares

[Luau’s embedding guide](https://luau.org/sandbox/) describes private global tables backed by read-only built-ins. [mlua’s thread sandbox](https://docs.rs/mlua/0.12.3/mlua/struct.Thread.html#method.sandbox) makes global writes local while forwarding reads. A host must still decide which objects and loaded modules extensions share. A [memory limit](https://docs.rs/mlua/0.12.3/mlua/struct.Lua.html#method.set_memory_limit) applies to the Lua state, so one shared state gives the extensions a common budget. Neither VM layout isolates native code in another process.

## Entry points and shared code

**Source review · 2026-12-18** · Read the pinned Pi source and local dotfiles below. No extension was run or installed.

At [earendil-works/pi 01ff087](https://github.com/earendil-works/pi/commit/01ff087bc6b839e10ddb984d2d59cb1ded8a0245), the [loader’s discovery helper](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/loader.ts#L841-L882) recognizes direct files, directory entry points and package declarations. The [package manager](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/package-manager.ts#L651-L715) also distinguishes entry points from implementation files. The [factory wrapper](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/loader.ts#L673-L692) collects changes and commits or discards them after initialization.

In the local dotfiles checkout at `bb4747e71d1082b91a309bd5cd9b698f41627407`, the following files under `.pi/agent/extensions/` illustrate how this feels to maintain. The inspected files matched the checkout.

| File | Observation |
| --- | --- |
| `README.md` lines 3–10 | Both single files and folders load from the user extension directory. Reload picks up edits. |
| `composer/index.ts` lines 1–18 | One entry point assembles several local modules and reads settings. |
| `composer/config.ts` lines 1–8 and 46–49 | Composer owns a settings section and uses the shared settings library. |
| `codemode-view/index.ts` lines 14–15 | Another extension imports the same settings library alongside a private formatter. |

The [Mote draft](../../design/extension-host.md) borrows lightweight entry points and extension-owned options. A separate library directory makes it clear which files are imported and which files run on startup. The draft leaves the packaging format open.

## Programmable configuration

**Source review · 2026-12-18** · Read the [Neovim startup guide](https://neovim.io/doc/user/starting/), [Lua module guide](https://neovim.io/doc/user/lua-guide/) and [lazy.nvim plugin structure](https://lazy.folke.io/usage/structuring) on 2026-12-18. Neovim loads a user configuration and sources plugin scripts. Lua modules can be imported on demand. Separately, lazy.nvim can import plugin specifications from a module and its immediate submodules.

In the local dotfiles checkout at `bb4747e71d1082b91a309bd5cd9b698f41627407`, read `.config/nvim/init.lua` line 1, `lua/kaleb/init.lua` lines 1–7 and `lua/kaleb/lazy.lua` lines 21–27 under that configuration directory. The first file imports `kaleb`, which loads `kaleb.lazy`. That module tells lazy.nvim to import `kaleb.plugins`. This explicit choice of where discovery happens inspired [decision 0040](../../decisions/0040-luau-configuration.md).
