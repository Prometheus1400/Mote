# mote.activity

One row above the composer. While a turn runs it shows what Mote is doing. When the turn ends it shows what it took:

```text
⠹ read, shell · 12s · 1.2K out
48K in · 1.2K out · cache 80% · 41s · 3m ago
```

```lua
{ "Prometheus1400/Mote", plugins = { "mote.activity" } }
```

The looks of [`mote.ui.presets`](../README.md) leave out their own working row when this one is there. They still show the wait before a failed request is sent again.

## Change how it looks

These are the defaults. Give only what you want to change; a list replaces the default list.

```lua
{ "mote.activity", opts = {
    separator = " · ",
    working = {
        frames = { "⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏" },  -- one frame stops the animation
        interval_ms = 100,
        label = "working",                     -- when no tool runs
        parts = { "attempt", "elapsed", "output" },
        tokens = { icon = "accent", label = "text.primary", parts = "text.muted" },
    },
    summary = {
        parts = { "status", "input", "output", "cache", "elapsed", "age" },
        token = "text.muted",
    },
} }
```

- `working = false` or `summary = false` leaves that row blank. `view = false` draws nothing and keeps the exports and the event.
- The parts are `status` (only when stopped or failed), `step`, `attempt` (only on a retry), `retry` (why and how long Mote waits before it sends a failed request again; every look shows this itself, so it is off by default), `tools`, `input`, `output`, `cache`, `elapsed` and `age` (after a minute). A part with nothing to say is left out, and the summary drops parts from the left when it does not fit.
- While [another session](../../docs/design/extension-host.md#sessions-of-a-plugin) is on screen, the row says only whether that one works. `ctx.shown` is set then.
- `render(turn, ctx, default)` draws a row yourself, for `working` or `summary`:

```lua
summary = { render = function(turn, ctx, default)
    if turn.status == "completed" then return { spans = { { text = "✓ " .. turn.text.elapsed, token = "success" } } } end
    return default
end }
```

## Use it from another plugin

| Name | What it gives |
| --- | --- |
| `mote.extensions.get("mote.activity", "get")()` | The running turn, or the last one. `nil` before the first |
| `mote.extensions.get("mote.activity", "format")(turn, parts)` | Those parts as one string |
| `mote.extensions.get("mote.activity", "draws_working")()` | Whether it shows a running turn. A look can then leave out its own row |
| `mote.on("activity.changed", fn)` | The turn, each time it changes |

[`types.lua`](types.lua) lists every field. A session you resume starts with no turn, since Mote does not save how long turns took.
