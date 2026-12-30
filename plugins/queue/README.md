# mote.queue

What you send while Mote works waits for the end of the turn. You can still send it sooner, change it or drop it.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.queue" } }
```

```text
↳ 2 queued
    steer also check the tests
    queue then update the changelog
  enter to steer · up to manage
```

| Key | Result |
| --- | --- |
| Enter, while a turn runs | Queues the message. Without this plugin, Enter steers the turn |
| Enter, empty composer | Every queued message steers the running turn, which reads it at its next step. Enter again stops the turn and sends them now, as one message. With no turn running, sends them all |
| Up, empty composer | Moves to the list, on the newest message |
| Esc | Stops the turn. Queued messages stay, paused, until you send them. Messages that were already steering go back into the composer |

In the list:

| Key | Result |
| --- | --- |
| Up, Down | Select |
| Enter | Steers with that message. If it already steers, stops the turn and sends it now. The rest of the queue follows |
| Tab, `e` | Takes it out of the queue and into the composer |
| Backspace, Delete, `d` | Removes it |
| Esc | Back to the composer |

Commands such as `/help` run at once and are not queued. `/steer TEXT` still corrects the turn directly. In an [agent's conversation](../subagents/README.md#open-an-agent) all of this is about that agent's queue. The queue is not saved: it is lost when Mote quits.

## Options

These are the defaults. Give only what you want to change.

```lua
{ "mote.queue", opts = {
    enter = true,               -- false: Enter steers, Alt+Enter queues
    keys = {                    -- false: no key
        send = "enter", manage = "up",
        up = "up", down = "down", act = "enter", leave = "escape",
        edit = { "tab", "e" }, remove = { "backspace", "delete", "d" },
    },
    max_rows = false,           -- a number: show at most that many messages
    preview_columns = 100,
    margin = nil,           -- blank columns, as in mote.widgets
    indent = "  ",          -- before a message
    marker = "▸ ",
    separator = " · ",
    header = true,
    hints = true,
    words = { header = "↳ %d queued", steering = "steer ", follow_up = "queue " },
    tokens = { header = "accent", steering = "warning", text = "text.secondary" },
    render = nil,               -- function(items, ctx, default) draws it yourself
} }
```

`up`, `down`, `act` and `leave` need a key. [`types.lua`](types.lua) lists every word and token.
With `header = false`, the hint is indented to the messages instead of a heading that is not drawn.

A look can bring its own options with [`ui.options`](../README.md#restyle-a-plugin-from-a-look). Yours win. It cannot change the keys. The looks of [`mote.ui.presets`](../presets/README.md) do this. Without this plugin, Mote shows the queue as muted rows, the view `mote/queue`, which this one [suggests to hide](../../docs/design/frontend.md#order-and-visibility).

It is built on [`mote.queue`](../../docs/design/extension-host.md#the-queue) in the API, which any plugin can use. To move the list, use [`mote.widgets`](../widgets/README.md) with the name `mote.queue/queue`.
