# First-party plugins

**Current · 2026-12-26** · [Plugin load policy](../docs/decisions/0086-required-components-and-plugins.md) · [Terminal appearance](../docs/design/terminal-appearance.md) · [Extension host](../docs/design/extension-host.md)

These are Mote's own Lua 5.4 extensions. They use the public API, so your `init.lua` can do everything they do. Nothing here is needed for Mote's default look, which is drawn in Rust ([visual language](../docs/design/visual-language.md)). The required pieces (context, prompt, session store) and the colour themes live in [`bundled/`](../bundled). Themes ship with Mote and start by default, so they are not listed here.

## What is here

| Path | Owner | Load | What it does |
| --- | --- | --- | --- |
| `ui/quiet/` | `mote.ui.quiet` | OptIn | Compact preset: routine tool calls collapse to one summary row |
| `ui/codex/` | `mote.ui.codex` | OptIn | Preset in the Codex CLI style, with its own notices (`•`, `■`) |
| `ui/claude-code/` | `mote.ui.claude-code` | OptIn | Preset in the Claude Code style, with notices under `⎿` |
| `ui/status/` | `mote.ui.status` | OptIn | Working indicator and queue preview above the composer, and the footer below it |
| `examples/notice-footer/` | `mote.examples.notice-footer` | OptIn | Example, not a preset: shows each notice in the footer for four seconds instead of the transcript. Uses only the public API, so copy it as a starting point |
| `ui/kit.lua` | `mote.ui.kit` | module | Text and layout helpers for presets. Requirable from any plugin |
| `effort/` | `mote.keys.effort` | Default | Shift+Tab cycles reasoning effort |

**Default** plugins start on a fresh install. **OptIn** plugins start only when `init.lua` names them. At most one UI preset runs. If you enable two, Mote reports a diagnostic and keeps the native look.

## Enable a preset

`init.lua` lives in `$XDG_CONFIG_HOME/mote` (or `~/.config/mote`), or wherever `--init PATH` points. A bare name enables the plugin:

```lua
return {
    "mote.ui.quiet",
}
```

Pass options with `opts`, or switch a plugin off with `enabled = false`:

```lua
return {
    { name = "mote.ui.quiet", opts = { startup = { enabled = false } } },
    { name = "mote.ui.status", enabled = false },
}
```

Use the current owner IDs. Old names such as `bundled.preset.default` no longer match a spec, so Mote reports `cannot load extension`.

## Pick a theme

Themes need no entry; they are bundled in [`bundled/themes/`](../bundled/themes). `/theme` opens the picker and saves the choice to `theme.json`, which takes priority. Without a saved choice, `init.lua` may choose one:

```lua
mote.ui.set_theme("terminal")
```

The names are `default-dark`, `default-light`, `terminal`, `catppuccin-latte`, `catppuccin-frappe`, `catppuccin-macchiato`, `catppuccin-mocha`, `tokyo-night`, `tokyo-night-storm`, `tokyo-night-moon`, `tokyo-night-day`, `rose-pine-main`, `rose-pine-moon` and `rose-pine-dawn`.

## Switch a look and remember it

`mote.ui.set_look(build)` replaces the UI registrations from your previous `set_look` call, all at once, even during a turn. `mote.settings` keeps a few values per plugin. See [0090](../docs/decisions/0090-runtime-looks-and-plugin-settings.md).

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

## Start a preset from kit.lua

`mote.ui.kit` returns a constructor. Call it with `mote` to get span, line and fit helpers. This plugin replaces only the status line:

```lua
-- my-look.lua, enabled with { "./my-look.lua" }
local kit = require("mote.ui.kit")(mote)

return {
    setup = function(opts)
        mote.register_ui_status(function(ctx)
            return {
                spans = kit.concat(
                    { kit.span(ctx.model or "no model", "text.muted") },
                    { kit.span(ctx.effort or "", "accent") }
                ),
            }
        end)
    end,
}
```

Each surface is independent. Registering `mote.register_ui_messages`, `mote.register_ui_tool_group` or `mote.register_ui_composer` changes only that surface, and the rest of the look stays. A user plugin is not part of the one-preset rule, and its hooks take priority over first-party ones. To replace `mote.ui.quiet` completely, leave it off and register your own hooks. Look at `ui/codex/init.lua` for a full example, and `types/mote.lua` for every hook and field.
