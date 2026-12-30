# mote.dock

One place below the composer for work that goes on beside the conversation. It shows rows from any plugin that offers them, such as [`mote.processes`](../processes/README.md), and nothing while there are none.

```text
• 2 processes · down to open
```

```text
› • web-dev · running 3m 12s · npm run dev
  • tests · running 8s · cargo test
enter details · x stop · escape back
```

Enter shows more about a row, in place of the composer. For a process, that is its status, its command and its output, which you can scroll:

```text
────────────────────────────────────────────
• web-dev

Status:    running
Runtime:   3m 12s
Command:   npm run dev
Directory: site
PID:       4711

Output:
╭──────────────────────────────────────────╮
│ GET / 200 in 12ms                        │
│ GET /favicon.ico 404 in 2ms              │
│ GET /app.js 200 in 31ms                  │
╰──────────────────────────────────────────╯
lines 227–229 of 229 · up/down scroll · x stop · escape back
```

Escape brings back the list and the composer, with any text that was in it. In a low terminal the line, the box and then the last fields are left out. A terminal has one place for the composer: if another plugin, such as [`mote.ask`](../ask/README.md), has it, its view stays until it is done.

It follows new output while you are at the end, and keeps its place when you scroll back. When the process ends, it stays open and says how, until you leave.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.processes", "mote.dock" } }
```

| Key | Result |
| --- | --- |
| Down, with an empty composer | Opens the list |
| Up, Down | Selects a row. Up on the first one goes back to the composer. In the details of a row, scrolls its output |
| Page Up, Page Down | Scrolls that output by a page |
| Enter | Opens it, such as the conversation of an [agent](../subagents/README.md), or shows its details, such as its output |
| x | Stops it |
| Esc | Back |

While the conversation of a row is on screen, the dock is hidden, since it is about the main one. Down still opens it: that row says `open`, and a first row, `main`, goes back.

## Options

These are the defaults. Give only what you want to change; a list replaces the default list. The choices of a look, from [`ui.options`](../README.md#restyle-a-plugin-from-a-look), come between these and yours.

```lua
{ "mote.dock", opts = {
    area = "below-composer",  -- or "above-composer"
    max_rows = 6,
    inspect_rows = 12,
    refresh_ms = 1000,
    separator = " · ",
    margin = nil,           -- blank columns, as in mote.widgets
    marker = "› ",
    main = "main",
    heading = "",           -- a row above the open list
    rail = { row = "", last = "" },           -- before each row of the list, and before the last one
    parts = { "label", "status", "shown", "detail" },   -- what a row shows; a narrow one is cut at its end
    icons = {               -- by state; a list is the frames of a moving icon; false for none
        running = "•", starting = "·", stopping = "◌", waiting = "?",
        succeeded = "✓", failed = "×", stopped = "■",
    },
    interval_ms = 100,      -- how long each frame stays
    rule = "─",               -- repeated above what Enter shows, or false
    border = { "╭", "─", "╮", "│", "╰", "╯" },  -- around the output, or false
    words = {
        to_open = "to open", open = "open", look = "details", stop = "stop", back = "back", shown = "open",
        scroll = "scroll", status = "Status", output = "Output", empty = "no output yet", lines = "lines %d–%d of %d",
    },
    hints = true,
    keys = {
        open = { "down" }, up = "up", down = "down", page_up = "pageup", page_down = "pagedown",
        inspect = "enter", stop = "x", close = "escape",
    },
    tokens = {
        summary = "text.secondary", hint = "text.muted", label = "text.primary", selected = "accent",
        status = "text.secondary", detail = "text.muted", title = "accent",
        rule = "composer.border", border = "text.muted", field = "text.muted", value = "text.primary",
        output = "text.secondary", error = "error",
        heading = "accent", rail = "text.muted",
        icons = {           -- the colour of each state's icon
            running = "success", starting = "text.muted", stopping = "warning", waiting = "warning",
            succeeded = "success", failed = "error", stopped = "text.muted",
        },
    },
} }
```

### Icons and colours

A row's state picks its icon and colour. [`mote.processes`](../processes/README.md) and [`mote.subagents`](../subagents/README.md) also take `dock.icon`, to tell their kinds apart. The state still gives the colour. With a [Nerd Font](https://www.nerdfonts.com), for example:

```lua
{ "mote.dock", opts = {
    heading = "Running",
    rail = { row = "│ ", last = "╰ " },
    icons = { running = { "●", "●", "•", "·", "•" } },   -- a slow pulse
    interval_ms = 400,
} },
{ "mote.processes", opts = { dock = { icon = "\u{f018d}" } } },   -- a terminal
{ "mote.subagents", opts = { dock = { icon = "\u{f06a9}" } } },   -- a robot
```

Colours are [theme tokens](../../docs/design/terminal-appearance.md), not fixed ones, so they follow your theme.

`area` places the list. `render(rows, ctx, default)` draws it yourself: `ctx.view` is `"dock"` for the list and `"dock-details"` for what Enter shows, and `ctx.focused` says whether it has the keys.

## Show rows from your plugin

Export `dock_rows`. You do not need to know whether the dock is there.

```lua
mote.extensions.export("dock_rows", function()
    return { {
        id = "sync", label = "sync", status = "running", singular = "job",
        state = "running",   -- picks the icon and its colour
        -- The last `count` lines, without the newest `skip`.
        inspect = function(count, skip)
            local last = #log - skip
            local lines = table.move(log, math.max(1, last - count + 1), last, 1, {})
            return { status = "running", fields = { { label = "Every", value = "hour" } }, lines = lines, total = #log }
        end,
        stop = function() cancel() end,
    } }
end)
mote.emit("dock.changed", {})   -- after your rows change
```

Mote asks for the details again on every redraw, also after you no longer return the row, so that the user sees how it ended.

To show something yourself when there is no dock, check `#mote.extensions.providers("shows_dock_rows") == 0`. Another plugin that shows these rows should export it too.

A row with `open = function() handle:show() end` opens [a session](../../docs/design/extension-host.md#sessions-of-a-plugin) instead; give its id as `session`.

[`types.lua`](types.lua) lists every field.
