# mote.activity

One row above the composer. While a turn runs it shows what Mote is doing. When the turn ends it shows what it took:

```text
⡠⠛ read, shell · 12s · 1.2K out
48K in · 1.2K out · cache 80% · 41s · 3m ago
```

```lua
{ "Prometheus1400/Mote", plugins = { "mote.activity" } }
```

The six default frames build Mote's [particle mark](../../assets/README.md) from its small end and let it go from there.

The looks of [`mote.ui.presets`](../presets/README.md) have no working row of their own, only options for this one.

## Change how it looks

These are the defaults. Give only what you want to change; a list replaces the default list. The choices of a look, from [`ui.options`](../README.md#restyle-a-plugin-from-a-look), come between these and yours.

```lua
{ "mote.activity", opts = {
    separator = " · ",
    gap = 1,                                   -- blank rows between the text and the row
    margin = nil,                              -- blank columns, as in mote.widgets
    working = {
        frames = { "⡀ ", "⡠ ", "⡠⠛", "⡠⠛", "⠠⠛", " ⠛" },  -- one frame stops the animation
        interval_ms = 140,
        label = "working",                     -- when no tool runs
        suffix = "",
        bold = false,
        around = { " · ", "" },                -- before and after the parts
        hint = false,                          -- "to interrupt" adds "esc to interrupt"
        call = false,                          -- true: what the running call does
        parts = { "attempt", "elapsed", "output" },
        tokens = { icon = "accent", label = "text.primary", parts = "text.muted" },
    },
    summary = {
        prefix = "",
        parts = { "status", "input", "output", "cache", "elapsed", "age" },
        token = "text.muted",
    },
} }
```

- `working = false` or `summary = false` leaves that row blank. `view = false` draws nothing and keeps the exports and the event.
- `working.call = true` shows the running call instead of the tool names: its icon, from a [Nerd Font](https://www.nerdfonts.com), then the command, path or other argument that identifies it, its own time from one second on, and `+2` when two more wait. The last call stays, with a red icon if it failed, until the next reply. Give a table to change `icons` and `tokens`, by tool name.

  ```text
  ⡠⠛ 12s · 1.2K out ·  cargo test --lib · 3s · +1
  ```
- Both rows have the same place, right above what is next, so the composer stays put when a turn ends.
- The parts are `status` (only when stopped or failed), `step`, `attempt` (only on a retry), `retry` (why and how long Mote waits before it sends a failed request again; Mote shows this itself as `mote/retry`, so it is off by default; to have it only here, hide that with [`mote.widgets`](../widgets/README.md)), `tools`, `input`, `output`, `cache`, `elapsed` and `age` (after a minute). A part with nothing to say is left out, and a summary that does not fit drops the tokens first and the time last.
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

A plugin can also say what the turn does now. If it exports `activity_label`, a function that returns a text or nil, the working row shows that text instead of the tool names. [`mote.ask`](../ask/README.md) says `waiting for you` this way.

[`types.lua`](types.lua) lists every field. A session you resume starts with no turn, since Mote does not save how long turns took.
