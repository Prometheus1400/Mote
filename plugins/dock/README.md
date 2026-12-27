# mote.dock

One place below the composer for work that goes on beside the conversation. It shows rows from any plugin that offers them, such as [`mote.processes`](../processes/README.md), and nothing while there are none.

```text
2 processes · down to open
```

```text
› web-dev · running 3m 12s · npm run dev
  tests · running 8s · cargo test
enter look · x stop · escape back
```

```lua
{ "Prometheus1400/Mote", plugins = { "mote.processes", "mote.dock" } }
```

| Key | Result |
| --- | --- |
| Down, with an empty composer | Opens the list |
| Up, Down | Selects a row. Up on the first one goes back to the composer |
| Enter | Opens it, such as the conversation of an [agent](../subagents/README.md), or shows its details, such as the newest output |
| x | Stops it |
| Esc | Back |

While the conversation of a row is on screen, the row says `open`, and a first row, `main`, goes back.

## Options

These are the defaults. Give only what you want to change; a list replaces the default list. A look can bring its own choices for how it looks, which it exports as `dock_options`. They come between these and yours.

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
    words = { to_open = "to open", open = "open", look = "look", stop = "stop", back = "back", shown = "open" },
    hints = true,
    keys = { open = { "down" }, up = "up", down = "down", inspect = "enter", stop = "x", close = "escape" },
    tokens = {
        summary = "text.secondary", hint = "text.muted", label = "text.primary", selected = "accent",
        status = "text.secondary", detail = "text.muted", title = "accent", output = "text.secondary", error = "error",
    },
} }
```

`render(rows, ctx, default)` draws it yourself. `ctx.focused` says whether it is open.

## Show rows from your plugin

Export `dock_rows`. You do not need to know whether the dock is there.

```lua
mote.register_export("dock_rows", function()
    return { {
        id = "sync", label = "sync", status = "running", singular = "job",
        inspect = function(lines) return { title = "sync", lines = log } end,
        stop = function() cancel() end,
    } }
end)
mote.emit("dock.changed", {})   -- after your rows change
```

A row with `open = function() handle:show() end` opens [a session](../../docs/design/extension-host.md#sessions-of-a-plugin) instead; give its id as `session`.

[`types.lua`](types.lua) lists every field.
