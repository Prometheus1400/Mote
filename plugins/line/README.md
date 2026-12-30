# mote.line

The footer, in as many rows as you like. It shows facts about the session and items from any plugin that offers them, such as [`mote.stash`](../stash/README.md).

```text
 ~/work/mote · on main · stash · fix the retry…        gpt-5 · medium · 25% context
```

```lua
{ "Prometheus1400/Mote", plugins = { "mote.stash", "mote.line" } }
```

Only one plugin can draw the footer: the last one in `init.lua`. The looks of [`mote.ui.presets`](../presets/README.md) leave it to this plugin and only tell it how they want it, so without `mote.line` they have no footer.

## Options

These are the defaults. Give only what you want to change; a list replaces the default list. With a look on, the look's own choices come between these and yours.

```lua
{ "mote.line", opts = {
    lines = {
        { left = { "cwd", "branch", "*" }, right = { "model", "effort", "thinking", "context" } },
    },
    separator = " · ",
    margin = nil,               -- blank columns, as in mote.widgets
    tokens = { separator = "text.muted", error = "error" },
    items = {                   -- settings by name; false hides one
        cwd = { token = "text.secondary", cut = "start" },
        branch = { token = "accent", label = "on " },
        provider = { token = "text.muted" },
        model = { token = "text.secondary" },
        effort = { token = "accent" },
        thinking = { token = "message.thinking" },
        context = { hint = "/compact" }, -- muted, then warning from 80% and error from 90%, with the hint; false for none
        queued = { token = "warning" },
        phase = { token = "text.secondary" },
        elapsed = { token = "accent" },
    },
    render = nil,               -- function(default, ctx) draws it all yourself
} }
```

An entry of `left` or `right` is one of these:

| Entry | Shows |
| --- | --- |
| `"model"` | A fact: `cwd`, `branch`, `provider`, `model`, `effort`, `context`, `queued`, `phase` or `elapsed`. The last three only while there is something to say |
| `"thinking"` | `thinking visible` when Ctrl+T is on, even if the provider has sent no thinking yet |
| `"mote.stash"` | Every item of that plugin |
| `"mote.stash/draft"` | One item of it |
| `"*"` | Every item that no other entry names, so a new plugin shows up by itself |
| `function(ctx) … end` | What it returns: a text, a span, `{ spans = … }` or nil |
| `{ "model", min_width = 80 }` | Any of these, with settings for this place |

The settings are `label`, `token`, `min_width`, `cut` (`"start"` or `"end"`, where to shorten it) and `render(default, ctx)`. For example, with a second row for the plugins:

```lua
{ "mote.line", opts = {
    lines = {
        { left = { "cwd", "branch" }, right = { { "provider", min_width = 100 }, "model", "context" } },
        { left = { "*" }, right = { function() return os.date("%H:%M") end } },
    },
    items = { ["mote.stash"] = { token = "warning" } },
} }
```

A row with nothing to show takes no space, so the composer moves when it comes and goes. When a row is too narrow, the longest items on the left are shortened first. The footer is drawn again when something changes, not on a timer: a function that shows the time needs `mote.ui.request_refresh("<status>", 60000)`.

## Show something from your plugin

Export `line_items`. You do not need to know whether `mote.line` is there.

```lua
mote.extensions.export("line_items", function(ctx)
    return { { id = "behind", text = "2 files behind", token = "warning" } }
end)
mote.emit("line.changed", {})   -- after your items change
```

Give `spans` instead of `text` for several colours. `first = true` puts it before the other entries on its side when `*` shows it, unless `lines` names it. `ctx` is what a [`status` hook](../../docs/design/terminal-appearance.md#replacing-one-part-of-the-ui) gets. An item is about the open session, so it is hidden while [another one](../../docs/design/frontend.md#another-session-on-screen) is on screen. `when = "shown"` or `when = "always"` changes that. An item that fails is named in the footer, and the rest stays.

`mote.line` exports `shows_line_items` for plugins that offer something in the footer and may otherwise show it themselves. Check `#mote.extensions.providers("shows_line_items") == 0`; another footer that shows these items should export it too.

A look can bring its own options for it with [`ui.options`](../README.md#restyle-a-plugin-from-a-look).

[`types.lua`](types.lua) lists every field.
