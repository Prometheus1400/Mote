# mote.subagents

**Proposed · 2026-12-26** · Stage 5 of the [plugin plan](plugins.md) · Steps 1 to 4 are built

The agent gives a task to another agent, carries on, and gets a message with the answer.

Kaleb decided on 2026-12-26: opening an agent puts its conversation in place of the main one, agents run in the background by default, and agents may start agents up to a configurable limit while their default prompt advises against it. Agents are defined in Markdown files, and the plugin brings only one, `general`.

## The idea

- **An agent is another Mote.** Each run is its own `mote --headless` process with its own saved session, because [one process runs one session](../decisions/0072-session-extension-lifetime.md).
- **It loads your `init.lua`.** Your tool checks, tools and memory apply to it too.
- **It ends when its turn ends.** A follow-up starts a new process on the same saved session, so the agent remembers everything. Follow-ups therefore still work after `/reload` or a restart.
- **A question is an answer.** An agent that needs a decision ends its turn with the question. The parent replies with a follow-up. There is no separate way to ask, no waiting state and nothing that can deadlock.

## One tool

`agent`, with an action, like `process`:

| Action | What it does |
| --- | --- |
| `start` | Gives a `task` to an agent. Returns at once; the answer comes as a message. With `wait`, returns the answer itself |
| `message` | Running: the agent reads it at its next step. Finished: continues its session |
| `output` | The answer in full, or what a running agent is doing |
| `list`, `stop` | As for processes |

For several answers at once, the model uses [Code Mode](../design/tool-system.md#code-mode):

```js
const reviews = await Promise.all(["src/session.rs", "src/store.rs"].map(file =>
    tools.agent({ action: "start", agent: "reviewer", task: `Review ${file}`, wait: true })));
```

## Defining an agent

One Markdown file per agent. The text below the header is its prompt.

```markdown
---
name: reviewer
description: Finds bugs in a diff
tools: read, shell
model: gpt-6-luna
effort: high
color: accent
---

Review only the diff you are given. ...
```

| Field | Meaning | Default |
| --- | --- | --- |
| `name` | What the model and `@name` use | The file's name |
| `description` | Tells the parent when to use it | Required |
| `tools` | The only tools it gets | All except `hide` |
| `model`, `effort` | What it runs on | Same as the parent |
| `color` | A theme token for its name | None |
| `hidden` | `true`: only you, your commands and plugins can start it | `false` |

Files are found as [skills](../design/context-and-session-store.md) are, and the nearest one with a name wins:

1. `.agents/agents/*.md` in the project, from the current folder up to the repository's root
2. `~/.agents/agents/*.md`
3. `general.md`, the only one the plugin brings: any task that can be done on its own. Your own `general.md` replaces it

A file with a missing description or an unknown field is reported by name, and the others still load. A tool that does not exist is reported when the agent is started, since MCP servers may still be connecting before that. The files are read at the first prompt and again after `/reload`.

## Options

```lua
{ "mote.subagents", opts = {
    dirs = { "~/.agents/agents", ".agents/agents" },
    models = {},                 -- models the parent may choose from; empty means it cannot choose
    hide = { "process" },        -- tools no agent gets
    background = true,           -- false: `start` waits unless the call says otherwise
    max_running = 4,
    max_depth = 2,               -- 1: agents cannot start agents; 2: they can, but those cannot
    max_nested = 2,              -- how many one agent may have running
    prompt = function(default, run) return default end,   -- what every agent is told first
    quiet_after = 300,           -- seconds without progress before the parent is told; 0 is never
    store = ".mote/agent-sessions",   -- apart from your sessions, so they stay out of the session list
    launch = function(run) return run end,   -- change a run, or refuse it: return nil, "why"
    notify = function(run, event) end,       -- as in mote.processes
    dock = { ... },              -- wording, colours and rows, as in mote.processes
    keep_finished = 30,          -- seconds an ended row stays
    keys = { background = "ctrl+b" },
} }
```

`launch` covers what pi has separate settings for: blocked models, approval, or a git worktree per agent. Lua settings are for how the plugin behaves, and Markdown for what an agent is.

Every agent is told, before its own `prompt`, to stay within its task, to end with a self-contained answer, to end with a question if it needs a decision, and to **do the work itself**: start another agent only when the task asks for it or splits into large independent parts.

An agent waits for the agents it starts, because its own turn, and so its process, ends when it answers. `max_nested` keeps the total bounded, since each process can only count its own.

`process` is hidden because an agent's processes would stop when its turn ends. Its commands run in the foreground instead, and `mote.processes` tells it so.

## What you see

Kaleb wants the feel of Claude Code's subagents, without copying them exactly (2026-12-26). Its behaviour here is from its [subagent](https://code.claude.com/docs/en/sub-agents), [keyboard](https://code.claude.com/docs/en/interactive-mode) and [team](https://code.claude.com/docs/en/agent-teams) pages, read on 2026-12-26. The drawings show the native look and are sketches.

**Running agents stay in view** above the composer, one row each. Down on an empty composer moves into them, as in the dock today.

```text
 2 agents
 › reviewer   Check the session diff     reading src/store.rs    1m 12s · 41k
   general    Find every caller of send  $ rg "send\("            48s · 12k
   enter open · x stop · escape back
```

**Enter opens one, and its conversation replaces the transcript.** You see its whole conversation in your own look, live, and what you type goes to it. The rows stay, with one for the main agent, so you can move between them. Escape goes back to the main agent.

```text
 • read src/session.rs
 • $ git diff main

 The queue is drained twice when a turn fails. Checking the callers.

 · running rg "drain_messages" · 3s

   main       working                                             2m 40s
 › reviewer   Check the session diff     open                     1m 20s · 44k

  Also look at the interrupt path
```

- Escape never stops an agent. Only `x` on its row does.
- Your unsent text stays with the conversation you wrote it in.
- The main agent keeps working while you look at another one.
- A finished agent opens too, and a message continues it.
- Builtin commands that act on the main conversation are refused here with a note. Those that only change the screen work, and so do commands of plugins, such as `/agents`.
- Switching clears the terminal's scrollback and prints the other conversation, as a resize or `/reload` does today ([0081](../decisions/0081-rebuildable-terminal-output.md)). Very long conversations show their newest part.

**When the agent waits for an answer**, the call shows what is happening. Ctrl+B sends it to the background and the turn goes on.

```text
 · reviewer Check the session diff  14 calls · 41k · 1m 12s
   • read src/store.rs
   ctrl+b to run in the background
```

An agent that has started others shows how many: `reviewer (+1)`. They appear as calls in its conversation and have no rows of their own yet.

**When it ends**, its row stays for 30 seconds, and the answer arrives as a message:

```text
 ◇ reviewer finished: Check the session diff  31 calls · 88k · 3m 02s
   One bug: src/session.rs:412 drains the queue twice when ...
```

- `@reviewer` completes in the composer, so you can ask for an agent by name.
- `/agents` lists this session's agents, also finished ones, to reopen or continue.
- Each agent can have a colour, a theme token such as `accent`.

| Claude Code | Here |
| --- | --- |
| Opening an agent shows its transcript | The same, printed into normal scrollback, so the terminal's own scrolling, search and copying work |
| Escape in an opened agent: its pages disagree on what it does | Always goes back |
| Permission prompts from an agent appear in the main session | Not yet. Mote has no permission prompts; `mote.ask` can add this later |
| The panel is built in | Rows come from `mote.dock`, which gains rows that stay visible while it is closed. Without the dock, the tool and `/agents` still work |

## For other plugins

Exports `start`, `message`, `list`, `get`, `output`, `stop` and `dock_rows`, and the event `subagents.changed`. A `/review` command, for example, is a few lines that call `start` with a hidden agent.

## What Rust needs first

Each part is useful without this plugin, names no plugin, and gets its own tests and commit.

| Part | What it is |
| --- | --- |
| `mote --headless --json` | **Done.** [Another program can drive a headless run](../design/session-runtime-and-agent-loop.md#driving-a-session-from-another-program): attach, read history, prompt, steer, interrupt, and live events. Editors and scripts can use it too |
| `mote.session` for Lua | **Done.** [A plugin starts such a run](../design/extension-host.md#sessions-of-a-plugin), steers it, waits for its answer and hears its events. It uses the current model and account unless told otherwise |
| `handle:show()` | **Done.** [The terminal shows that session](../design/frontend.md#another-session-on-screen) in place of the open one, and `mote.session.show_main()` goes back |
| `mote.fs.list(folder)` | **Done.** Agents are found with it. A module also learns its own path, which is how the plugin finds its `general.md` |
| Live progress from a Lua tool | Native tools can already stream a preview; Lua tools cannot |

**Why this fits.** The terminal knows a session only through [`SessionPort`](../../src/frontend/session_port.rs): attach, read a page, prompt, steer, interrupt. When the session behind it changes, it already clears the screen and prints the new one. The JSON run offers the same operations, so an opened agent is drawn by the same code, with the same look, as the main conversation. Plugins, keys and rows stay those of the main Mote.

The child's side needs nothing new. The parent sets an environment variable. In a child, the plugin reads it, adds the agent's prompt and filters its tools.

## Compared with pi

| pi | Here |
| --- | --- |
| Six tools | One |
| Markdown definitions with `deny` lists | Markdown definitions with the tools an agent gets |
| `contact_supervisor` and `subagent_reply`, not possible while the parent waits | A question ends the turn, which works in both cases |
| `maxDepth` 2 | The same, with `max_nested` instead of one shared count |
| Children load a separate list of extensions | They load your `init.lua` |
| Allowed models, blocked models, `guarded`, `resumable` | `models` and `launch` |
| Finished runs are kept in memory, 20 at most | Saved sessions, so follow-ups work after a restart |
| Browser with tabs, read-only | Rows that stay in view, and each agent's own conversation, which you can type in |

## Limits

- A check that wants to ask the user cannot do so inside an agent. It has to refuse, as in any headless run.
- Agents share the folder. Two that edit the same files can undo each other's work, unless `launch` gives each a worktree.
- Every agent starts its own plugins and MCP servers. The time and memory this takes has not been measured.
- `/reload` and quitting stop running agents. Their sessions keep what was saved, and a follow-up continues them.

## Steps

1. `mote --headless --json` (done).
2. `mote.session` (done).
3. The plugin: agents from Markdown files, limits, `launch`, nesting, follow-ups after a restart, `describe` for every look, dock rows, README (done).
4. An agent's conversation in place of the main one, and going back while either side is working (done).
5. Rows that stay visible, agent colours, tool progress, Ctrl+B, `@name`, choosing an agent from the `/agents` list.
6. Measure how long a child takes to start, and its memory.
