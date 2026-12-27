# Extension host

Code: [`src/extensions.rs`](../../src/extensions.rs), [`src/extensions/`](../../src/extensions) · API: [`types/mote.lua`](../../types/mote.lua) · Guide: [`plugins/README.md`](../../plugins/README.md)

The host runs one Lua 5.4 VM for the open session. It loads plugins, records who registered what, settles conflicts and retires everything together on reload.

## A plugin

A plugin is a Lua file that returns a `setup` function, which gets the options from `init.lua`. The `mote` global is the whole API.

```lua
-- edit-stats.lua: count successful edits, and share the count
return {
    setup = function(opts)
        local tracked, count = opts.tool or "edit", 0

        mote.on("tool_result_accepted", function(result)
            if result.name == tracked and result.status == "succeeded" then
                count = count + 1
                mote.emit("edit-stats.changed", count)
            end
        end)

        mote.register_export("current", function() return count end)
    end,
}
```

Setup should only register things. The session and other plugins may not be ready, so anything that needs them belongs in a callback.

`init.lua` may also call `mote.register_*` [directly](../decisions/0041-inline-extensions.md). It is the right place for a one-line key binding.

## Which plugins load

`init.lua` returns a list of [plugin entries](../decisions/0071-plugin-specs.md). They are added to Mote's own set.

```lua
return {
    { "./edit-stats.lua", opts = { tool = "write" } },              -- a file, relative to init.lua
    { name = "mote.ui.presets", opts = { preset = "quiet" } },      -- a plugin Mote ships
    { name = "mote.keys.effort", enabled = false },                 -- switch one off
    { import = "work" },                                            -- more entries, from work.lua
}
```

Mote never scans folders for plugins. Each embedded plugin has [a load policy](../decisions/0086-required-components-and-plugins.md) in [`assets.rs`](../../src/extensions/assets.rs):

| Policy | Examples |
| --- | --- |
| Required: a session cannot open without one | Context manager, prompt builder, session store |
| Default: on unless disabled | Themes, Shift+Tab for effort, `@` file mentions |
| Opt-in: only when named | UI presets, memory |

A release build [embeds this Lua](../decisions/0057-embedded-luau-defaults.md). A debug build reads it from the repository, so `/reload` picks up your edits.

## Conflicts

- **Observers, checks and contributors** add up. Several plugins can use the same one.
- **Roles** have one owner: a tool name, a command, the editor, the context manager, the store. One replacement beats Mote's version. With two, Mote [warns and keeps its own](../decisions/0042-select-replacements.md) until you choose: `mote.extensions.use("tool.edit", "rust-editor")`.
- **UI hooks** resolve per surface: `init.lua`, then user plugins, then Mote's. Within a level, the last one wins.
- **Shortcuts** that tie [do nothing](../decisions/0023-shortcut-precedence.md), and Mote warns.

## Working together

| To | Use |
| --- | --- |
| Share code | `require` |
| Read another plugin's live state | `mote.extensions.get(owner, name)`, which returns [its export](../decisions/0027-extension-communication.md) |
| Announce a change | `mote.emit`. Listeners run [after the sender yields or returns](../decisions/0029-queued-custom-events.md) |
| Remember something in this session | `mote.history.record_extension`. Forks inherit it |
| Remember a setting between runs | [`mote.settings`](../decisions/0090-runtime-looks-and-plugin-settings.md) |

## Running and reloading

Callbacks take turns. One that waits for Rust, such as a tool call or a model request, [yields](../decisions/0017-cooperative-luau-callbacks.md) and lets others run. One that computes without yielding holds up every other plugin.

`/reload` works [only between turns](../decisions/0015-idle-only-reload.md). It cancels idle plugin work and rebuilds everything in a new VM. Switching sessions does the same. Lua state is lost, so keep anything important in history or settings. A late result from the old VM cannot reach the new one.

If `setup` throws, Mote names the plugin, drops everything it registered and loads the rest.

## Modules

`require` works as in standard Lua, and also finds embedded modules and paths relative to the calling file. Two things to know:

- Modules are cached by the exact string passed to `require`. Two plugins that both ask for `./helper.lua` share one copy, so give helpers distinct names.
- A module does not see your plugin's `mote`. Pass it in.

Native modules must be built for Lua 5.4. They run inside Mote's process with your permissions. There is no sandbox.
