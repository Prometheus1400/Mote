# mote.ask

Lets the model ask you something while it works, and go on with your answer.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.ask" } }
```

```text
? Where should the client keep its cache?
  ▸ 1 In memory  Fast, and gone after a restart
    2 On disk    Survives a restart, needs cleaning up
      Type your own answer
  ↑/↓ select · enter answer · esc skip
```

An option can have a preview: a mockup, some code or a config, for choices you have to see. It shows the option under the cursor, beside the options or, in a narrow terminal, below them:

```text
? Which layout?
  ▸ 1 Split                 ╭──────────────────╮
      Files stay in view    │ ┌─────┬────────┐ │
    2 Single                │ │files│ editor │ │
      More room for code    │ └─────┴────────┘ │
                            ╰──────────────────╯
      Type your own answer
  ↑/↓ select · enter answer · esc skip
```

The question takes the place of the composer. Whatever you type is an answer in your own words and goes into the last row, from any option, with the keys you have in the composer. The cursor shows there while that row is selected, and is hidden while an option is. A message you had begun is put aside and comes back with its cursor when the question closes.

| Key | Result |
| --- | --- |
| Up, Down | Select an option, or the row for your own words |
| Enter | Answers with it, or with what you typed. `2` stands for the second option |
| Space | Checks an option, where several can be chosen |
| Left | Goes back to the question before, and to the answer you gave |
| Esc | Closes the question. The model is told, and goes on |

With something typed, Space and the arrows edit it.

A model can ask up to four questions in one call, and they come one after the other. Text you add to checked options goes along with them. Commands such as `/steer` still work, and Alt+Enter queues a message as before.

For its first 400 ms a question ignores Enter, which may have been meant for something else. To stop the turn, press Esc twice, or Ctrl+C. With `mote.vim` in Insert mode, the first Esc goes to Normal mode as usual. While an [agent's conversation](../subagents/README.md#open-an-agent) is on screen, the question waits out of sight.

While a question is open, Mote [tells the terminal](../../docs/book/usage.md#status-in-your-terminal) that it waits for an answer.

The tool exists only where there is a terminal. Without one, and in the agents of `mote.subagents`, the model asks in its reply instead.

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
        frame = {               -- false: none
            top = "", bottom = "",      -- repeated from side to side; "" is a blank row, false none
            background = "message.userBackground",
        },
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
            own = "Type your own answer", open = "Type your answer", back = "← back", skip = "esc skip",
            waiting = "waiting for you",    -- in the row of mote.activity
            more = "%d more rows", no_preview = "no preview",
        },
        hint = true,            -- the row that names the keys
        tokens = {
            mark = "accent", question = "text.primary", answered = "text.muted", marker = "accent",
            selected = "accent", option = "text.primary", description = "text.muted", hint = "text.muted",
            preview = "text.secondary", border = "text.muted", frame = "composer.border",
            text = "text.primary", placeholder = "composer.placeholder",
        },
        render = nil,           -- function(shown, ctx, default) draws it yourself
    },
} }
```

A look can bring its own `{ widget = … }` with [`ui.options`](../README.md#restyle-a-plugin-from-a-look). Your options win.

## Use it from another plugin

Your own Lua can ask too, for example before a risky command:

```lua
mote.tools.register_check("shell", function(ctx)
    if not ctx.tool.args.command:find("git push", 1, true) then return end
    local result = mote.extensions.get("mote.ask", "ask")({ questions = { {
        question = "Let the model run this?\n" .. ctx.tool.args.command,
        options = { "Yes", "No" },
    } } })
    local answer = result.answers[1]
    if not answer or answer.chosen[1] ~= "Yes" then
        return { rejected = true, content = "The user said no. " .. (answer and answer.text or "") }
    end
end)
```

It waits for the answer and returns `{ skipped, answers }`. Each answer has `question`, `name`, `chosen` (labels) and `text`. The events are `ask.opened` and `ask.closed`. [`types.lua`](types.lua) lists every field.
