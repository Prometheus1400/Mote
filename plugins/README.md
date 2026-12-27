# First-party plugins

**Current · 2026-12-26** · [Plugin manager](../docs/decisions/0098-git-plugin-manager.md) · [Looks and settings](../docs/decisions/0090-runtime-looks-and-plugin-settings.md) · [Terminal appearance](../docs/design/terminal-appearance.md) · [Extension host](../docs/design/extension-host.md)

These are Mote's own plugins. They use the public API, so your `init.lua` can do everything they do. Mote does not contain them: you install the ones you want from this repository. The pieces a session needs (context, prompt, session store), the colour themes and the Shift+Tab effort key are in [`bundled/`](../bundled) and ship with Mote.

## What is here

| Path | Plugin | What it does |
| --- | --- | --- |
| `activity/` | `mote.activity` | A working row while a turn runs, then tokens, cache use and time. See [its README](activity/README.md) |
| `ask/` | `mote.ask` | The model asks you something while it works. See [its README](ask/README.md) |
| `dock/` | `mote.dock` | Running work from any plugin below the composer, to look at or stop. See [its README](dock/README.md) |
| `history/` | `mote.history` | Searches what you wrote before, from an empty composer. See [its README](history/README.md) |
| `line/` | `mote.line` | The footer, with items from any plugin. See [its README](line/README.md) |
| `memory/` | `mote.memory` | The model folds finished work into summaries and can read the originals back. See [reversible memory](../docs/design/memory.md) |
| `processes/` | `mote.processes` | Background commands that tell the agent when they end. See [its README](processes/README.md) |
| `queue/` | `mote.queue` | Queues what you send while a turn runs, to steer, edit, remove or send now. See [its README](queue/README.md) |
| `stash/` | `mote.stash` | Puts the text in the composer aside and takes it back. See [its README](stash/README.md) |
| `subagents/` | `mote.subagents` | Gives tasks to other agents, defined in Markdown files. See [its README](subagents/README.md) |
| `todo/` | `mote.todo` | What is left to do, kept by the model and shown above the composer. See [its README](todo/README.md) |
| `presets/` | `mote.ui.presets` | Complete looks. `/preset` lists and switches them. See below |
| `vim/` | `mote.vim` | Vim editing for the composer. See [its README](vim/README.md) |
| `web-search/` | `mote.web-search` | The model searches the web. See [its README](web-search/README.md) |
| `widgets/` | `mote.widgets` | The order, gaps and heights of what plugins show above the composer. See [its README](widgets/README.md) |
| `examples/notice-footer/` | `mote.examples.notice-footer` | Example: shows each notice in the footer for four seconds instead of the transcript. Copy it as a starting point |

[`mote-plugins.json`](../mote-plugins.json) lists them for the plugin manager. A new folder needs an entry there. [More are planned](../docs/plans/plugins.md).

## Install

```lua
return {
    { "Prometheus1400/Mote", plugins = {
        "mote.vim",
        "mote.line",
        { "mote.ui.presets", opts = { preset = "quiet" } },
    } },
}
```

Then run `mote plugins install`, and `/reload` if Mote is open. `mote plugins check` shows what is new, `mote plugins update` moves to it, and `mote plugins restore` goes back to the ones in `plugins.lock.json`. Add `tag = "v1.*"` to follow releases, or pin a `branch`, `tag` or `commit` ([pins](../docs/design/extension-host.md#which-plugins-load)). To use a checkout you are editing, write `dir = "~/path/to/Mote"` in place of the repository name.

Inside `presets/`, the looks are `mote` (the native look plus a working indicator and a queue preview), `quiet`, `codex` and `claude-code`. The footer of every look is drawn by [`mote.line`](line/README.md), so enable that too. The shared helpers are `kit.lua` and `activity.lua`. Everything in that folder is one plugin, so it can move to a repository of its own.

## Enable the presets

`init.lua` lives in `$XDG_CONFIG_HOME/mote` (or `~/.config/mote`), or wherever `--init PATH` points. Pick a look with `opts.preset`, as above.

Without `opts.preset`, the look you last chose with `/preset` is used. With neither, the plugin draws nothing and Mote shows its native look. An unknown name is reported as a warning, and Mote shows its native look.

Use `/preset` to list the looks, with the current one marked, or to switch:

- `/preset` lists them. The one on is marked `(current)`; with no choice made that is `mote`, the native look.
- `/preset codex` switches and remembers the choice for the next start. If the switch fails, the previous look stays.
- `/preset mote` returns to the native look. When it is already on, Mote says so and changes nothing.

Pass options with `opts`, or switch a plugin off with `enabled = false`. Options such as `composer` and `startup` belong to the look you chose, and go in the same table:

```lua
{ "mote.ui.presets", opts = { preset = "quiet", startup = { enabled = false } } },
```

To remove the presets altogether, delete the entry, or set `enabled = false`.

## Pick a theme

Themes need no entry; they are bundled in [`bundled/themes/`](../bundled/themes). `/theme` opens the picker and saves the choice to `theme.json`, which takes priority. Without a saved choice, `init.lua` may choose one:

```lua
mote.ui.set_theme("terminal")
```

The names are `default-dark`, `default-light`, `terminal`, `catppuccin-latte`, `catppuccin-frappe`, `catppuccin-macchiato`, `catppuccin-mocha`, `tokyo-night`, `tokyo-night-storm`, `tokyo-night-moon`, `tokyo-night-day`, `rose-pine-main`, `rose-pine-moon` and `rose-pine-dawn`.

## Add a look of your own

The presets plugin exports `add(name, build)`. A look is a function of `mote` and the plugin's options. It makes ordinary UI registrations, and it appears in `/preset` and its completions. What it returns as `line` are [options of `mote.line`](line/README.md#options), which draws the footer, and `widgets` are [those of `mote.widgets`](widgets/README.md#options):

```lua
-- my-look.lua, enabled after mote.ui.presets
return {
    setup = function()
        local add = mote.extensions.get("mote.ui.presets", "add")
        add("loud", function(mote, opts)
            mote.register_ui_composer({ prompt = "» ", border = false })
            return { line = { lines = { { left = { "model", "*" } } }, items = { model = { token = "accent" } } } }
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
- `describe` says what each call does, such as "Started web", so that every look can draw it well. Tools in this repository must have one, and a case in [`tests/tools_in_looks.rs`](../tests/tools_in_looks.rs). [How it works](../docs/design/terminal-appearance.md#tools-that-describe-their-calls).
- Sensitive keys such as tokens and passwords are masked in the display, unless `describe` returns them.

Change the display of a tool you do not own with `mote.register_tool_display("name", { label = "..." })`. An explicit call wins over the hint given to `register_tool`.

## Build a look from its surfaces

Each surface is independent. Registering `mote.register_ui_messages`, `mote.register_ui_tool_group` or `mote.register_ui_composer` changes only that surface, and the rest of the look stays. When two plugins set the same surface, the one listed later in `init.lua` wins, so list yours after the presets. Switching looks does not change that. To replace the presets' look completely, pick `mote` (the native look) or another look, and register your own hooks. Look at `presets/codex.lua` for a full example, and `types/mote.lua` for every hook and field.
