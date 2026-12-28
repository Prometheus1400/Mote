# First-party plugins

**Current · 2026-12-26** · [Plugin manager](../docs/decisions/0098-git-plugin-manager.md) · [Looks and settings](../docs/decisions/0090-runtime-looks-and-plugin-settings.md) · [Terminal appearance](../docs/design/terminal-appearance.md) · [Extension host](../docs/design/extension-host.md)

These are Mote's own plugins. They use the public API, so your `init.lua` can do everything they do. Mote does not contain them: you install the ones you want from this repository. The pieces a session needs (context, prompt, session store), the colour themes and the Shift+Tab effort key are in [`bundled/`](../bundled) and ship with Mote.

## What is here

| Path | Plugin | What it does |
| --- | --- | --- |
| `activity/` | `mote.activity` | A working row while a turn runs, then tokens, cache use and time. See [its README](activity/README.md) |
| `ask/` | `mote.ask` | The model asks you something while it works. See [its README](ask/README.md) |
| `dashboard/` | `mote.dashboard` | What a new session shows before the first message. See [its README](dashboard/README.md) |
| `dock/` | `mote.dock` | Running work from any plugin below the composer, to look at or stop. See [its README](dock/README.md) |
| `history/` | `mote.history` | Searches what you wrote before, from an empty composer. See [its README](history/README.md) |
| `line/` | `mote.line` | The footer, with items from any plugin. See [its README](line/README.md) |
| `infinite-context/` | `mote.infinite-context` | The model folds finished work into summaries and can read the originals back. See [infinite context](../docs/design/infinite-context.md) |
| `processes/` | `mote.processes` | Background commands that tell the agent when they end. See [its README](processes/README.md) |
| `queue/` | `mote.queue` | Queues what you send while a turn runs, to steer, edit, remove or send now. See [its README](queue/README.md) |
| `stash/` | `mote.stash` | Puts the text in the composer aside and takes it back. See [its README](stash/README.md) |
| `subagents/` | `mote.subagents` | Gives tasks to other agents, defined in Markdown files. See [its README](subagents/README.md) |
| `todo/` | `mote.todo` | What is left to do, kept by the model and shown above the composer. See [its README](todo/README.md) |
| `tools/` | `mote.tools` | How tool calls and notices look in the transcript. See [its README](tools/README.md) |
| `presets/` | `mote.ui.presets` | Complete looks. `/preset` lists and switches them. See [below](#looks) |
| `vim/` | `mote.vim` | Vim editing for the composer. See [its README](vim/README.md) |
| `web-search/` | `mote.web-search` | The model searches the web. See [its README](web-search/README.md) |
| `widgets/` | `mote.widgets` | The order, gaps and heights of what plugins show above the composer. See [its README](widgets/README.md) |

[`mote-plugins.json`](../mote-plugins.json) lists them for the plugin manager. A new folder needs an entry there. [More are planned](../docs/plans/plugins.md).

## Install

```lua
return {
    { "Prometheus1400/Mote", plugins = {
        "mote.vim",
        "mote.line",
        "mote.tools",
        "mote.activity",
        { "mote.ui.presets", opts = { preset = "quiet" } },
    } },
}
```

Then run `mote plugins install`, and `/reload` if Mote is open. `mote plugins check` shows what is new, `mote plugins update` moves to it, and `mote plugins restore` goes back to the ones in `plugins.lock.json`. Add `tag = "v1.*"` to follow releases, or pin a `branch`, `tag` or `commit` ([pins](../docs/design/extension-host.md#which-plugins-load)). To use a checkout you are editing, write `dir = "~/path/to/Mote"` in place of the repository name.

## Looks

A look is one Lua file: the composer, the messages, and options for the plugins that draw the rest. `mote` is the native look. The others are [`quiet`](presets/looks/quiet.lua), [`codex`](presets/looks/codex.lua) and [`claude-code`](presets/looks/claude-code.lua).

A look only styles the plugins you enable. Without `mote.line` there is no footer, without `mote.dashboard` nothing above the composer of a new session, without `mote.activity` no working row, and without `mote.tools` Mote draws tool calls its own way.

`init.lua` lives in `$XDG_CONFIG_HOME/mote` (or `~/.config/mote`), or wherever `--init PATH` points. Pick a look with `opts.preset`, as above.

Without `opts.preset`, the look you last chose with `/preset` is used. With neither, the plugin draws nothing and Mote shows its native look. An unknown name is reported as a warning, and Mote shows its native look.

Use `/preset` to list the looks, with the current one marked, or to switch:

- `/preset` lists them. The one on is marked `(current)`; with no choice made that is `mote`, the native look.
- `/preset codex` switches and remembers the choice for the next start. If the switch fails, the previous look stays.
- `/preset mote` returns to the native look. When it is already on, Mote says so and changes nothing.

To remove the presets altogether, delete the entry, or set `enabled = false`.

### Make your own

Copy one of the files next to your `init.lua`, change it, and add it. It then appears in `/preset`:

```lua
{ "mote.ui.presets", opts = {
    looks = { calm = require("./looks/calm.lua") },
} },
```

```lua
-- looks/calm.lua
return function(mote)
    mote.ui.register_composer({ prompt = "» ", border = false })
    return {
        margin = 1,                             -- blank columns at the sides of every plugin's rows
        tools = { layout = "blocks", blocks = { mark = "* " } },
        line = { items = { model = { token = "accent" } } },
        todo = { widget = { heading = "" } },
    }
end
```

It returns options for each plugin, under the plugin's full name, or without `mote.` for Mote's own. They are the ones in that plugin's README, and what you set in `init.lua` wins over them: `tools`, `line`, `widgets`, `queue`, `history`, `todo`, `ask`, `activity`, `dock` and `subagents`.

Names are lowercase letters, digits and hyphens, starting with a letter. `mote` is reserved for the native look, and a name that is already taken is an error. Another plugin can add a look with `mote.extensions.get("mote.ui.presets", "add")(name, look)`. If that is the one saved by `/preset`, it applies as soon as it is added.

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
        mote.commands.register("look", function(call)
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

### Restyle a plugin from a look

A look reaches a plugin through two exports, whoever wrote either of them:

| Export | Returns |
| --- | --- |
| `ui.options(owner)` | Options for the plugin with that full name, such as `mote.line` or `you.clock`, or `nil` |
| `ui.margin()` | `{ margin = 1, priority = 0 }`: blank columns at the sides of every plugin's rows, or `{ left = 1, right = 0 }` |

The presets plugin exports both for the look that is on, so a look returns `["you.clock"] = { … }` beside `line` and `todo`.

To make your own plugin follow looks, use [`bundled.look`](../bundled/look.lua), which comes with Mote:

```lua
local restyle = require("bundled.look")
local DEFAULTS = { mark = "*", margin = nil }

return {
    setup = function(given)
        mote.ui.register_view({ id = "clock", area = "above-composer", render = function(ctx)
            local opts = restyle.options(mote, "you.clock", DEFAULTS, given)
            return restyle.in_margin(mote, opts.margin, ctx, function(inner)
                return { lines = { opts.mark .. " " .. os.date("%H:%M") } }
            end)
        end })
    end,
}
```

The user's options go over the look's, and those over the defaults. For each side, the margin is the plugin's own option, then `mote.widgets`, then the look, then none. Ask while drawing, as here, so that a new look shows at once.

## Pick a theme

Themes need no entry; they are bundled in [`bundled/themes/`](../bundled/themes). `/theme` opens the picker and saves the choice to `theme.json`, which takes priority. Without a saved choice, `init.lua` may choose one:

```lua
mote.ui.set_theme("terminal")
```

The names are `default-dark`, `default-light`, `terminal`, `catppuccin-latte`, `catppuccin-frappe`, `catppuccin-macchiato`, `catppuccin-mocha`, `tokyo-night`, `tokyo-night-storm`, `tokyo-night-moon`, `tokyo-night-day`, `rose-pine-main`, `rose-pine-moon` and `rose-pine-dawn`.

## Write a tool that displays well

`description` tells the model what the tool does and when to use it. A tool's recorded arguments decide how its call looks. Give the presentation what it needs:

```lua
mote.tools.register({
    name = "ticket_lookup",
    description = "Look up a ticket by its number. Use it when the user names one.",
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
- `describe` says what each call does, such as "Started web", so that every look can draw it well. Tools in this repository must have one, and a case in [`tests/tools_in_looks.rs`](../tests/tools_in_looks.rs). [How it works](../docs/design/terminal-appearance.md#tools-that-describe-their-calls).
- Sensitive keys such as tokens and passwords are masked in the display, unless `describe` returns them.

Change the display of a tool you do not own with `mote.ui.register_tool_display("name", { label = "..." })`. An explicit call wins over the hint given to `mote.tools.register`.

## Build a look from its surfaces

Each surface is independent. Registering `mote.ui.register_messages`, `mote.ui.register_tool_group` or `mote.ui.register_composer` changes only that surface, and the rest of the look stays. When two plugins set the same surface, the one listed later in `init.lua` wins, so list yours after the presets. Switching looks does not change that. To replace the presets' look completely, pick `mote` (the native look) or another look, and register your own hooks. Look at `presets/codex.lua` for a full example, and `types/mote.lua` for every hook and field.
