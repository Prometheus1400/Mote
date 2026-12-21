# How simple can a Mote extension be?

**Design decisions recorded · 2026-12-20** · [Current host draft](../design/extension-host.md) · [Gap checklist](specification-gap-checklist.md)

Two choices are worth separating. How does a user enable a plugin? Which built-in behaviors need to be written in Luau?

## Configure a plugin once

The [host example](../design/extension-host.md#how-extensions-enter-the-loaded-set) uses declarative specs. Each spec keeps its `opts` and `enabled` state beside its declaration, and an explicit import can include a collection of specs. Mote does not scan directories. A user needs no plugin specs to run Mote with bundled defaults.

An optional import lets you split a growing configuration while keeping small [inline customizations](../decisions/0041-inline-extensions.md) in `init.luau`.

```lua
-- init.luau
return { { import = "plugins" } }

-- plugins.luau
return {
    { "bundled.queue-preview", enabled = false },
    { "./extensions/edit-stats.luau", opts = { tool = "edit" } },
}
```

This sketch assumes the example plugins are available locally. The same two entries could go directly in `init.luau`. The host resolves enabled entries and options before setup, runs each enabled plugin’s setup once, then [selects implementations](../decisions/0042-select-replacements.md). Requiring a helper module does not register a plugin. Installation, dependency resolution and delayed loading can wait. The spec and setup contract is accepted in [Decision 0071](../decisions/0071-plugin-specs.md).

Kaleb’s [Neovim configuration](references/extension-runtime.md#programmable-configuration) imports `kaleb.plugins`. The pattern comes from [lazy.nvim’s spec imports](https://lazy.folke.io/usage/structuring) and [setup options](https://lazy.folke.io/spec). [LazyVim](https://www.lazyvim.org/configuration/plugins) adds a conventional location for user specs and lets those specs customize defaults. Documentation checked 2026-12-20.

## Keep the tool contract independent of language

[Decision 0070](../decisions/0070-native-tool-defaults.md) supersedes [Decision 0058](../decisions/0058-bundled-coding-tools.md). Rust supplies definitions and defaults for `read`, `write`, `edit`, `shell` and `codemode`. Luau plugins can replace each through the same registry, checks, outcome events and rendering hooks. [MCP](../decisions/0033-native-mcp-client.md) already uses native execution with optional extensions.

The strongest case for keeping a Luau default is [edit matching](coding-tools.md). With a native default, changing its algorithm in place requires a rebuild. A Luau replacement could still choose the correct TOML section and reuse Rust’s checked write. That public operation is worth keeping. A plugin that only changes how the diff looks should replace just the renderer.

## What the gap review changes

The [edit counter](../design/extension-host.md#what-the-author-writes) captures a mutable count. [Decision 0072](../decisions/0072-session-extension-lifetime.md) gives each process one active session. Switching sessions or entering a fork rebuilds the VM and registrations. A child does not inherit the parent’s live closures, though it can reconstruct state from its history.

**GAP-03** also matters with one session. Decision 0072 requires reload, switch and close to cancel outstanding extension work and discard late callbacks, including idle UI and direct model requests.

[Server tools](../decisions/0073-tool-exposure-and-children.md) always carry their server name, so `github__edit` never competes with `edit`. If two plugins deliberately replace `edit`, [warn and keep the built-in](../decisions/0071-plugin-specs.md) until the user selects one. Load order never breaks the tie.
