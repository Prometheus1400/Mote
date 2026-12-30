# First-party plugins

**Current · 2026-12-26** · [Plugin manager](../docs/decisions/0098-git-plugin-manager.md) · [Looks and settings](../docs/decisions/0090-runtime-looks-and-plugin-settings.md) · [Terminal appearance](../docs/design/terminal-appearance.md) · [Extension host](../docs/design/extension-host.md)

These are Mote's own plugins. They use the public API, so your `init.lua` can do everything they do. To write a plugin, start with [Write an extension](../docs/book/writing-extensions.md). Mote does not contain them: you install the ones you want from this repository. The pieces a session needs (context, prompt, session store), the colour themes and the Shift+Tab effort key are in [`bundled/`](../bundled) and ship with Mote.

The [install example](#install) is a complete `init.lua`. In a plugin's README, put an entry starting with `{ "Prometheus1400/Mote", ... }` inside the list your `init.lua` returns. If you already have an entry for this repository, add the plugin to its `plugins` list instead.

## What is here

| Path | Plugin | What it does |
| --- | --- | --- |
| `activity/` | `mote.activity` | A working row while a turn runs, then tokens, cache use and time. See [its README](activity/README.md) |
| `ask/` | `mote.ask` | The model asks you something while it works. See [its README](ask/README.md) |
| `dashboard/` | `mote.dashboard` | What a new session shows before the first message. See [its README](dashboard/README.md) |
| `dock/` | `mote.dock` | Running work from any plugin below the composer, to look at or stop. See [its README](dock/README.md) |
| `history/` | `mote.history` | Searches what you wrote before, from an empty composer. Its optional command defaults to off because `/history` is Mote's own. See [its README](history/README.md) |
| `line/` | `mote.line` | The footer, with items from any plugin. See [its README](line/README.md) |
| `image/` | `mote.image` | A pasted or dropped image file shows as a chip in the composer, and pictures the model looks at show under the tool call. See [its README](image/README.md) |
| `infinite-context/` | `mote.infinite-context` | The model folds finished work into summaries and can read the originals back. See [its README](infinite-context/README.md) |
| `paste/` | `mote.paste` | A large paste shows as a chip in the composer. See [its README](paste/README.md) |
| `processes/` | `mote.processes` | Background commands that tell the agent when they end. See [its README](processes/README.md) |
| `queue/` | `mote.queue` | Queues what you send while a turn runs, to steer, edit, remove or send now. See [its README](queue/README.md) |
| `stash/` | `mote.stash` | Puts the text in the composer aside and takes it back. See [its README](stash/README.md) |
| `subagents/` | `mote.subagents` | Gives tasks to other agents, defined in Markdown files. See [its README](subagents/README.md) |
| `todo/` | `mote.todo` | What is left to do, kept by the model and shown above the composer. See [its README](todo/README.md) |
| `tools/` | `mote.tools` | How tool calls and notices look in the transcript. See [its README](tools/README.md) |
| `presets/` | `mote.ui.presets` | Complete looks. `/preset` lists and switches them. See [its README](presets/README.md) |
| `vim/` | `mote.vim` | Vim editing for the composer. See [its README](vim/README.md) |
| `web-search/` | `mote.web-search` | The model searches the web. See [its README](web-search/README.md) |
| `widgets/` | `mote.widgets` | The order, gaps and heights of what plugins show above the composer. See [its README](widgets/README.md) |

[`mote-plugins.json`](../mote-plugins.json) lists them for the plugin manager. [`AGENTS.md`](AGENTS.md) has the rules for changing or adding one.

## Install

```lua
return {
    { "Prometheus1400/Mote", plugins = {
        "mote.vim",
        "mote.line",
        "mote.tools",
        "mote.activity",
        "mote.paste",
        { "mote.ui.presets", opts = { preset = "codex" } },
    } },
}
```

Then run `mote plugins install`, and `/reload` if Mote is open. `mote plugins check` shows what is new and `mote plugins update` moves to it: a repository without a pin follows its newest release that fits this Mote, and does not move when none fits (it says why). While a repository has no release it follows the default branch; add `branch = "main"` to keep getting unreleased commits after the first release. `mote plugins restore` goes back to the commits in `plugins.lock.json`. Other pins are a `branch`, a `tag` pattern such as `v1.*` (which skips releases that do not fit and pre-releases), one exact `tag`, or a `commit` ([decision 0116](../docs/decisions/0116-plugins-follow-releases.md), [pins](../docs/design/extension-host.md#which-plugins-load)). To use a checkout you are editing, write `dir = "~/path/to/Mote"` in place of the repository name.

**Plugins are trusted code.** They run in Mote's process with full access to your files, commands and sign-ins; the lockfile makes an update visible, not safe ([0098](../docs/decisions/0098-git-plugin-manager.md)). Install only what you trust.

## Looks

[`mote.ui.presets`](presets/README.md) has the looks `codex`, `claude-code` and `mote-minimal`, and `/preset` to switch. A look is one Lua file, and you can [make your own](presets/README.md#make-your-own).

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
            local name = looks[call.arguments[1]] and call.arguments[1] or nil
            show(name)
            mote.settings.set("look", name)
            mote.ui.notify("Look: " .. (name or "none"))
        end, { completions = { "plain", "loud", "none" } })
    end,
}
```

A module loaded with `require` does not see your `mote`, so pass it in, as above. A plugin loaded by path has the path in `init.lua` as its name, here `./my-looks/init.lua`.

### Restyle a plugin from a look

A look reaches a plugin through two exports, whoever wrote either of them:

| Export | Returns |
| --- | --- |
| `ui.options(owner)` | Options for the plugin with that full name, such as `mote.line` or `you.clock`, or `nil` |
| `ui.margin()` | `{ margin = 1, priority = 0 }`: blank columns at the sides of every plugin's rows, or `{ left = 1, right = 0 }` |

The presets plugin exports both for the look that is on, so a look returns `["you.clock"] = { … }` beside `line` and `todo`.

To make your own plugin follow looks, use [`bundled.look`](../bundled/look.lua), which comes with Mote:

```lua
-- clock.lua, enabled with { "./clock.lua" }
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
    handler = function(call)
        return "ticket " .. tostring(call.args.id)
    end,
})
```

- `label` replaces the tool name in the header. Without one, MCP tools show the name without their server.
- `argument` names the argument that identifies a call. Without it, Mote looks for `path`, `command`, `query` and similar names, then falls back to the first string.
- `kind` (`read`, `edit`, `write`, `shell`, `codemode`) changes the layout, but only when the recorded arguments fit it: `read` needs `path`, `edit` needs `path`, `old` and `new`, `write` needs `path` and `content`, `shell` needs `command`, `codemode` needs `code`. Otherwise the call stays generic.
- `describe` says what each call does, such as "Started web", so that every look can draw it well. Tools in this repository must have one, and a case in their plugin's `tests/words.lua`, such as [this one](todo/tests/words.lua). [How it works](../docs/design/terminal-appearance.md#tools-that-describe-their-calls).
- Sensitive keys such as tokens and passwords are masked in the display, unless `describe` returns them.

Change the display of a tool you do not own with `mote.ui.register_tool_display("name", { label = "..." })`. An explicit call wins over the hint given to `mote.tools.register`.

## Build a look from its surfaces

Each surface is independent. Registering `mote.ui.register_messages`, `mote.ui.register_tool_group` or `mote.ui.register_composer` changes only that surface, and the rest of the look stays. When two plugins set the same surface, the one listed later in `init.lua` wins, so list yours after the presets. Switching looks does not change that. To replace the presets' look completely, pick `mote` (the native look) or another look, and register your own hooks. Look at [`codex.lua`](presets/looks/codex.lua) for a full example, and `types/mote.lua` for every hook and field.
