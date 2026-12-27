# mote.ask

Lets the model ask you something while it works, and go on with your answer.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.ask" } }
```

```text
? Where should the client keep its cache?
  ▸ 1 In memory  Fast, and gone after a restart
    2 On disk    Survives a restart, needs cleaning up
  ↑/↓ select · enter answer · or type · esc skip
```

An option can have a preview: a mockup, some code or a config, for choices you have to see. It shows the option under the cursor, beside the options or, in a narrow terminal, below them:

```text
? Which layout?
  ▸ 1 Split                 ╭──────────────────╮
      Files stay in view    │ ┌─────┬────────┐ │
    2 Single                │ │files│ editor │ │
      More room for code    │ └─────┴────────┘ │
                            ╰──────────────────╯
  ↑/↓ select · enter answer · or type · esc skip
```

The question sits above the composer and does not take your keyboard. What you type is an answer in your own words, and the keys below work while the composer is empty.

| Key | Result |
| --- | --- |
| Up, Down | Select an option |
| Enter | Answers with it. With text in the composer, answers with the text. `2` stands for the second option |
| Space | Checks an option, where several can be chosen |
| Left | Goes back to the question before |
| Esc | Closes the question. The model is told, and goes on |
| Click | Answers with that option, or checks it |

A model can ask up to four questions in one call, and they come one after the other. Text you add to checked options goes along with them. Commands such as `/steer` still work, and Alt+Enter queues a message as before.

For its first 400 ms a question ignores Enter, which may have been meant for something else. To stop the turn, press Esc twice, or Ctrl+C. With `mote.vim` in Insert mode, the first Esc goes to Normal mode as usual. While an [agent's conversation](../subagents/README.md#open-an-agent) is on screen, the question waits out of sight.

The tool exists only where there is a terminal. Without one, and in the agents of `mote.subagents`, the model asks in its reply instead.

With [`mote.widgets`](../widgets/README.md), put `"mote.ask"` last in `order`, so the question is right above the composer. Otherwise its place is the one it has in your `init.lua`.

If you hide the view, you cannot answer, and only stopping the turn ends the question.

## Options

These are the defaults. Give only what you want to change.

```lua
{ "mote.ask", opts = {
    about = "…",                -- what the model reads about when to ask
    guard_ms = 400,
    keys = {                    -- false: no key
        up = "up", down = "down", answer = "enter", check = "space", back = "left", skip = "escape",
    },
    widget = {
        mark = "? ",
        marker = "▸ ",
        margin = nil,           -- blank columns, as in mote.widgets
        indent = "  ",          -- before an option
        numbers = true,
        preview = {             -- false: none
            beside = 90,        -- from this many columns it is beside the options
            max_rows = 12,
            border = { "╭", "─", "╮", "│", "╰", "╯" },
        },
        icons = { answered = "✓", checked = "◉", unchecked = "○" },
        separator = " · ",
        words = {
            progress = "%d of %d", select = "↑/↓ select", check = "space check", answer = "enter answer",
            own = "or type", open = "type your answer", back = "← back", skip = "esc skip",
            waiting = "waiting for you",    -- in the row of mote.activity
            more = "%d more rows", no_preview = "no preview",
        },
        hint = true,            -- the row that names the keys
        tokens = {
            mark = "accent", question = "text.primary", answered = "text.muted", marker = "accent",
            selected = "accent", option = "text.primary", description = "text.muted", hint = "text.muted",
            preview = "text.secondary", border = "text.muted",
        },
        render = nil,           -- function(shown, ctx, default) draws it yourself
    },
} }
```

A look exports `ask_options`, a function that returns `{ widget = … }` as above. Your options win.

## Use it from another plugin

Your own Lua can ask too, for example before a risky command:

```lua
mote.register_tool_check("shell", function(ctx)
    if not ctx.tool.args.command:find("git push", 1, true) then return end
    local result = mote.extensions.get("mote.ask", "ask")({ questions = { {
        question = "Let the model run this?\n" .. ctx.tool.args.command,
        options = { "Yes", "No" },
    } } })
    local answer = result.answers[1]
    if not answer or answer.chosen[1] ~= "Yes" then
        return { rejected = true, reason = "The user said no. " .. (answer and answer.text or "") }
    end
end)
```

It waits for the answer and returns `{ skipped, answers }`. Each answer has `question`, `name`, `chosen` (labels) and `text`. The events are `ask.opened` and `ask.closed`. [`types.lua`](types.lua) lists every field.
