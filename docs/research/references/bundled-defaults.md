# How four applications start with defaults

**Source walkthrough and local Neovim check · 2026-12-20** · [Mote startup choices](../bundled-defaults.md)

We traced the startup paths at the pinned revisions below on 2026-12-20. Only Neovim was exercised locally. These observations cover configuration and loading, with no startup timing measurements.

## Pi

The earendil-works/pi CLI at `01ff087` [collects built-in factories](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/main.ts#L617-L623) and [passes them to the resource loader](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/main.ts#L857-L874). The [factory list](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/extensions/index.ts#L1-L14) includes llama.cpp, Code Mode, tool search and MCP. The latter three are marked replaceable. Pi separately [constructs its core coding tools](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/tools/index.ts#L164-L171).

[Built-in paths are enabled by default](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/package-manager.ts#L1072-L1092). A setting such as `-builtin:mcp` can exclude one. [The loader filters paths](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/resource-loader.ts#L623-L633) before [running the factories](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/resource-loader.ts#L773-L803). A loaded extension need not expose every tool to the model. [Code Mode registers its tool inactive](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/extensions/codemode/index.ts#L48-L56).

After registration, Pi can [omit an entire replaceable extension](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/resource-loader.ts#L145-L184) on a tool, command or flag collision [when forming the final set](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/resource-loader.ts#L823-L841). Mote already [selects by exclusive role](../../decisions/0042-select-replacements.md). Replacing one tool should leave unrelated registrations intact.

## Neovim

At neovim/neovim `f330de5`, [startup scripts run before the plugin scan](https://github.com/neovim/neovim/blob/f330de5e5ddab1b64555c72bc0862b1287f39f54/src/nvim/main.c#L490-L505). The [startup guide](https://github.com/neovim/neovim/blob/f330de5e5ddab1b64555c72bc0862b1287f39f54/runtime/doc/starting.txt#L530-L553) describes the runtime search. The shipped [gzip plugin](https://github.com/neovim/neovim/blob/f330de5e5ddab1b64555c72bc0862b1287f39f54/runtime/plugin/gzip.vim#L6-L20) checks a global flag before registering its handlers. The script itself interprets the flag.

We checked installed Neovim 0.12.6 on macOS arm64 with temporary XDG directories. The gzip read handler was present with no user file and with an unrelated setting. Setting the guard suppressed it. This checks one plugin.

```sh
(
  root=$(mktemp -d)
  export XDG_CONFIG_HOME="$root/config" XDG_DATA_HOME="$root/data"
  export XDG_STATE_HOME="$root/state" XDG_CACHE_HOME="$root/cache" NVIM_APPNAME=nvim
  unset VIMINIT EXINIT
  mkdir -p "$XDG_CONFIG_HOME/nvim"
  check_gzip_startup() {
    nvim --headless -n -i NONE -c 'lua print(vim.fn.exists("#gzip#BufReadPre#*.gz"))' -c 'qa!'
  }
  check_gzip_startup                                    # 1
  echo 'vim.g.mote_probe = true' > "$XDG_CONFIG_HOME/nvim/init.lua"
  check_gzip_startup                                    # 1
  echo 'vim.g.loaded_gzip = 1' > "$XDG_CONFIG_HOME/nvim/init.lua"
  check_gzip_startup                                    # 0
)
```

## Yazi

At sxyazi/yazi `2e93ed7`, the [preset macro](https://github.com/sxyazi/yazi/blob/2e93ed7c780a6dbb134077b75c4e710161e8fbd6/yazi-macro/src/asset.rs#L28-L42) reads Lua files from the source tree with debug assertions enabled and embeds their bytes otherwise. The [standard Lua state](https://github.com/sxyazi/yazi/blob/2e93ed7c780a6dbb134077b75c4e710161e8fbd6/yazi-plugin/src/standard.rs#L11-L18) [loads UI components](https://github.com/sxyazi/yazi/blob/2e93ed7c780a6dbb134077b75c4e710161e8fbd6/yazi-plugin/src/standard.rs#L44-L68) and [runs setup before the optional user file](https://github.com/sxyazi/yazi/blob/2e93ed7c780a6dbb134077b75c4e710161e8fbd6/yazi-plugin/src/standard.rs#L71-L84).

The [plugin loader](https://github.com/sxyazi/yazi/blob/2e93ed7c780a6dbb134077b75c4e710161e8fbd6/yazi-runner/src/loader/loader.rs#L25-L44) seeds a cache with named presets. [Lookup checks the cache first](https://github.com/sxyazi/yazi/blob/2e93ed7c780a6dbb134077b75c4e710161e8fbd6/yazi-runner/src/loader/loader.rs#L102-L118), so a same-named file on disk does not automatically win. Mote can borrow the packaging technique independently of lookup order.

## WezTerm

At wezterm/wezterm `d8534fd`, [missing configuration](https://github.com/wezterm/wezterm/blob/d8534fdfc9c359c2053c0cc331fadabfaf2570f9/config/src/config.rs#L1098-L1125) leads to default settings and a Lua context. The [Rust input map](https://github.com/wezterm/wezterm/blob/d8534fdfc9c359c2053c0cc331fadabfaf2570f9/wezterm-gui/src/inputmap.rs#L48-L87) adds default key assignments only where the user has left space and supports disabling the set. [Individual suppression markers](https://github.com/wezterm/wezterm/blob/d8534fdfc9c359c2053c0cc331fadabfaf2570f9/wezterm-gui/src/inputmap.rs#L352-L355) are removed afterward. This illustrates how a user can change one default while keeping the rest.
