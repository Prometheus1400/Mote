# mote.stash

Puts the text in the composer aside, so you can send something else first.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.stash", "mote.line" } }
```

| Key or command | Result |
| --- | --- |
| Ctrl+Shift+S | Puts the text aside. With something stashed, swaps the two, or takes it back into an empty composer |
| `/stash pop` | Takes it back |
| `/stash clear` | Discards it |

With [`mote.line`](../line/README.md), the footer shows what is stashed. Without it, the key and the command work, but nothing shows that there is a stash.

```text
 ~/work/mote · on main · stash · fix the retry…        gpt-5 · medium · 25% context
```

There is one stash per session. It also works in an [agent's conversation](../subagents/README.md#open-an-agent), so you can carry text from one to the other. Undo brings back the text that a swap replaced.

The stash is saved in the session, so it is there after `/reload` and when you resume. Text stashed while a turn runs is saved when the turn ends, and lost if Mote quits before that. Like your prompts, what you stashed stays in the session's file after you take it back or discard it, and forks inherit it.

Not every terminal can send Ctrl+Shift+S. Without the [kitty keyboard protocol](https://sw.kovidgoyal.net/kitty/keyboard-protocol/) it arrives as Ctrl+S, so choose another `key` there or use the command.

## Options

These are the defaults. Give only what you want to change.

```lua
{ "mote.stash", opts = {
    key = "ctrl+shift+s",       -- false: no key
    command = "stash",          -- its name; false: no command
    line = {                    -- false: not in the footer
        label = "stash",
        separator = " · ",
        preview_columns = 96,
        tokens = { label = "accent", separator = "text.muted", preview = "text.muted" },
        render = nil,           -- function(text, ctx, default) draws it yourself
    },
} }
```

A look can restyle `line`, or set it to `false`, with [`ui.options`](../README.md#restyle-a-plugin-from-a-look). Your options win.

## Use it from another plugin

| Name | What it does |
| --- | --- |
| `mote.extensions.get("mote.stash", "get")()` | The stashed text, or nil |
| `… "set")(text)` | Replaces it. Nil discards it |
| `mote.on("stash.changed", fn)` | `{ present }` when it changes |

Its place, colour and width in the footer are options of `mote.line`, under the name `mote.stash/draft`. A footer that is not `mote.line` can call `get` in `mote.ui.register_status`.
