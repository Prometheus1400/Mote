# mote.subagents

The agent gives a task to another agent, carries on, and gets a message with the answer. That message starts a turn if none is running.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.subagents", "mote.dock" } }
```

Each agent is a Mote of its own, with its own saved session. It loads your `init.lua`, so your tools, checks and memory apply to it. It runs on [the model](#choose-its-model) that its file or the call names. When it has answered, its process ends. A follow-up continues the session, also after `/reload` or a restart.

Agents that run are listed above the composer, with their model and effort, the size of their context, the time and what they do now:

```text
Agents
│ ⠹ reviewer · gpt-6-luna/high · Check the session diff · 41k · 1m 12s · read src/store/mod.rs
╰ ⠹ gpt-6-luna/low · Find every caller of send · 12k · 48s · $ rg "send\("
```

`/agents` lists the agents of the session, also the finished ones, and opens or stops one.

[`mote.dock`](../dock/README.md) is optional. With it, running agents are also in the dock, where you can open or stop them. A finished agent leaves the dock and the list above the composer. The main agent can still read its answer and give it more to do.

## Open an agent

Enter on its row in the dock, or Open in `/agents`, puts its conversation in place of the main one. The main agent goes on meanwhile.

You can tell the two apart: a bar above the composer names the agent and its model, the composer has the same colour and says `Message reviewer…`, and the transcript starts with the agent's name. The colour is the one in its file. What plugins show about the main conversation is gone until you go back, the list of agents included. Down in an empty composer still opens the dock, to go to another agent.

- What you type goes to the agent: a correction while it works, a new message when it has finished. The main agent hears of what came of it, but does not start a turn for it.
- Esc goes back and stops nothing. Ctrl+C stops the agent's turn.
- Text you have not sent stays with the conversation you wrote it in.
- Commands that act on the main conversation, such as `/compact`, are refused until you go back.

## Define an agent

One Markdown file per agent. The text below the header is its prompt.

```markdown
---
name: reviewer
description: Finds bugs in a diff
tools: read, shell
model: gpt-6-luna
effort: high
---

Review only the diff you are given. For each bug, give the file, the line and an input that shows it.
```

| Field | Meaning | Default |
| --- | --- | --- |
| `name` | What the agent calls it | The file's name |
| `description` | When to use it. The agent reads this | Required |
| `tools` | The only tools it gets. `mcp__github__*` means all that start so | All that are not hidden |
| `hide` | Tools it does not get, written the same way. They go before `tools` | None |
| `model` | What it runs on: a model of `/model`, a name from `models`, or `inherit` for the model of the agent that starts it | None: each call has to name one |
| `effort` | How hard it thinks, such as `high` | That of the model |
| `color` | The colour of its name above the composer and in the dock: `accent`, `success`, `warning`, `error`, `text.primary`, `text.secondary` or `text.muted` | None |
| `hidden` | `true`: only plugins can start it | `false` |

Files are read from `~/.agents/agents`, then from `.agents/agents` in each folder from the repository's root down to yours. The nearest one with a name wins. The plugin brings one, [`general`](general.md), and your own `general.md` replaces it. A file with a mistake is named in a notice, and the others still load. Use `/reload` after a change.

`hide` adds to the [option](#options) of that name, which is for every agent. The agents that this one starts do not get these tools either. A name that no tool has hides nothing and is no mistake, so check the spelling. An agent that has `shell` can still change files without `edit` and `write`.

## Choose its plugins

An agent loads your `init.lua`, with all its plugins. Hiding a plugin's tools leaves its checks and prompts in place. To leave out the whole plugin, look at `MOTE_SUBAGENT`, which is set only in an agent:

```lua
{ "mote.infinite-context", enabled = os.getenv("MOTE_SUBAGENT") == nil },
```

It holds JSON, in which `agent` is the agent's name and `depth` is 1 for an agent of the main one and 2 for an agent of that. To choose by name, read it at the top of `init.lua`:

```lua
local text = os.getenv("MOTE_SUBAGENT")
local agent = text and mote.json.decode(text).agent -- nil in your own session
```

```lua
{ "mote.infinite-context", enabled = agent ~= "reviewer" },
```

Leave `mote.subagents` on: it hides the tools the agent does not get.

## Choose its model

The first of these that names a model wins:

1. The call. The agent can give `model` and `effort` with every `start`.
2. The agent's file: `model` and `effort`.
3. For the agent that comes with the plugin: `general.model` and `general.effort` in the options.

If none does, nothing starts, and the agent is told which models there are. So `general` needs a model with every call, until you give it one:

```lua
{ "mote.subagents", opts = {
    general = { model = "gpt-6-luna", effort = "low" },
} }
```

`model = "inherit"` uses the model of the agent that starts it. `general = false` leaves this agent out, so only your own can be started. The option says nothing about a `general.md` of your own: that one has a file.

The agent can choose from what `/model` offers. A model that two connections have is called `connection/model`. To allow only some, or to give them other names, list them:

```lua
models = { "gpt-6-luna", { name = "deep", connection = "anthropic", model = "claude-opus-5-6", effort = "high" } },
```

A name without a `connection` is a model of the current one. The `effort` here is for when the agent chooses this model and gives none. A model that does not have the effort asked for refuses to start; `default` leaves it to the provider.

## What an agent is told

Its system prompt starts with who it is, in place of the lines about Mote and the user: a subagent, its name, and that your main agent gave it the task and sees only its last message. Then come rules for that:

- Later messages are corrections or answers, from the main agent or from you.
- Do what the task asks and no more. Report something destructive instead of doing it.
- If it needs a decision, end the turn with one question. The answer comes as a new message, and it still knows everything.
- The last message stands on its own: the result with paths and lines, how it was checked, and what is still open.

The text of its file follows, then [what every agent gets](../../docs/design/context-and-session-store.md#the-system-prompt): the general rules, your `AGENTS.md` files and skills, and what plugins add. `prompt` in the options changes the part about being a subagent.

## Options

These are the defaults. Give only what you want to change.

```lua
{ "mote.subagents", opts = {
    dirs = { "~/.agents/agents", ".agents/agents" },
    general = {                  -- the agent that comes with the plugin; false leaves it out
        model = nil,             -- nil: every call names one; or a model, or "inherit"
        effort = nil,
    },
    models = {},                 -- models the agent may choose from; empty means all of /model
    hide = { "process", "ask", "todo" }, -- tools no agent gets
    background = true,           -- false: `start` waits for the answer unless the call says otherwise
    max_running = 4,
    max_depth = 2,               -- 1: agents cannot start agents; 2: they can, but those cannot
    max_nested = 2,              -- how many one agent may have running
    prompt = nil,                -- function(default, run) returns what every agent is told first
    quiet_after = 300,           -- seconds without progress before the agent is told; 0 is never
    store = nil,                 -- defaults to agent-sessions under the open session's store
    launch = nil,                -- function(run) changes a run, or refuses it: return nil, "why"
    notify = nil,                -- function(run, event) decides what the agent hears
    command = "agents",          -- its name; false: no command
    picker = { title = "Agents", empty = "no agents", open = "Open", stop = "Stop", back = "Back" },
    widget = {                   -- the list above the composer; false for none
        max_rows = 4,
        heading = "Agents",     -- a look can change all of these; yours win
        margin = nil,           -- blank columns, as in mote.widgets
        frames = { "⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏" },
        interval_ms = 100,
        separator = " · ",
        parts = { "name", "model", "title", "tokens", "time", "activity" },   -- also "id" and "calls"
        rail = { row = "│ ", last = "╰ " },
        words = { starting = "starting", thinking = "thinking", open = "open", stopping = "stopping", more = "+%d more" },
        tokens = {
            heading = "accent", rail = "text.muted", mark = "accent", name = "text.secondary", model = "text.secondary",
            title = "text.primary", facts = "text.muted", activity = "text.secondary", open = "accent", stopping = "warning",
        },
        render = nil,            -- function(runs, ctx, default) draws it yourself
    },
    dock = {
        singular = "agent", plural = "agents",
        icon = nil,           -- instead of the state's icon in the dock
        tokens = { starting = "accent", running = "accent", stopping = "warning" },
        row = nil,               -- function(run, default) changes a row, or drops it by returning nil
    },
} }
```

Agents save their conversations in a separate `agent-sessions` folder under the store shown by `/session`. They stay out of your session picker even when they work in the same directory. To choose another folder, set `store` to an absolute path, a path starting with `~/`, or a path relative to the open session's working directory.

Give each run its own git worktree:

```lua
launch = function(run)
    local folder = ("%s-%d-%d"):format(run.agent, os.time(), math.random(9999))
    local made = mote.process.spawn({ command = { "git", "worktree", "add", "--detach", ".worktrees/" .. folder } })
    if made:wait().code ~= 0 then return nil, made:output() end
    run.cwd = run.cwd .. "/.worktrees/" .. folder
    return run
end
```

`notify` works as in [`mote.processes`](../processes/README.md): return `false` for nothing, `"quiet"` for a message that does not wake the agent, or `{ text = ..., wake = ... }`.

## Use it from another plugin

| Name | What it does |
| --- | --- |
| `mote.extensions.get("mote.subagents", "start")({ task = "...", agent = "reviewer" })` | Starts one, also a hidden one. It takes `model` and `effort` like a call. The agent hears of its answer |
| `… "message")(id, text)` | Corrects one that runs, or continues one that has ended |
| `… "list")()`, `… "get")(id)`, `… "output")(id)` | All runs, one run, its answer |
| `… "stop")(id)` | Stops it |
| `… "show")(id)` | Puts its conversation on screen |
| `mote.on("subagents.changed", fn)` | `{ what, run }` when one starts, makes progress or ends |

[`types.lua`](types.lua) lists every field. To run a session of your own without the agent hearing of it, use [`mote.session.start`](../../docs/design/extension-host.md#sessions-of-a-plugin) directly.

## Why it works this way

- **An agent is another Mote**, because [one process runs one session](../../docs/decisions/0072-session-extension-lifetime.md). It takes [about 16 ms to start and 7 MiB](../../experiments/09-agent-processes/README.md), without MCP servers.
- **A question is an answer.** An agent that needs a decision ends its turn with the question, and the reply continues it. Nothing waits, so nothing can deadlock.
- **`launch` instead of many settings.** Blocked models, approval or a worktree for each agent are a few lines of Lua.

## Limits

- Each agent starts its own MCP servers.
- An agent waits for the agents it starts, because its own turn ends when it answers. With no free place, a call that waits queues, and one that does not is refused.
- Stopping a turn also stops the agents it waits for. The others go on.
- `/reload`, a session change and quitting stop running agents. What they had done is saved, and a message continues them. A `--headless` run exits after its turn, so its calls should `wait`; set `background = false` for that.
- Agents share your folder. Two that edit the same files can undo each other's work, unless `launch` gives each a worktree.
- `process` is hidden because an agent's processes stop when it answers.
- A tool check that wants to ask you something cannot do so in an agent.
- A program that an agent starts inherits `MOTE_SUBAGENT`. If that is Mote, it takes itself for that agent.
