# mote.todo

A list of what is left to do. The model keeps it while it works, and you see it above the composer.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.todo" } }
```

```text
Todo 1/4
│ ✓ Read the parser
│ ▸ Write the tests
│ ○ Fix the empty line
╰ ○ Update the changelog
```

| Key | Result |
| --- | --- |
| Ctrl+Shift+T | Shows the list as one row with the current todo, or in full again |

Some terminals keep Ctrl+Shift+T for themselves, and without the [kitty keyboard protocol](https://sw.kovidgoyal.net/kitty/keyboard-protocol/) it arrives as Ctrl+T, which toggles thinking in the transcript. Choose another `key` there.

When there are more todos than rows, what is in progress stays, then what comes next, then what was finished last. The last row counts the rest. A finished list stays until your next message. While an [agent's conversation](../subagents/README.md#open-an-agent) is on screen, the list is hidden, since it belongs to the main one.

## The tool

`todo` does several changes in one call, so finishing one todo and starting the next is one call.

| Argument | Meaning |
| --- | --- |
| `add` | Titles, in the order to do them. `before` puts them ahead of a todo |
| `done` | Numbers of finished todos |
| `start` | What it works on now, in place of what it worked on before |
| `remove` | Numbers of todos that are no longer needed |
| none | Returns the whole list |

A call with a number that does not exist changes nothing. Adding to a list where everything is done starts a new one.

The list is saved in the session, so it survives `/reload` and compaction. A fork starts with the list as it was at that point. An agent of `mote.subagents` has its own list.

## Options

These are the defaults. Give only what you want to change.

```lua
{ "mote.todo", opts = {
    about = "…",                -- what the model reads about when to use it
    remind = false,             -- see below
    key = "ctrl+shift+t",       -- false: no key
    widget = {                  -- false: no list on screen
        max_rows = 8,
        collapsed = false,      -- true: start as one row
        heading = "Todo",       -- "": no such row
        margin = nil,           -- blank columns, as in mote.widgets
        rail = { row = "│ ", last = "╰ " },
        icons = { done = "✓", active = "▸", open = "○" },
        separator = " · ",
        words = { progress = "%d/%d", done = "%d done", open = "%d more" },
        tokens = {
            heading = "text.secondary", progress = "text.muted", rail = "text.muted", more = "text.muted",
            done_icon = "success", active_icon = "accent", open_icon = "text.muted",
            done = "text.muted", active = "text.primary", open = "text.secondary",
        },
        render = nil,           -- function(list, ctx, default) draws it yourself
    },
} }
```

With `remind = true`, a model that changed the list and ends its turn with todos left is asked once to go on or to bring the list up to date. It is off because a turn often ends for a good reason, such as a question for you or a background process, and then the model answers twice. A function gets the list and returns the text, or nil to say nothing.

A look can bring its own `{ widget = … }` with [`ui.options`](../README.md#restyle-a-plugin-from-a-look). Your options win. The place among other rows is an option of [`mote.widgets`](../widgets/README.md).

## Use it from another plugin

| Name | What it does |
| --- | --- |
| `mote.extensions.get("mote.todo", "get")()` | `{ items, done, total }`. Each item has an `id`, a `title` and a `status`: `open`, `active` or `done` |
| `… "change")({ add = { "Tidy up" } })` | Changes it as the tool does, and returns it |
| `mote.on("todo.changed", fn)` | The same table after every change |

[`types.lua`](types.lua) lists every field.
