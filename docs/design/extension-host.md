# Extension host

Code: [`src/extensions/mod.rs`](../../src/extensions/mod.rs), [`src/extensions/`](../../src/extensions) · API: [`types/mote.lua`](../../types/mote.lua) · Guide: [Write an extension](../book/writing-extensions.md) · Plugins: [`plugins/README.md`](../../plugins/README.md)

The host runs one Lua 5.4 VM for the open session. It loads plugins, records who registered what, settles conflicts and retires everything together on reload.

## A plugin

A plugin is a Lua file that returns a `setup` function, which gets the options from `init.lua`. The `mote` global is the whole API.

```lua
-- edit-stats.lua: count successful edits, and share the count
return {
    setup = function(opts)
        local tracked, count = opts.tool or "edit", 0

        mote.on("tool_result_accepted", function(result)
            if result.name == tracked and result.status == "succeeded" then
                count = count + 1
                mote.emit("edit-stats.changed", count)
            end
        end)

        mote.extensions.export("current", function() return count end)
    end,
}
```

Setup should only register things. The session and other plugins may not be ready, so anything that needs them belongs in a callback.

Tools, commands, themes, checks, filters, prompt contributions and [roles](#conflicts) are settled once the plugins are loaded. Registering one later raises an error that names it. Listeners, exports, views, actions, autocomplete contributors and filters, and UI hooks can also be registered from a callback.

The API is grouped by what a function is about, not by who may call it:

| Table | What registers there |
| --- | --- |
| `mote.tools` | Tools, checks and filters around their calls, and a tool's own detail |
| `mote.commands`, `mote.autocomplete` | Slash commands, and what is suggested while typing |
| `mote.agent`, `mote.prompt` | Checks on a finished turn, reply filters, and the system prompt |
| `mote.context`, `mote.store` | The [roles](#conflicts) that choose what the model sees and keep the session |
| `mote.ui` | Views, keys, the editor, themes, and what a look puts in place of Mote's own parts |
| `mote.extensions` | Exports |

`mote.on`, `mote.emit` and `mote.promise` belong to no single one and stay at the root. The table does not say when a function may be called. A tool's default detail is `mote.tools.register_detail`. A look replaces it with `mote.ui.register_tool_detail`.

`init.lua` may also register things [directly](../decisions/0041-inline-extensions.md). It is the right place for a one-line key binding.

## Which plugins load

`init.lua` returns a list of [plugin entries](../decisions/0071-plugin-specs.md). They are added to Mote's own set.

```lua
return {
    { "./edit-stats.lua", opts = { tool = "write" } },              -- a file, relative to init.lua
    "~/code/my-plugin",                                             -- a folder with an init.lua
    function() mote.commands.register("hi", function() end) end,     -- written right here
    { "Prometheus1400/Mote", plugins = {                            -- plugins from a git repository
        "mote.line", "mote.tools", "mote.activity",
        { "mote.ui.presets", opts = { preset = "codex" } },
    } },
    { dir = "~/Projects/Mote", plugins = { "mote.vim" } },          -- the same, from a local checkout
    { name = "bundled.effort", enabled = false },                   -- switch off one of Mote's own
    { import = "work" },                                            -- more entries, from work.lua
}
```

Mote never scans folders for plugins. Each embedded plugin has [a load policy](../decisions/0086-required-components-and-plugins.md) in [`assets.rs`](../../src/extensions/assets.rs):

| Policy | Examples |
| --- | --- |
| Required: a session cannot open without one | Context manager, prompt builder, session store |
| Default: on unless disabled | Themes, Shift+Tab for effort, `@` file mentions |

**Each thing has one name.** A field that Mote does not know is an error that lists the ones it does, so a typo or a guess can't be ignored without a word. A plugin entry with one, in `plugins` too, is reported and still loads. So is an entry whose `enabled` is not `true` or `false`, and it stays on. In `setup` it fails the plugin. In what a callback returns it fails that answer: a view says so in its place, a key that the editor was offered goes to Mote, an action or a picker's choice changes nothing, and a call whose check answered with one does not run. When you add a field to the API, don't accept a second name for it.

**A value is not changed on its way between Lua and JSON.** What the other side cannot hold is an error that names it: decoding an integer above the largest Lua integer, or encoding an array from `mote.json.decode` or `mote.json.array` that has a named key or a gap.

`opts` reaches `setup` as the Lua value you wrote, so it can hold functions. When several entries name the same plugin, their options merge: tables key by key, lists replaced whole. `opts = function(opts) ... end` gets the options so far, to change them or return new ones. So an imported look can set a plugin up, and your own entry after it can adjust it.

**Your own code needs no plugin manager.** Files, folders and functions load straight from `init.lua`, with no manifest, lockfile or git. Start a relative path with `./`, since `owner/repo` means GitHub.

**Repositories** are for plugins other people publish, or folders that hold several ([decision 0098](../decisions/0098-git-plugin-manager.md)). `owner/repo` is GitHub over HTTPS, `url` is any git URL (`https://`, `ssh://`, `git@`, `file://`), and `dir` is a folder on disk that Mote only reads. A git entry can be pinned with one of:

| Pin | `mote plugins update` moves to |
| --- | --- |
| none | The newest release that fits this Mote. Without any release, the newest commit on the default branch |
| `branch = "next"` | The newest commit on that branch |
| `tag = "v1.*"` | The newest release that matches and fits. Pre-releases such as `v2.0.0-rc1` are skipped |
| `tag = "v1.2.0"` | That release only |
| `commit = "2af7908"` | That commit only |

A release is a git tag such as `v1.2.0`, so this works on any host. It fits when the manifest in it has this Mote's API number, or when it has no manifest ([decision 0116](../decisions/0116-plugins-follow-releases.md)). When none fits, nothing moves and Mote says what to update. A branch, a commit or one exact tag is used as it is. The repository's `mote-plugins.json` gives the plugin API version it was written for and, for each plugin, its `path`, `description` and `needs`. A repository with no manifest is one plugin at its root. What a plugin needs is set up first. A plugin is skipped, with a notice, when its repository is missing or a need is off or failed.

`mote plugins`, or `/plugins` in a session, lists, checks for updates, installs, updates, restores and cleans up checkouts ([`src/extensions/repositories.rs`](../../src/extensions/repositories.rs)). They live in `$XDG_DATA_HOME/mote/plugins`, and `plugins.lock.json` beside `init.lua` records the commits. Loading never touches the network. A checkout with local changes is never overwritten or deleted. One command changes the plugins at a time, in this Mote or another: it locks the checkouts folder from before it reads the lockfile until it has written it, and another waits up to a minute for it.

`update NAME` takes one git repository: the one with that full name, or else the only one whose name ends with it. When several do, nothing is fetched and the error lists them. Every repository that `update` succeeds on gets its current URL, pin and commit in the lockfile, also when the commit stays, so `restore` accepts a changed pin. The other commands write an entry only when a checkout is installed or moved, or has none.

Mote records each commit it checks out in `refs/mote/`, so it is not taken for the user's work when upstream drops it, or when a lockfile from another machine names a different one. `update` and `restore` don't move a checkout whose HEAD has a commit that no local branch, remote-tracking branch, tag or `refs/mote/` ref contains. Git would leave it only in the reflog.

`clean` also keeps a checkout when HEAD, a local branch or the stash has a commit that no remote-tracking branch or tag contains. Commits don't count when Mote or git put them there, since upstream may have dropped them: those in `refs/mote/`, and the tip of the branch that `git clone` made while its reflog shows that nothing has moved it. A checkout that stays keeps its lockfile entry. Ignored files don't keep a checkout, and the report names them.

A release build [embeds this Lua](../decisions/0057-embedded-luau-defaults.md). A debug build reads it from the repository, so `/reload` picks up your edits.

## Conflicts

- **Observers, checks and contributors** add up. Several plugins can use the same one.
- **Roles** have one owner: a tool name, a command, the editor, the context manager, the store. One replacement beats Mote's version. With two, Mote [warns and keeps its own](../decisions/0042-select-replacements.md) until you choose: `mote.extensions.use("tool.edit", "rust-editor")`.
- **UI hooks** resolve per surface: `init.lua`, then user plugins, then Mote's. Within a level, the last one wins.
- **Shortcuts** that tie [do nothing](../decisions/0023-shortcut-precedence.md), and Mote warns.

## Session events

`mote.on(name, listener)` hears what the session does:

| Event | When | Carries |
| --- | --- | --- |
| `turn_started` | A prompt, a queued message, a [plugin's message](#processes-and-messages-to-the-agent) or [`/retry`](session-runtime-and-agent-loop.md#retrying) starts a turn. Steering does not | The cause: `prompt`, `message` or `retry`. A message's text and position, and the plugin if it came from one. A retry adds no message, so it has none of these |
| `reply_accepted` | The model's reply is in history | Step, tool calls with the argument that identifies each, token use of the reply and of the turn so far |
| `tool_result_accepted` | A tool's result is in history | The tool's name, the outcome as history has it and its position |
| `step_retrying` | A failed request will be sent again | The attempt number, why, and how long Mote waits first |
| `turn_ended` | The turn completed, failed or was interrupted | Status, time, steps, tools, token use |
| `queue_changed` | A message joins or leaves the queue, or it pauses | The messages that wait |

Plugins hear events in the order in which they happen, and a turn's calls run only after its earlier events were heard. The turn waits for `tool_result_accepted` listeners to finish. The others run [soon after](../../src/extensions/turn_events.rs). One that waits for something itself, such as a model, doesn't hold up the turn. Until it is done, the queued events after it wait too, and calls and their results can come before them. A headless run may exit before a `turn_ended` listener finishes. Calls made inside Code Mode are not announced. Neither are results recorded after the user stops the turn, also from a call that still finishes in the [grace period](session-runtime-and-agent-loop.md#cancelling), so that a listener can't hold up the stop. They are in history when `turn_ended` comes. [`types/mote.lua`](../../types/mote.lua) has every field.

## Processes and messages to the agent

These let a plugin work beside the conversation. [`mote.processes`](../../plugins/processes/README.md) is built on them, and any other plugin can be too.

```lua
local server = mote.process.spawn({
    command = "npm run dev",             -- or { "npm", "run", "dev" }, without a shell
    cwd = "web",                         -- from the session's folder
    on_lines = function(lines) end,      -- { { stream = "stdout", text = "..." }, ... }
    on_exit = function(exit)             -- { code = 1, stopped = false }
        mote.agent.send("The dev server ended with code " .. tostring(exit.code))
    end,
})
server:stop()
```

- **Output** arrives as lines, in order, in batches. A line over 16 KiB arrives in pieces, cut between characters, so that one that never ends is bounded too. A slow callback loses the oldest lines and is told how many. `output()` returns the newest text, about 1 MiB of it.
- **Stopping** sends SIGTERM, waits 3 seconds, then kills the process and everything it started. A program that detached completely cannot be found, and a search for descendants that had to give up is [logged](diagnostics.md).
- **Lifetime:** a process belongs to the loaded plugins. Reload, a session change and exit stop it, and wait until it has ended, so a reloaded plugin can use the same port. Its callbacks are not called after that. `spawn` is refused during `setup`.
- **Waiting:** `wait()` lets a tool wait. Stopping the turn ends the wait and not the process.

The host's [process registry](../../src/extensions/host/process_registry.rs) holds the process and its Lua callbacks. Launch and insertion use the same lock so the first callback can find its entry. The listener removes the entry after exit delivery; on retirement, the host takes the remaining handles and waits without holding the registry lock.

`mote.agent.send(text)` gives the agent a message. Messages arrive in the order they were sent. A running turn reads one at its next step. An idle agent starts a turn, unless you pass `{ wake = false }`: then it waits for the next one. When the user stops a turn, or it fails, waiting messages stay for the next turn instead of starting the agent again. Without a connected model, a message starts no turn: the user sees an error that names the plugin, once until a model is connected again, and the message waits for the next turn.

A message is not the user's. It is saved as a `user` entry with `from`, the model is told which plugin sent it, and it never goes to the composer or the user's queue.

The transcript shows a message as a heading marked `◇` with the rest muted below, shortened until Ctrl+O. By default the heading is the first line of the text. `display` gives the user other words than the model, which reads only the text:

```lua
mote.agent.send("Process web (p1) failed with exit code 1.\nLast output:\n" .. output, {
    display = { title = "web exited with code 1", status = "failed", body = output, tail = true },
})
```

`status` is `info`, `success` or `failed`, which has the error colour. `tail` keeps the end of a long `body` instead of its start. A look can change the mark through `mote.ui.register_messages`, role `message`, or draw the whole message with `mote.ui.register_agent_message`, as [`mote.tools`](../../plugins/tools/README.md) does. [Process code](../../src/extensions/process.rs), [session queue](../../src/session/mod.rs).

## The queue

`mote.queue` changes the messages that wait in [the session on screen](frontend.md#another-session-on-screen). [`mote.queue` the plugin](../../plugins/queue/README.md) is built on it.

| Call | Result |
| --- | --- |
| `list()` | `{ id, kind, text, held }` for each: steering first, then follow-ups |
| `take(ids)` | Removes them and returns their texts |
| `steer(ids)` | The running turn gets them at its next step |
| `send(ids)` | Stops the running turn and starts one with them, joined by blank lines. The rest of the queue follows |
| `move(id, place)` | Changes the order of the follow-ups |

Leave out `ids` for all of them. Messages are named by `id`, because the queue can move between a look at it and a key press. A change that names one that is gone does nothing and raises an error.

To draw them, [a view](frontend.md#views-from-plugins) asks for `data = { "queue" }`. Mote's own rows are a view too, `mote/queue`, and stay unless the layout or a plugin hides them.

## Sessions of a plugin

`mote.session.start` runs [another session](session-runtime-and-agent-loop.md#driving-a-session-from-another-program) in a Mote process of its own, because [one process runs one session](../decisions/0072-session-extension-lifetime.md). It loads the same `init.lua`, MCP servers and hidden tools.

```lua
local session = mote.session.start({
    model = "gpt-6-luna",                -- all optional; default: what the open session uses
    on_event = function(event) end,      -- { type = "call", call = { name = "read", ... } }
})
session:prompt("Which files parse the config?")
local answer = session:wait()            -- { state = "completed", text = "...", turn = 1 }
session:stop()
```

- **Store:** the child uses the open session's store, even with a different `cwd`. Set `store` to choose another folder. A relative path starts at the open session's working directory. `mote.store.root()` returns the absolute path of the [store directory](context-and-session-store.md#the-store), or `nil` if none is available.
- **Steering:** `prompt`, `follow_up`, `steer` and `interrupt` do what the user's keys do. `read(first, last)` returns records, as `mote.history.read` does.
- **Model:** the connection, account, model and effort of the open session, unless `spec` names a model. `session.connection` and `session.model` say which once it is ready. The account never reaches Lua. A continued session (`session = id`) gets them again too: they are not saved with it.
- **Identity:** `identity` is [who its agent is](context-and-session-store.md#the-system-prompt), in place of the opening lines about Mote and the user. It is not saved with the session either.
- **Ending:** `finish()` lets it complete what it was asked, and `stop()` interrupts it. Both leave it saved. It has 10 seconds to stop, so that it can stop sessions of its own.
- **Trouble:** a child that crashes or cannot start ends the wait with `state = "failed"` and what it printed last. One that writes anything but the protocol, such as another version of Mote, is stopped.
- **Lifetime:** as for processes. Reload, a session change and exit stop it.
- **On screen:** `session:show({ title = "helper" })` puts its conversation in place of the open one, with an optional `detail`, `token` and `placeholder` that [set it apart](frontend.md#another-session-on-screen), and `mote.session.show_main()` goes back.

`mote.session.directory()` is the folder of the open session, which `mote.env.cwd()` need not be.

`mote.session` needs a Mote that was started as a program. [`mote.subagents`](../../plugins/subagents/README.md) is built on it. [Client code](../../src/clients/json/client.rs), [Lua side](../../src/extensions/host/sessions.rs).

## Working together

| To | Use |
| --- | --- |
| Share code | `require` |
| Read another plugin's live state | `mote.extensions.get(owner, name)`, which returns [its export](../decisions/0027-extension-communication.md) |
| Ask every plugin that offers something | `mote.extensions.providers(name)`, which returns [the owner and function of each export](../decisions/0030-host-managed-provider-discovery.md) of that name, in the order of the owners' names |
| Announce a change | `mote.emit`. Listeners run [after the sender yields or returns](../decisions/0029-queued-custom-events.md) |
| Remember something in this session | `mote.history.record_extension`. Forks inherit it |
| Remember a setting between runs | [`mote.settings`](../decisions/0090-runtime-looks-and-plugin-settings.md) |

Ask for providers each time you need them, since a plugin that loads later or a new look changes them. `line_items`, `dock_rows` and `activity_label` work this way, and so do `ui.options` and `ui.margin`, with which [a look restyles any plugin](../../plugins/README.md#restyle-a-plugin-from-a-look). Those names and how their answers are combined are agreed on in Lua. Mote knows none of them.

Only what a plugin passes to `mote.extensions.export` is public. The functions it gives Mote for a tool, view, listener or role are kept in a separate table, so another plugin cannot call them, and an export may have the same name as one of them.

## Regular expressions

Extensions can compile a pattern in `setup` and keep the returned function for use in callbacks. It tests for a match anywhere in the text unless the pattern anchors it. The Rust `regex` crate supplies Unicode matching and avoids exponential backtracking. The API returns only a boolean, not the match or any captures.

Compilation and matching run synchronously in the VM. The host checks the byte lengths before validating UTF-8, and bounds compiled automaton size and lazy DFA cache capacity. The Lua function owns the compiled regex: there is no host-wide cache or background task, and the regex is dropped when Lua collects the function or the VM is retired. The [API reference](../../types/mote.lua) gives the argument limits and errors.

## Running and reloading

Callbacks take turns. One that waits for Rust, such as a tool call or a model request, [yields](../decisions/0017-cooperative-luau-callbacks.md) and lets others run. One that computes without yielding holds up every other plugin.

Each invocation carries its caller's [diagnostic span](diagnostics.md) across the VM queue. The owner restores it both when constructing the callback and on every poll, so interleaved callbacks and nested tools keep their own turn and call ancestry.

To run something later, use `mote.timers.after(key, delay_ms, callback)`. The same key again replaces what is pending, and a reload, a session change or exit cancels it. It works headless, but does not keep a headless run open. `mote.ui.after` is the same on the terminal's clock, for key timeouts and redraws.

Host calls that reach the session, a model or another process raise a failure with a readable text. `mote.errors.of(err)` gives its category, such as `busy`, `save` or `model`, and the provider's code. Match on those and not on the text. Only `busy` and `stale_turn` are worth another try. A callback whose session has closed gets `cancelled`.

A callback can also wait for another one. `mote.promise()` has `wait(timeout_ms)` and `resolve(value)`, so a tool can wait for a key press. When the user stops the turn, a waiting tool ends there: its `<close>` variables close, and nothing after the wait runs.

A callback that waits for the user declares it with `mote.ui.blocked(kind)`, for the [terminal's status](frontend.md#program-status). The kinds are those of the terminal protocol, which [fixes the list](https://www.superlogical.com/rex/docs/build/program-status) and lets a report have none, so the kind is optional and no wait has to fit one. Mote cannot tell from a promise, a tool name or what a view draws whether anyone is waited for, so the plugin says it. What it gets back closes like any `<close>` variable, so a wait ends with its callback however that ends, and needs no state of its own to clean up. Each wait has its own identity and belongs to the host generation that made it: closing one leaves the others, and a wait from before a reload counts for nothing. The frontend has a wake-up for a change of the newest kind, because no view has to change with it. [Waits](../../src/extensions/host/waits.rs).

`/reload` works [only between turns](../decisions/0015-idle-only-reload.md), and not while messages are queued, because they live only in the session it replaces. It cancels idle plugin work and rebuilds everything in a new VM. Switching sessions does the same. Lua state is lost, so keep anything important in history or settings. A late result from the old VM cannot reach the new one.

If `setup` throws, Mote names the plugin, drops everything it registered and loads the rest.

A turn goes on when a prompt contribution, a check on a finished turn, a reply filter or a `tool_result_accepted` listener fails. Mote names the plugin and the error in a notice, or on stderr without a terminal, once for each different failure.

## Modules

`require` works as in standard Lua, and also finds embedded modules, paths relative to the calling file (`./helper.lua`), and files of an enabled repository plugin (`mote.ui.presets/looks/codex.lua`). Relative modules are cached by the file they lead to, so two plugins can each have a `./helper.lua`.

A module does not see your plugin's `mote`. Pass it in. As in standard Lua, a module gets its name and its file (`local name, file = ...`), so it can find other files next to it with `mote.fs.list` and `mote.fs.read_text`.

Native modules must be built for Lua 5.4. They run inside Mote's process with your permissions. There is no sandbox.
