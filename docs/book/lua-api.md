# Lua API

Everything a plugin can do goes through one global table, `mote`. This page says
what it is for and where to look. The pages under it have every function and
type. If you have not written an extension yet, start with
[Write an extension](writing-extensions.md), which builds one step by step.

## Why there is an API

People work with an agent in different ways. One wants every push confirmed.
Another wants the model to use the company's ticket system, a footer with the
token count, or old messages folded instead of summarised. Built-in settings
would never cover it all, and a fork is a lot of work to keep up.

So Mote splits the work in two:

- **Rust does what has to be fast and safe:** it runs the turn, talks to the
  model, starts and stops processes, and draws the terminal.
- **Lua decides what the agent does with that:** which tools there are, what the
  model sees, how sessions are saved, what the keys do and how it all looks.

The API is the line between the two. Mote's own Lua stands on your side of it:
the [context manager, the session store](../../bundled/README.md) and every
[first-party plugin](../../plugins/README.md) use only what is on these pages.
What they do, you can do, change or replace.

## What you can do with it

There are three ways to take part, from the lightest to the heaviest:

| | What it means | For example |
| --- | --- | --- |
| **Watch** | Hear what happens, and react | Notify you when a long turn ends |
| **Add or influence** | Give Mote something more, or have a say in a decision | A tool, a command, a key, a check that stops a call |
| **Replace** | Take over a part | Your own `edit` tool, editor, context manager or session store |

This `init.lua` does one of each of the first two. It says when a slow turn is
done, and keeps the model from touching `.env` files:

```lua
mote.on("turn_ended", function(turn)
    if turn.elapsed_ms > 60000 then
        mote.ui.notify("Done after " .. turn.elapsed_ms // 1000 .. " s")
    end
end)

mote.tools.register_check("edit", function(ctx)
    if tostring(ctx.tool.args.path):find("%.env$") then
        return "Do not edit .env files. Ask the user to do it."
    end
end)
```

## Find the right part

**React, and work with other plugins**

| Part | Use it to |
| --- | --- |
| `mote` | Listen for events, send your own, and wait for a value |
| `mote.extensions` | Offer functions to other plugins, use theirs, and choose between two that replace the same part |

**Change what the agent does**

| Part | Use it to |
| --- | --- |
| `mote.tools` | Give the model a tool, replace one, hide one, or stop a call |
| `mote.commands` | Add a slash command |
| `mote.prompt` | Add to the system prompt, or build it yourself |
| `mote.agent` | Send the agent a message, check a finished turn, or rewrite replies |
| `mote.model` | Ask a model something outside the conversation |
| `mote.http` | Make a read-only `GET` to a provider usage/balance endpoint with a connection's sign-in |
| `mote.effort` | Read and set the reasoning effort |

**Change what is on screen**

| Part | Use it to |
| --- | --- |
| `mote.ui` | Show rows, notices and lists, and bind keys |
| `mote.ui: look` | Set themes and draw Mote's own parts your way |
| `mote.ui: editor` | Replace how the composer handles keys |
| `mote.ui: rows and text` | Measure, cut and align text for the terminal |
| `mote.autocomplete` | Suggest things while the user types |
| `mote.queue` | Show and change the messages that wait |

**Run things beside the conversation**

| Part | Use it to |
| --- | --- |
| `mote.process` | Start a program, read its output and stop it |
| `mote.session` | Start another agent and talk to it |
| `mote.timers` | Do something later |

**Remember and look up**

| Part | Use it to |
| --- | --- |
| `mote.settings` | Keep a setting between runs |
| `mote.history` | Read the session, and keep data in it |
| `mote.fs` | Search, list and read files |
| `mote.env` | Learn the home folder, working directory and system |
| `mote.discovery` | Find the project's folders and skills |
| `mote.sqlite` | Use an SQLite database |

**Replace the foundations**

| Part | Use it to |
| --- | --- |
| `mote.context` | Decide what the model sees of the conversation |
| `mote.store` | Decide how sessions are saved |
| `mote.store.io` | Work with the files of a store |

**Small helpers**

| Part | Use it to |
| --- | --- |
| `mote.json` | Read and write JSON |
| `mote.errors` | Tell why a call to Mote failed |
| `mote.text` | Split text into the characters a reader sees |
| `mote.tokens` | Estimate how many tokens a text takes |

## When a function can be called

Your code runs at two moments, and most surprises come from mixing them up:

- **During `setup`**, or at the top of `init.lua`, Mote is still loading. Say
  what you add: tools, commands, checks and themes can only be registered now.
  The session may not be open, so its history, models and processes are out of
  reach.
- **In a callback**, such as a command or a listener, the session is there. Do
  the work here.

```lua
-- During setup: say what there is.
mote.commands.register("branch", function()
    -- In a callback: do it.
    local git = mote.tools.call("shell", { command = "git branch --show-current" })
    mote.ui.notify(git.content)
end, { description = "Show the current branch" })
```

A callback that waits, for a tool or a model, lets other plugins run meanwhile.
One that computes for a long time holds everyone up.

## Read the reference

- **Every type is a link** to its fields. A type that one function needs stands
  right under that function. Those used all over are on the page "Types", the
  last one here, which also lists every name.
- **`name?`** can be missing, in what you give as well as in what you get. A name
  without the mark has to be there.
- `Name[]` is a list of `Name`, `table<string, Name>` a table with text keys, and
  `function(ctx: Name): string` a function that gets a `Name` and returns text.
- **In your editor**, [the same file](../../types/mote.lua) that these pages are
  made from gives you completion and checks.
  [How to set it up](writing-extensions.md#let-your-editor-help).
