# Recipes

Each of these is a whole `~/.config/mote/init.lua`. Copy one, run
`mote plugins install`, and start Mote. The [plugins](../../plugins/README.md)
have the options of each part.

## A footer and a working row

```lua
return {
    { "Prometheus1400/Mote", plugins = { "mote.line", "mote.activity" } },
}
```

On a narrow terminal, the footer clips text without splitting joined emoji or
other graphemes.

## Vim keys in the composer

```lua
return {
    { "Prometheus1400/Mote", plugins = {
        { "mote.vim", opts = { keys = { insert = { jj = "normal_mode" } } } },
    } },
}
```

## Compact tool summaries

```lua
return {
    { "Prometheus1400/Mote", plugins = {
        { "mote.tools", opts = { layout = "summary" } },
    } },
}
```

## Background commands and subagents

The dock below the composer lists what runs. Subagents need a model: see
[choose its model](../../plugins/subagents/README.md#choose-its-model).

```lua
return {
    { "Prometheus1400/Mote", plugins = {
        "mote.processes", "mote.subagents", "mote.dock",
    } },
}
```

## Ask before a push

A check runs before each call of one tool. This one asks you, with
[`mote.ask`](../../plugins/ask/README.md) before the model pushes.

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

return {
    { "Prometheus1400/Mote", plugins = { "mote.ask" } },
}
```

## A local model

This one is `~/.config/mote/connections.json`, beside `init.lua`. Then run
`mote --connection ollama --model qwen3-coder`.

```json
{
  "ollama": {
    "api": "openai-chat",
    "base_url": "http://localhost:11434/v1",
    "auth": "none",
    "models": [{ "id": "qwen3-coder", "context_window": 32768 }]
  }
}
```
