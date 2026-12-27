# Plugin manager and first-party plugins

**Started · 2026-12-26** · [Decision 0098](../decisions/0098-git-plugin-manager.md) · [Extension host](../design/extension-host.md)

**Goal:** install plugins from git, turn `plugins/` into a repository of separate plugins that work together, and cover the jobs Kaleb's Pi setup does every day. Goal mode is out of scope.

Pi shows which jobs matter. It is not the design: these are [built for Mote](#designed-for-mote), not ported.

## Why these plugins

Tool calls in Kaleb's 225 Pi sessions touched in the 30 days before 2026-12-26:

| Pi feature | Calls | Mote plugin |
| --- | --- | --- |
| Subagents: launch, message, status, reply, contact, stop | 1,414 | `mote.subagents` |
| Background processes | 573 | `mote.processes` |
| Todo | 487 | `mote.todo` |
| Web search | 75 | `mote.web-search` |
| Ask the user | 24 | `mote.ask` |
| Work dock, working row, turn summary | display only | `mote.dock`, `mote.activity` |
| Prompt stash, queued messages, prompt history | keys only | `mote.stash`, `mote.queue`, `mote.history` |

## Configuration

```lua
return {
    { "Prometheus1400/Mote", plugins = {
        "mote.memory",
        "mote.dock",
        { "mote.processes", opts = { max_running = 8 } },
    } },
    { "someone/solo-plugin", tag = "v1.2.0", opts = {} },   -- one plugin at the root
    { dir = "~/Projects/Mote", plugins = { "mote.vim" } },  -- a local checkout, never updated
}
```

- `owner/repo` means GitHub over HTTPS. A full git URL also works. Pin with one of `branch`, `tag` or `commit`. `tag = "v1.*"` follows releases.
- Your own files, folders and functions load straight from `init.lua`, without the manager.
- Checkouts go in `$XDG_DATA_HOME/mote/plugins/`. The lockfile is `plugins.lock.json` beside `init.lua`.
- `mote-plugins.json` holds `api` and, for each plugin, `path`, `description` and `needs`.

| Command | Effect |
| --- | --- |
| `mote plugins`, `/plugins` | List plugins with their commit and any problem |
| `… check` | Fetch, and show the commits `update` would bring |
| `… install` | Clone what is missing, at the locked commit if there is one |
| `… update [repo]` | Fetch, move to the newest allowed commit, write the lockfile, show the new commits |
| `… restore` | Return every checkout to the lockfile |
| `… clean` | Delete checkouts that `init.lua` no longer names |

Startup never waits for the network. A missing plugin is skipped and named in a notice. A checkout with local changes is never overwritten.

### Compared with lazy.nvim

Read from its source and docs at commit [`bd97f99`](https://github.com/folke/lazy.nvim/tree/bd97f99410c0297f142a22fed82620876ac78a49), 2026-12-24.

| lazy.nvim | Mote |
| --- | --- |
| GitHub shorthand, URL, `dir`; branch, tag, commit; lockfile; import | The same |
| `version` with semver ranges | `tag` with `*`, such as `v1.*`. No `^` or `>=` |
| `opts` of repeated specs merge, or a function changes them | The same, added after this comparison |
| `check`, git in parallel | The same, added after this comparison |
| One repository is one plugin | One repository can hold many, listed in a manifest |
| No API check | A manifest states its API version, and a mismatch is skipped with a reason |
| `dependencies` are installed for you | `needs` only orders plugins; you list each one |
| Loads on events, commands, keys | Everything loads at startup |
| Installs what is missing at startup, can check for updates by itself | Only when asked. Startup never uses the network |
| `build` steps after an install | None. A plugin is Lua only |
| `dev` swaps in a local copy | Change the entry to `dir` |
| A window with per-plugin keys and a log | `/plugins` prints a notice. A screen is not built |

## What every plugin must offer

Kaleb's aim (2026-12-26): each plugin can be restyled and works with the others, so that a preset can become Lua you copy into your config instead of a plugin.

| Part | Rule |
| --- | --- |
| Appearance | `opts` sets icons, theme tokens, every word on screen, the order of parts and row limits. A `render` option replaces the drawing and gets the same data the default one gets |
| Placement | Each view can be turned off or moved. The plugin keeps working with no view |
| State | Exports to read it (`list`, `get`) and to act on it (`stop`, `send`). No other plugin reads its internals |
| Changes | One documented event per kind of change, named `<plugin>.<what>`, such as `processes.changed` |
| Types | Options, exports and events are declared in the plugin's `types.lua` and listed in its README |
| Looks | Every look presents the plugin's tools as well as it does `shell` and `edit`: a fitting verb, the thing acted on and a useful body, in that look's own style |
| Independence | A missing partner is normal. The dock shows whoever exports `dock_rows`; processes and subagents never name the dock |

A preset is then an ordinary file of plugin entries:

```lua
-- ~/.config/mote/looks/calm.lua, enabled with { import = "looks/calm.lua" }
return {
    { "Prometheus1400/Mote", plugins = {
        { "mote.activity", opts = {
            icons = { working = "●" },
            summary = { render = function(turn, ctx, default)
                return { spans = { { text = turn.text.elapsed, token = "text.muted" } } }
            end },
        } },
        { "mote.dock", opts = { max_rows = 4, tokens = { running = "accent" } } },
    } },
}
```

`mote.ui.presets` stays until the separate plugins can reproduce its looks. Then each look becomes a file to copy, and the presets plugin goes.

## Designed for Mote

Kaleb asked for this on 2026-12-26: use Mote's architecture, extension points and configuration instead of copying the Pi plugins. Before adding a tool, a setting or a file format, check whether one of these already does the job.

| Plugin | In Pi | In Mote |
| --- | --- | --- |
| `mote.activity` | Two extensions with placement markers that a third reads | One view fed by session events. It exports the turn's numbers, so a footer or a look can draw them instead |
| `mote.dock` | Collects rows over an event bus, with its own registration call | Reads the `dock_rows` export of any plugin. Uses Mote's view focus, row keys and actions. Sits above the composer, where all views are |
| `mote.processes` | A tool with many actions, plus a settings file to block `&` in shell commands | A small tool. A tool check on `shell` catches `&` and says what to use. What wakes the agent is a Lua function in `opts` |
| `mote.subagents` | Six tools, Markdown definitions, and allow and block lists for models | One tool. Agents are Markdown files. A `launch` function in `opts` can change or refuse any run. Parallel work is [Code Mode](../design/tool-system.md#code-mode) with `Promise.all`, so one tool covers foreground runs |
| `mote.todo` | State rebuilt from tool results | A history record, which forks inherit. A [completion check](../decisions/0053-independent-completion-checks.md) can remind the agent about open items |
| `mote.ask` | An overlay | A focusable view above the composer, so the transcript stays in native scrollback |
| `mote.queue` | Keeps its own queue and watches raw terminal input | Drives the session's own queue, so what you see is what will be sent |
| `mote.stash` | A file per session, shown in the footer | A session record, offered to the footer as an item of `mote.line` |
| `mote.line` | `setStatus(key, text)` on a fixed footer | Rows, order and colours are options. Plugins export items, and looks export options |
| `mote.history` | Reads every session file each time | One query over the session store |
| `mote.web-search` | One fixed provider | A `search` function in `opts` picks the service; the plugin owns the tool and its display |

### Stash, queue and history

Kaleb wants these three to behave as they do in Pi (2026-12-26). The keys below are Pi's, read from its `composer` extension, and each can be changed in `opts`.

| Plugin | Key | Result |
| --- | --- | --- |
| `mote.stash` | Ctrl+Shift+S | Puts the draft aside. With a stash, swaps the two, or restores it into an empty composer |
| | `/stash pop`, `/stash clear` | Restores or discards it. The footer shows `stash` and a preview |
| `mote.queue` | Enter while a turn runs | Queues the message for after the turn. Mote's own Enter steers |
| | Enter, empty composer | First press: every queued message steers the turn. Second: interrupts and sends them now. Idle: sends them all |
| | Up, empty composer | Manage: Up and Down select, Enter steers or sends that one, Tab or `e` edits, Backspace or `d` removes, Esc leaves |
| | Esc | Stops the turn. The queue stays and nothing is sent |
| `mote.history` | Up, empty composer, nothing queued | A picker with fuzzy search and a preview of the whole prompt |
| | Tab in the picker | Switches between this session, this repository and all |
| | Enter, Esc in the picker | Loads the prompt without sending it, or closes |

This changes two older plans. [Prompt history](prompt-history.md) proposed a Rust feature where Up walks back one prompt at a time, with a separate history file. [Interrupt and queue](interrupt-and-queue.md) proposed Alt+Up to take queued text back. Its fixes to stopping and quitting still stand.

### Tools in every look

Kaleb wants all looks, such as `codex` and `claude-code`, to support every tool in this repository properly (2026-12-26). Naming each tool in each look would leave out other people's plugins and looks, so a tool [describes its calls](../design/terminal-appearance.md#tools-that-describe-their-calls) and the look draws them. A new tool here needs a `describe` and a case in [`tests/tools_in_looks.rs`](../../tests/tools_in_looks.rs), which draws it in every look, running, finished and failed.

Names and fields here are a sketch. Each stage settles its own API before writing the plugin.

## What the core lacks

Read from the source on 2026-12-26. Lua cannot do these today:

| Need | Today | Used by |
| --- | --- | --- |
| Wait inside a tool until something happens | Only for a process to end | ask |
| Structured output from a headless run | Plain text | subagents |
| Read and change the queue: steer, remove, reorder, send now | Rust commands only | queue |
| List past prompts across sessions | Nothing | history |
| HTTP requests | Nothing | web search |

A subagent is a separate `mote --headless` process, because [a process runs one session](../decisions/0072-session-extension-lifetime.md). Rows reach the dock through [exports](../decisions/0027-extension-communication.md), so processes and subagents work without it.

Rust gets only general parts, with their own tests, that know nothing of these plugins (Kaleb, 2026-12-26).

## Stages

Each stage ends with the full test suite passing and its design docs updated.

1. **Layout and manager** (done). Lua values in `opts`, manifest, git specs, lockfile, commands. Move memory and the effort key. Stop embedding `plugins/`.
2. **Events and `mote.activity`** (done). Working row, then a summary of time, tokens and cache use when the turn ends.
3. **Processes and `mote.dock`** (done). Process API, agent messages, output watches that wake the agent, dock rows with inspect and stop. `/reload` stops background processes, as [0072](../decisions/0072-session-extension-lifetime.md) requires (Kaleb, 2026-12-26).
4. **Tools in every look** (done). `process` and the memory tools describe their calls. Later tools ship with it.
5. **`mote.subagents`** (done). Agents defined in Markdown, foreground and background runs, follow-ups, a list above the composer, and opening an agent to talk to it. See [its README](../../plugins/subagents/README.md). Not built: how many agents an agent has started, progress inside the tool call (Lua tools cannot stream it), and permission prompts from an agent. Left out (Kaleb, 2026-12-27): Ctrl+B to send a waiting call to the background, `@name` in the composer, `/agents`, `/ps`, and finished agents in the dock.
6. **`mote.stash`** (done; see [its README](../../plugins/stash/README.md)), **`mote.queue`, `mote.history`.** Queue API, prompt search.
7. **`mote.line`** (done; see [its README](../../plugins/line/README.md)) **and `mote.widgets`.** `mote.widgets` sets the order, gaps and largest height of the rows above the composer, and which to hide (Kaleb, 2026-12-27). It needs a general hook that gives Lua the list of views and takes back a layout. The views stay with their plugins, because keys, focus and clicks belong to them.
8. **`mote.todo`, `mote.ask`, `mote.web-search`.**
9. **Presets as files.** Rebuild each look from the separate plugins, publish it as a file to copy, and remove `mote.ui.presets`.

## Open questions

- Which search service should `mote.web-search` use?
