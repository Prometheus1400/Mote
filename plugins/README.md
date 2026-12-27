# First-party plugins

**Current · 2026-12-26** · [Plugin load policy](../docs/decisions/0086-required-components-and-plugins.md) · [Looks and settings](../docs/decisions/0090-runtime-looks-and-plugin-settings.md) · [Terminal appearance](../docs/design/terminal-appearance.md) · [Extension host](../docs/design/extension-host.md)

These are Mote's own Lua 5.4 extensions. They use the public API, so your `init.lua` can do everything they do. Nothing here is needed for Mote's default look, which is drawn in Rust ([visual language](../docs/design/visual-language.md)). The required pieces (context, prompt, session store) and the colour themes live in [`bundled/`](../bundled). Themes ship with Mote and start by default, so they are not listed here.

## What is here

| Path | Owner | Load | What it does |
| --- | --- | --- | --- |
| `presets/` | `mote.ui.presets` | OptIn | The UI looks, one plugin. `/preset` lists and switches them. See below |
| `examples/notice-footer/` | `mote.examples.notice-footer` | OptIn | Example, not a look: shows each notice in the footer for four seconds instead of the transcript. Uses only the public API, so copy it as a starting point |
| `effort/` | `mote.keys.effort` | Default | Shift+Tab cycles reasoning effort |
| `mentions/` | `mote.mentions` | Default | `@` suggests [files](../docs/design/frontend.md#file-mentions) to mention |
| `vim/` | its path | By path | Vim editing for the composer. Not in the binary. See [its README](vim/README.md) |

**Default** plugins start on a fresh install. **OptIn** plugins start only when `init.lua` names them. A **By path** plugin is loaded from disk like one of your own.

Inside `presets/`, the looks are `mote-status` (the native look plus a working indicator, a queue preview and a footer), `quiet`, `codex` and `claude-code`. `mote` is the native look with nothing added. The shared helpers are `kit.lua` and `activity.lua`. Everything in that folder is one plugin, so it can move to a repository of its own.

## Enable the presets

`init.lua` lives in `$XDG_CONFIG_HOME/mote` (or `~/.config/mote`), or wherever `--init PATH` points. Name the plugin, and pick a look with `opts.preset`:

```lua
return {
    { name = "mote.ui.presets", opts = { preset = "quiet" } },
}
```

Without `opts.preset`, the look you last chose with `/preset` is used. With neither, the plugin draws nothing and Mote shows its native look. An unknown name is reported as a warning, and Mote shows its native look.

Use `/preset` to list the looks, with the current one marked, or to switch:

- `/preset` lists them. The one on is marked `(current)`; with no choice made that is `mote`, the native look.
- `/preset codex` switches and remembers the choice for the next start. If the switch fails, the previous look stays.
- `/preset mote` returns to the native look. When it is already on, Mote says so and changes nothing.

Pass options with `opts`, or switch a plugin off with `enabled = false`. Options such as `composer`, `startup` and `status` belong to the look you chose, and go in the same table:

```lua
return {
    { name = "mote.ui.presets", opts = { preset = "quiet", startup = { enabled = false } } },
}
```

To remove the presets altogether, delete the entry, or set `enabled = false`.

Use the current owner IDs. Old names such as `mote.ui.quiet` and `bundled.preset.default` no longer match a spec, so Mote reports `cannot load extension`.

## Pick a theme

Themes need no entry; they are bundled in [`bundled/themes/`](../bundled/themes). `/theme` opens the picker and saves the choice to `theme.json`, which takes priority. Without a saved choice, `init.lua` may choose one:

```lua
mote.ui.set_theme("terminal")
```

The names are `default-dark`, `default-light`, `terminal`, `catppuccin-latte`, `catppuccin-frappe`, `catppuccin-macchiato`, `catppuccin-mocha`, `tokyo-night`, `tokyo-night-storm`, `tokyo-night-moon`, `tokyo-night-day`, `rose-pine-main`, `rose-pine-moon` and `rose-pine-dawn`.

## Add a look of your own

The presets plugin exports `add(name, build)`. A look is a function of `mote` and the plugin's options. It makes ordinary UI registrations, and it appears in `/preset` and its completions:

```lua
-- my-look.lua, enabled after mote.ui.presets
return {
    setup = function()
        local add = mote.extensions.get("mote.ui.presets", "add")
        add("loud", function(mote, opts)
            local kit = require("mote.ui.presets/kit.lua")(mote)
            mote.register_ui_status(function(ctx)
                return { spans = { kit.span(ctx.model or "no model", "accent") } }
            end)
        end)
    end,
}
```

Names are lowercase letters, digits and hyphens, starting with a letter. `mote` is reserved for the native look, and a name that is already taken is an error. If the name you add is the one saved by `/preset`, it applies as soon as it is added.

`mote.ui.presets/kit.lua` is the shared helper module that the presets use. It is available while the presets plugin is enabled. A look you copy out of this folder should bring its own copy of `kit.lua`.

To switch the look yourself, without the presets plugin, use `mote.ui.set_look` and `mote.settings`. See [0090](../docs/decisions/0090-runtime-looks-and-plugin-settings.md):

```lua
-- my-looks/init.lua, enabled with { "./my-looks/init.lua" }
local looks = { plain = require("./plain.lua"), loud = require("./loud.lua") }

local function show(name)
    local look = looks[name]
    mote.ui.set_look(look and function() look(mote) end)
end

return {
    setup = function()
        show(mote.settings.get("look"))
        mote.register_command("look", function(call)
            local name = call.arguments[1]
            if not looks[name] then name = nil end
            show(name)
            mote.settings.set("look", name)
            return "Look: " .. (name or "none")
        end, { completions = { "plain", "loud", "none" } })
    end,
}
```

A module loaded with `require` does not see your `mote`, so pass it in, as above. A plugin loaded by path is named by its `init.lua`, not its folder.

## Write a tool that displays well

A tool's recorded arguments decide how its call looks. Give the presentation what it needs:

```lua
mote.register_tool({
    name = "ticket_lookup",
    schema = {
        type = "object",
        properties = { id = { type = "string" } },
        required = { "id" },
    },
    display = { label = "Ticket", argument = "id" },
    execute = function(call)
        return "ticket " .. tostring(call.args.id)
    end,
})
```

- `label` replaces the tool name in the header. Without one, MCP tools show the name without their server.
- `argument` names the argument that identifies a call. Without it, Mote looks for `path`, `command`, `query` and similar names, then falls back to the first string.
- `kind` (`read`, `edit`, `write`, `shell`, `codemode`) changes the layout, but only when the recorded arguments fit it: `read` needs `path`, `edit` needs `path`, `old` and `new`, `write` needs `path` and `content`, `shell` needs `command`, `codemode` needs `code`. Otherwise the call stays generic.
- Sensitive keys such as tokens and passwords are masked in the display.

Change the display of a tool you do not own with `mote.register_tool_display("name", { label = "..." })`. An explicit call wins over the hint given to `register_tool`.

## Build a look from its surfaces

Each surface is independent. Registering `mote.register_ui_messages`, `mote.register_ui_tool_group` or `mote.register_ui_composer` changes only that surface, and the rest of the look stays. A user plugin's hooks take priority over a look's hooks. To replace the presets' look completely, pick `mote` (the native look) or another look, and register your own hooks. Look at `presets/codex.lua` for a full example, and `types/mote.lua` for every hook and field.
