# mote.web-search

Gives the model a `web_search` tool.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.web-search" } }
```

```text
• searched the web for newest stable Rust version · 3 sources
```

By default it uses the search your model's provider has. Each search is a request of its own to the model in use, with your normal sign-in, and it counts towards your usage. The model gets the answer and a numbered list of the pages it cites. Press Ctrl+O or F2 to expand the result and read them. It can also name up to 20 pages to read for the answer.

This works with OpenAI, ChatGPT and Anthropic connections, and with your own servers that speak the OpenAI Responses or Anthropic Messages API and offer search. Chat Completions servers and OpenCode Go have no search. With those, set `model` to one that has it, or give your own `search`.

## Options

These are the defaults. Give only what you want to change.

```lua
{ "mote.web-search", opts = {
    about = "…",           -- what the model reads about when to search
    model = nil,           -- "connection:model-id" to search with, instead of the model in use
    effort = nil,          -- reasoning effort for the search; nil is the session's
    instructions = "…",    -- what the searching model is told
    max_sources = 10,
    search = nil,          -- your own function, below
} }
```

## Another service

`search` replaces the provider's search. It gets the request (`query`, and `urls` to read as well) and Mote's Lua API, and returns a text, or `{ text, sources }`:

```lua
{ "mote.web-search", opts = {
    search = function(request, mote)
        local job = mote.process.spawn({ command = { "my-search", request.query } })
        job:wait()
        return { text = job:output(), sources = { { url = "https://…", title = "…" } } }
    end,
} }
```

Other plugins can search too: `mote.extensions.get("mote.web-search", "search")(query)` takes a text or a request, and returns `{ text, sources }`. [`types.lua`](types.lua) lists every field.
