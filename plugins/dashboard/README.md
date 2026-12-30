# mote.dashboard

What a new session shows above the composer, with items from any plugin. With your first message or command it moves up into the scrollback, and stays at the top of the session.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.dashboard" } }
```

```text
     ███   Mote 0.4.1
     ▀▀▀   cwd     ~/Projects/Mote
  ██       branch  main
▄          model   gpt-5 · openai

/model choose model   /help commands
```

The squares are Mote's [particle mark](../../assets/README.md), in half blocks.

A [look](../presets/README.md) can make it its own. This is `codex`; `claude-code` has a box too, and other words:

```text
╭──────────────────────────────────────────────╮
│ >_ Mote (v0.3.0)                             │
│                                              │
│ model:     gpt-5 · openai   /model to change │
│ directory: ~/Projects/Mote                   │
╰──────────────────────────────────────────────╯
```

A session you resume or fork has none.

## Options

These are the defaults. Give only what you want to change; a list replaces the default list. The choices of a look, from [`ui.options`](../README.md#restyle-a-plugin-from-a-look), come between these and yours. [`types.lua`](types.lua) lists every field.

```lua
{ "mote.dashboard", opts = {
    rows = { "logo", "title", "cwd", "branch", "model", "*", "", "hints" },
    logo = { "     ███", "     ▀▀▀", "  ██    ", "▄       " },  -- or rows of your own; {} for none
    logo_beside = 3,               -- blank columns beside the logo; false puts it above
    mark = "", title = "Mote", version = " %s",
    no_model = "none connected",
    labels = { cwd = "cwd", branch = "branch", model = "model" },
    gap = 2,                       -- blank columns after the labels
    hints = {
        { "/login", "connect a model", when = "no_model" },
        { "/model", "choose model", when = "model" },
        { "/help", "commands" },
    },
    stacked = false,               -- true: one hint on each row
    separator = "   ",
    frame = false,                 -- {} for a box, or { border = { "┌", "─", "┐", "│", "└", "┘" }, full = true }
    margin = nil,                  -- blank columns, as in mote.widgets
    items = {},                    -- by name: false hides one, or { label, token, render }
    tokens = {
        mark = "accent", title = "accent", version = "text.muted", logo = "accent",
        label = "text.muted", value = "text.secondary", model = "text.primary", missing = "text.muted",
        command = "accent", hint = "text.muted", frame = "text.muted", error = "error",
    },
} }
```

An entry of `rows` is one of the names above, `""` for a blank row, a function that returns a row, a plugin, one item of a plugin (`you.news/latest`), or `"*"` for the items of plugins that no entry names.

The logo stands left of the rows that follow it, up to a `""`. Where they do not fit there, or with `logo_beside = false`, it stands above them.

Once it is in the scrollback, it is drawn again only when the screen is, such as after a resize or a theme change.

`render(default, ctx)` draws it all yourself. `ctx` has `width`, `height`, `version`, `cwd`, `branch`, `provider` and `model`.

## Show something from your plugin

Export `dashboard_items`. You do not need to know whether the dashboard is there.

```lua
mote.extensions.export("dashboard_items", function(ctx)
    return { { id = "latest", label = "news", text = "Version 2 is out", token = "text.primary" } }
end)
```

Give `rows` in place of `text` for more than one row. The function is called when the dashboard is drawn: at the start, and after the size, the theme, the look, the model or the branch changes. It must not wait, so read what you need before.
