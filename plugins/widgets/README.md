# mote.widgets

The order of what plugins show above the composer, such as Mote's own queue, [`mote.activity`](../activity/README.md), [`mote.subagents`](../subagents/README.md) and [`mote.dock`](../dock/README.md). Without it they are in the order of your `init.lua`.

```lua
{ "Prometheus1400/Mote", plugins = {
    "mote.activity", "mote.subagents", "mote.dock",
    { "mote.widgets", opts = {
        order = { "*", "mote.subagents", "mote.activity" },
        views = { ["mote.subagents"] = { max_rows = 6 } },
    } },
} }
```

Views below the composer, such as the dock, have the same order among themselves. It moves the views and does not draw them, so their keys and clicks work as before.

## Options

These are the defaults. Give only what you want to change; a list replaces the default list. A look can bring its own choices, which come between these and yours.

```lua
{ "mote.widgets", opts = {
    order = { "*" },            -- from the top
    gap = 0,                    -- blank rows between two of them
    top = 1,                    -- blank rows between the text and the first one
    margin = nil,               -- blank columns at the sides; nil is the look's, or 0
    views = {},                 -- settings by name; false hides one, true shows one that a plugin hides
    layout = nil,               -- function(default, ctx) has the last word
} }
```

An entry of `order` is one of these:

| Entry | Places |
| --- | --- |
| `"mote.dock"` | Every view of that plugin |
| `"mote.dock/dock"` | One view of it |
| `"*"` | Every view that no other entry names, except for those that a plugin hides. Without it they are all hidden |
| `"mote/queue"`, `"mote/retry"` | Mote's own rows for the messages that wait, and for the wait before a failed request is sent again |
| `{ "mote.dock", gap = 1 }` | Any of these, with settings for this place |

| Setting | Meaning |
| --- | --- |
| `gap` | Blank rows above it, instead of the general `gap`. A view that shows nothing has none |
| `max_rows` | The most rows it gets. The list of agents then says how many more there are; a view that does not look at `ctx.height` is cut off. It does not apply while the view has the keys |
| `min_width`, `min_height` | Hide it while the terminal is smaller |

`margin` is for all of Mote's own plugins above and below the composer, with the footer. They go from edge to edge unless you or the look set one. A number is for both sides, and `{ left = 1 }` for one. A plugin's own `margin` option wins over it. Your own views get the full width; [`in_margin`](../README.md#restyle-a-plugin-from-a-look) gives them the same margins.

`layout(default, ctx)` gets the list that these options make and returns another. For example, to hide the agents while the dock is open:

```lua
layout = function(default, ctx)
    local open = false
    for _, view in ipairs(ctx.views) do open = open or view.owner == "mote.dock" and view.focused end
    if not open then return default end
    local out = {}
    for _, view in ipairs(default) do
        if view.owner ~= "mote.subagents" then out[#out + 1] = view end
    end
    return out
end
```

A plugin can suggest to hide a view that shows the same as its own. `mote.queue` does so with `mote/queue`. What you write here wins: name the view in `order`, or set `views = { ["mote/queue"] = true }`.

A plugin that shows work in progress keeps doing that work while it is hidden. The row that names [another session on screen](../../docs/design/frontend.md) is not a view, and stays next to the composer. Running tool calls stay above all views.

A look can bring its own options for it with [`ui.options`](../README.md#restyle-a-plugin-from-a-look). It is built on [`mote.ui.register_layout`](../../docs/design/frontend.md#views-from-plugins), which you can also use without this plugin. [`types.lua`](types.lua) lists every field.
