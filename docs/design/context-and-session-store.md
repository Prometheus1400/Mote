# Context manager and session store

Code: [`src/agent/context.rs`](../../src/agent/context.rs), [`src/agent/prepare.rs`](../../src/agent/prepare.rs), [`src/store/mod.rs`](../../src/store/mod.rs), [`bundled/context/`](../../bundled/context), [`bundled/store/`](../../bundled/store)

The **store** keeps everything that happened. The **context manager** decides what the next request contains. They are [separate roles](../decisions/0002-separate-context-and-storage.md), and one plugin can fill both.

## History

A session is one [append-only list](../decisions/0003-linear-history-and-forks.md) of records: your messages, replies, tool outcomes and [extension entries](../decisions/0004-extension-history-entries.md). Each has a position. Extension entries carry their owner's name, are never sent to the model unless the context manager includes them, and are how plugins keep state across restarts.

A command you run in [shell mode](frontend.md#shell-mode) with `!` is such an entry, owned by `mote.shell` with kind `command` and payload `{command, status, output}`. It is the one extension entry a request carries: both bundled context managers treat it as conversation, and it reaches a model as a user message holding the command and its output in `<user_shell_command>` tags. Rust makes that message wherever the record is sent, so a replacement manager gets it by referring to the record or passing its entry on. It is never a tool call, so it opens no call group. Plugins can read it through `mote.history` but cannot write one. A `!!` command is not saved, so no request, summary, memory search, resume or fork can contain it.

A reader is fixed to one session and one last position. It combines saved and pending records, so a step sees results that are still being saved and never sees later ones.

Both stores keep readable provider thinking in the reply's `thinking` field. Resume and fork keep it with the original reply. Hiding it in the terminal is display-only, not storage protection. Model input and token estimates exclude that field; providers still apply their own continuation rules. Summaries and memory search use the conversation, not the displayed thinking.

## Building a request

The session calls the prompt builder, then the context manager.

1. **Guidance.** The [prompt builder](../decisions/0059-independent-prompt-builder.md) writes the [system prompt](#the-system-prompt).
2. **Budget.** Rust [calculates it](../decisions/0078-request-budget.md) and supplies a token estimator.
3. **Selection.** The manager returns an ordered [mix of history references and new messages](../decisions/0077-context-input.md):

   ```lua
   return {
       { kind = "new", message = summary },
       { kind = "history", first = 102, last = 103 },
   }
   ```

   Rust resolves the references, checks that the whole request fits, and checks that each call is sent with its result. New messages belong to that request only.

Each call of a reply needs one result before the next reply or user message, and each result needs its call. Two calls of one reply cannot share an ID, but a later reply may use it again. A message from a plugin and a `!` command count as user messages. Instructions and extension entries may come in between, because the model adapters move instructions into the system prompt and send no extension entry. A selection that breaks this fails the step before the model is asked, with an error that names the manager and the call. Rust does not repair it: adding or dropping a message could break the manager's budget or policy.

A replacement manager runs directly. Mote does not build a transcript or a summary for it first, so it can use its own index and read only what it needs. It must respect the reader's last position: material from after a fork point must not leak into the fork.

## The system prompt

[Mote's builder](../../bundled/context/prompt.lua) joins these parts once per step. All but the first have a heading.

| Part | Contents | From |
| --- | --- | --- |
| Who the agent is | "You are Mote, …", and how to treat the user | Whoever starts the session, else the options, else Mote |
| Rules | Read first, change little, keep the changes of others, run the checks | The options, else Mote |
| Project instructions | Each `AGENTS.md` with its path | A bundled plugin |
| Skills | Name, description and path of each | A bundled plugin, if the model is offered `read` |
| Parts of plugins | Whatever they add, in the order in which they registered it | Any plugin |
| Environment | Directory, platform, date and model | Mote |

```lua
mote.prompt.register_contributor(function(ctx)
    return "Deploys go through `make ship`."    -- nil adds nothing
end, { section = "Deploys", tool = "shell" })
```

- **`section`** is the heading. Texts with the same one are joined. Without it, a text goes under "Other instructions".
- **`tool`** ties a text to a tool: a step that does not offer it to the model does not ask for the text. How to use one tool belongs in [its description](tool-system.md#what-the-model-is-told).
- **Who the agent is** comes from one place. `--identity` and `identity` in [`mote.session.start`](extension-host.md#sessions-of-a-plugin) go before `{ name = "bundled.prompt", opts = { identity = "…" } }` in `init.lua`. So a [subagent](../../plugins/subagents/README.md#what-an-agent-is-told) is told that it is one, whatever the user chose for their own sessions. `rules` in the same options replaces the rules.

`/prompt` shows the prompt as the next step would get it, and `mote --headless --invoke prompt` prints it. The context manager can still change what is sent.

The two bundled plugins each choose [their own files and order](../decisions/0061-project-guidance.md) in Lua: the home directory first, then from the project root down. Instructions add up, at most 32 files of 64 KiB. Of two skills with one name, the nearer counts. Rust only walks to the project root, reads a bounded file and parses a skill's metadata, so another plugin can keep skills elsewhere without touching the instructions. Both are read [once per session](../decisions/0062-guidance-defaults.md) and again on `/reload`. The model opens a skill with `read`.

## The bundled manager

It keeps recent messages word for word and [summarises older ones](../decisions/0044-bundled-compaction.md). It does this when the input reaches 85% of the budget, or when you run `/compact`. Options are `compact_at`, `keep_recent` and `manual_keep_recent`.

A summary is saved as an [extension entry](../decisions/0043-bundled-context-summaries.md) that says which records it covers. The originals stay readable. A failed or cancelled summary is never saved. Only one context operation runs at a time.

[Infinite context](../../plugins/infinite-context/README.md) is the alternative, installed as a plugin.

## The store

All working directories [share one default store](../decisions/0114-central-session-storage.md) at `$XDG_DATA_HOME/mote/sessions` (normally `~/.local/share/mote/sessions`). `/session` shows the path. `--store DIR` selects a different store. A relative `DIR` starts at the process's working directory, even with `--dir`. [Images](tool-system.md#images) and databases opened with relative paths through `mote.sqlite` live under the selected store too.

`--continue`, the session picker and prompt recall default to the current directory. Ctrl+A in either picker searches every directory in the selected store. An explicit session ID or name also searches the whole store. IDs must be unique within a store.

A store implements `create`, `open`, `list`, `read`, `append` and `fork`. It confirms the highest position up to which everything is saved. `create` and `fork` refuse an ID that is taken. An optional `latest` finds an extension's newest entry quickly. Without it, Rust reads backwards 64 records at a time. An optional `ready` raises if the store cannot be used, so that [launch](#resume-and-fork) does not have to list the sessions.

`list` may also return a name, the start of the first prompt (or `!` and the first command when there is none), and when a session was created and last used. The SQLite store returns all four. JSONL returns none, so Rust reads the name and first prompt from the history of each listed session. `mote --continue` needs the times.

| Backend | Select it with | Notes |
| --- | --- | --- |
| [SQLite](../decisions/0083-bundled-sqlite-session-store.md), the default | | One `sessions.sqlite3` per store directory. A file made by an older or newer Mote is refused and left as it was |
| JSONL | `{ name = "bundled.store", opts = { backend = "jsonl" } }` | One readable file per session. [Each save takes a file lock](../decisions/0096-jsonl-append-lock.md) |

[Only the selected store](../decisions/0074-session-storage.md) lists and opens sessions, and nothing converts between them. The [SQLite example](../../examples/sqlite-store/README.md) shows a complete third-party store.

## Resume and fork

**A new session** is created in the store with its first record, so opening Mote and closing it again saves nothing. That record is usually a prompt, but a `!` command, a name, a model or effort choice, or a plugin's entry counts too. A `!!` command saves nothing. Launch asks the store whether it is `ready`, so one that cannot be used still fails at once: SQLite opens its database and checks the version, and JSONL reads the names in its directory. Neither reads a saved session, so a damaged one is found when it is listed or opened. A store without `ready` is listed instead. A new session's ID is made from the process and the time and not looked up, so if it is taken, `create` or `fork` refuses it with the first record. `--new ID` creates the session at launch, so a taken ID there fails at once. With 10,000 saved sessions of one prompt and answer each, asking instead of listing made a launch about 100 ms shorter with SQLite and 1 s shorter with JSONL, whose 10,000 names still cost 15 to 30 ms ([measured](../../experiments/06-session-resume/interactive/README.md#launch-with-many-saved-sessions), 2026-12-30).

**Finding a session** goes by ID first, then by exact name. A name is an extension entry owned by `mote.session`, so a fork keeps it and the model never sees it. Lists put the last used session first. They leave out sessions with no prompt, `!` command or name. A session without a prompt is listed by its first command.

**Rewind** forks just before a prompt you choose, or starts a new session if that is the first one. Either [is saved with its first record](../decisions/0103-rewind-saves-on-first-record.md): until then Mote reads the parent, and the store has nothing new. The store then forks under the ID Mote gave the session, so a store's `fork` must honour `request.id`. If the newest prompts before the chosen one never got an answer, the fork ends before them too. The model and effort in use carry over.

Forks of one conversation share its name and first prompt, so the session list also shows the first prompt each one added.

**Resume** continues the same session in its original directory. A tool call that was saved without a result is recorded as [unresolved](session-runtime-and-agent-loop.md#what-complete-promises).

**Switching** in the terminal checks that the session and its directory exist before it closes the open one. If opening still fails, Mote opens the previous session again and shows the error. A switch waits for you to finish the turn and empty the queue.

**Fork** creates a new session that inherits everything up to a position, including summaries saved by then and nothing later. It is allowed only where no tool call is open and no prompt is unanswered, so a `!` command alone does not make a place to fork. Nor is it allowed after a reply with two calls under one ID: their results can't be told apart, and the fork would keep them. Mote's own adapters refuse such a reply, so it can only come from stored or custom data. The context manager may still cut after it once each call has a result, so a summary can drop it. Rewind stops listing prompts once going back to one would drop an answered one. Forking does not touch your files, so a change made after the fork point is still on disk. The new session would start with an empty queue, so `/fork` is [refused while messages are queued](../decisions/0120-refuse-fork-and-reload-with-a-queue.md).
