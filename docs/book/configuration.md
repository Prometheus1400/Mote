# Configuration

Mote's new terminal is deliberately plain: no footer, working row, task list
or start-of-session panel. Those are plugins. Configuration lives in
`$XDG_CONFIG_HOME/mote`, usually `~/.config/mote`, or in the file named by
`--init PATH`. Start with `init.lua`.

## A small `init.lua`

`init.lua` is optional. It returns the plugins to load and can call the public
Lua API directly:

```lua
mote.ui.set_theme("tokyo-night")

return {
    { "Prometheus1400/Mote", plugins = {
        "mote.line", "mote.tools", "mote.activity", "mote.paste",
        { "mote.ui.presets", opts = { preset = "codex" } },
    } },
}
```

`--init PATH` loads another configuration. Start with `./` for a file or folder
beside `init.lua`: a relative path is resolved against it. A plain
`owner/repo` is GitHub, `url` is another Git URL and `dir` is a local checkout
or folder. Local files, folders and functions need no manifest, lockfile or
Git. Run `/reload` after a change; reload happens only between turns, with no
messages queued, and rebuilds Lua state. Anything that must survive belongs in settings or session
history. An error names the file and line, skips that extension and loads the
rest. A missing required part (context manager, prompt builder or store) stops
the session from opening.

Plugins register through the same API whether they are bundled, first-party
or local. Registration is grouped by `mote.tools`, `mote.commands`,
`mote.autocomplete`, `mote.agent`, `mote.prompt`, `mote.context`, `mote.store`,
`mote.ui`, `mote.extensions`, and the root `mote.on`, `mote.emit` and
`mote.promise`. `setup` should only register; the session may not be ready
yet, so do work in callbacks. Tools, commands and roles register once at load;
listeners and views can register during a callback. See
[extension host](../../docs/design/extension-host.md) and
[the API reference](../../types/mote.lua).

## Bundled defaults

These ship with the binary, need no network and use the public API. Set an
option by name or switch one off:

```lua
return {
    { name = "bundled.context", opts = { compact_at = 0.7 } },
    { name = "bundled.effort", enabled = false },
}
```

| Name | Role |
| --- | --- |
| `bundled.context`, `bundled.prompt`, `bundled.store` | Required context, system-prompt and session-store parts. Replace them rather than switching them off |
| `bundled.project-guidance`, `bundled.skill-guidance` | `AGENTS.md` and `.agents/skills` discovery |
| `bundled.effort` | Shift+Tab for reasoning effort |
| `bundled.mentions` | `@` file suggestions |
| `bundled.theme.*` | The colour themes |
| `bundled.look` | The module through which a plugin follows looks |

The bundled list and options are in [`bundled/`](../../bundled/README.md).
Each bundled option has a public equivalent; do not assume private access.
The context manager defaults to compacting at 85% of the remaining budget
after guidance and saves summaries in history. The store defaults to SQLite;
JSONL is available through `opts.backend = "jsonl"` as described in
[Saved sessions and the store](usage.md#saved-sessions-and-the-store). See
[context and session store](../../docs/design/context-and-session-store.md).
`AGENTS.md`, skills and prompt guidance are covered in
[Project instructions and skills](usage.md#project-instructions-and-skills).

## Plugin management

The [first-party plugins](../../plugins/README.md) are 17 independent
packages. Each has its own README and options. Add the ones you want to
`init.lua`. `mote plugins install` does not scan folders: it reads repository
entries and installs only what they name.

```lua
return {
    { "Prometheus1400/Mote", plugins = {
        "mote.vim", "mote.line", "mote.tools", "mote.activity", "mote.paste",
        { "mote.ui.presets", opts = { preset = "codex" } },
    } },
}
```

Then install, check, update or roll back from the command line:

```sh
mote plugins install       # download repositories in init.lua
mote plugins list          # show what is installed
mote plugins check         # show what is newer
mote plugins update        # move to the newest release that fits this Mote
mote plugins restore       # return to commits in plugins.lock.json
mote plugins clean         # remove unused checkouts
```

`/plugins` offers the same operations in the terminal; all commands accept
`--init PATH`. `mote plugins update REPO` updates one repository. `REPO` is
its name as `list` shows it, or the end of that name, such as `tools`. When
several names end that way, nothing is updated and you are asked for the full
one. Only one of these commands runs at a time, also across several Motes: a
second one waits up to a minute for the first, then asks you to try again.

Checkouts live in `$XDG_DATA_HOME/mote/plugins`, and `plugins.lock.json`
beside `init.lua` records the exact commits. After you change a pin or a URL,
run `update`, which records it. Until then `restore` refuses that repository.

Left at the defaults, a repository follows the newest release compatible with
the installed Mote; without a release, the default branch. Pin a repository
when you need a fixed copy:

| Pin | Update target |
| --- | --- |
| `branch = "next"` | The newest commit on that branch |
| `tag = "v1.*"` | The newest release matching and fitting this Mote; pre-releases are skipped |
| `tag = "v1.2.0"` | That exact release |
| `commit = "2af7908"` | That exact commit |
| `dir = "~/path/to/plugins"` | A local checkout; Mote only reads and never updates it |

A release needs a tag such as `v1.2.0`. It fits when its `mote-plugins.json`
manifest names the same plugin API number as this Mote, or has no manifest.
No matching release leaves the checkout unchanged and reports what to update.
An entry with no pin follows releases, so `branch = "main"` is for following
Mote's work between releases. Mote reads no network while loading plugins.

Your own work in a checkout stays. Local changes are never overwritten or
deleted. `update` and `restore` keep a commit of yours that is on no branch or
tag: they leave the checkout as it is until you put the commit on a branch with
`git branch`. `clean` keeps a checkout with commits that no remote branch or
tag has, on a branch, in a stash or checked out. Files that git ignores, such
as build output, don't keep it: they are deleted with the checkout, and `clean`
names them. For a checkout you are editing, use `dir` rather than the
repository name. The exact pin, manifest and manager rules are in
[which plugins load](../../docs/design/extension-host.md#which-plugins-load)
and [the plugin manager decision](../../docs/decisions/0098-git-plugin-manager.md).

## Looks, themes and tools

A look configures the composer and message presentation and passes options to
other plugins that draw rows. It does not add plugins: with no `mote.line`,
there is no footer; with no `mote.activity`, there is no working row. Native
rendering is the `mote` look. `mote.ui.presets` ships the `codex`,
`claude-code` and `mote-minimal` looks:

```lua
{ "Prometheus1400/Mote", plugins = {
    "mote.line", "mote.tools", "mote.activity", "mote.dashboard",
    { "mote.ui.presets", opts = { preset = "codex" } },
} }
```

`/preset` lists looks and switches between them. `/preset codex` saves a
choice for the next run; `/preset mote` goes back to the native look. Without
saved or configured choice the terminal uses native. Look and plugin options
merge so user options win over a look's, and a look can supply defaults for
any plugin. `/preset mote-minimal` puts the composer on the plain terminal
background and reduces the space used by the widgets. With `mote.tools`, it folds
tool calls into summary lines and keeps the diff under edits and writes. Ctrl+O
brings back the detail.

To create a look, copy a file beside `init.lua` and register it
under a new lowercase name:

```lua
{ "mote.ui.presets", opts = {
    looks = { calm = require("./looks/calm.lua") },
} }
```

```lua
-- looks/calm.lua
return function(mote)
    mote.ui.register_composer({ prompt = "» ", border = false })
    return {
        margin = 1,
        tools = { layout = "blocks", blocks = { mark = "* " } },
        line = { items = { model = { token = "accent" } } },
        todo = { widget = { heading = "" } },
    }
end
```

See [make your own look](../../plugins/presets/README.md#make-your-own) for all
look fields, and [restyle a plugin from a look](../../plugins/README.md#restyle-a-plugin-from-a-look)
for `ui.options` and `ui.margin`.

### Themes

Themes are bundled and do not need a separate install. Use `/theme` to choose
from 14 colour themes; the choice is saved to `theme.json` and takes priority.
Without a saved choice, `init.lua` can set one:

```lua
mote.ui.set_theme("tokyo-night")
```

The names are `default-dark`, `default-light`, `terminal`,
`catppuccin-latte`, `catppuccin-frappe`, `catppuccin-macchiato`,
`catppuccin-mocha`, `tokyo-night`, `tokyo-night-storm`, `tokyo-night-moon`,
`tokyo-night-day`, `rose-pine-main`, `rose-pine-moon` and
`rose-pine-dawn`. Themes choose colour tokens; UI hooks choose layout. The
full list and the surface hooks are in [terminal appearance](../../docs/design/terminal-appearance.md).

### Tool display

`mote.tools` draws calls and results in the transcript, and is configured by
the active look. Its `native` layout is Mote's own rendering. `blocks` gives
each call a header and output below it, while `summary` groups routine calls
and shows edit previews. Ctrl+O (or F2) expands any layout in place. A
plugin tool can provide `label`, a layout `kind` and a `describe` sentence for
looks. `mote.ui.register_tool_display(name, ...)`
changes the display of a tool you do not own, while `mote.ui.register_tool_detail`
fills an expanded body. The options and examples are in
[the tool plugin](../../plugins/tools/README.md) and the
[appearance guide](../../docs/design/terminal-appearance.md#expansion-controls).
The [visual language](../../docs/design/visual-language.md) covers Mote's own
look with no plugin.

### Keys and views

`mote.ui.register_view` adds rows, `mote.ui.register_layout` changes their
order and height, and `mote.ui.register_action` registers a shortcut. An action
can return `focus`, `draft` or `submit`; a view gets the keys while focused.
Mote's `mote/queue` and `mote/retry` rows are views too, and a plugin may
suggest hiding one it replaces. The rules, `when` conditions, pickers and
shown sessions are in [views from plugins](../../docs/design/frontend.md#views-from-plugins)
and [another session on screen](../../docs/design/frontend.md#another-session-on-screen).
`mote.widgets` makes order, gaps and heights configurable.
`mote.queue` has its own Enter and queue keys, and `mote.vim` has its own
composer modes. `mote.subagents` can show an agent's conversation in place of
the main one with a labelled bar above the composer.

## Connect MCP servers

List servers in `~/.config/mote/mcp.json`, in the format other MCP clients use:

```json
{
  "mcpServers": {
    "files": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "."] },
    "docs": { "url": "https://example.com/mcp", "headers": { "Authorization": "Bearer ${DOCS_TOKEN}" } }
  }
}
```

An entry with a `command` is a local server, and one with a `url` is a remote
one that speaks streamable HTTP. The older SSE transport is not supported.
`${NAME}` and `${NAME:-default}` are replaced from your environment, so keys can
stay out of the file.

Mote also reads a project's `.mcp.json`, but starts its servers only after you
approve them. In the terminal, open `/mcp` for a searchable list of servers,
with those that need attention first. Type to filter, use the arrow keys to
move, and press Enter to see the selected server's actions and tools. Select
**Approve and connect** to review the project entry, then press Enter to approve
it. For a remote server that needs browser sign-in, choose **Sign in**. Escape
goes back or closes the list.

The typed commands still work, including `/mcp approve NAME` and
`/mcp login NAME`. From a shell, `mote --headless --invoke mcp` prints the
server report, and `mote --headless --invoke mcp --arg approve --arg NAME`
saves an approval. For one launch, `--mcp 'github=["my-server","--stdio"]'`
adds a local server without a file.

A server's tool `edit` is named `github__edit` after its server, so it cannot
replace Mote's own.

### How the model finds MCP tools

The model is not sent every MCP tool with each request, which would fill its
context. It is told which servers there are and how many tools each has. In a
`codemode` script it then searches them, reads the arguments of the one it wants
and calls it. You do not have to do anything for this.

A line about each server helps the model choose. Mote takes it from the
server, when the server says what it is for, or from your `description`:

```json
{
  "mcpServers": {
    "github": {
      "url": "https://example.com/mcp",
      "description": "Issues and pull requests of our repositories"
    },
    "files": { "command": "server", "exposure": "direct" }
  }
}
```

`"exposure": "direct"` sends a server's tools with every request, as the
built-in ones are. Use it for a small server whose tools you want used often.
The default is `"codemode"`.

The terminal opens without waiting for your servers. A prompt you send before
they are connected waits for them, so the model gets all their tools, and
Escape cancels that wait. A headless run waits for them before it starts. A
server that takes more than 10 seconds to start, or then more than 10 to list
its tools, is skipped and named. [MCP servers](../../docs/design/tool-system.md#mcp-servers)
has the details.

## Hide or check tools

`--hide-tool NAME` hides a tool from the model for one launch. For a lasting
rule, use `init.lua`: a `mote.tools.register_check` callback can refuse a call,
and a `mote.tools.register_filter` removes tools from the model and
[Code Mode](../../docs/design/tool-system.md#code-mode). A plugin can also
register a replacement tool. `mote.tools.definitions()` returns the current
tools, and the [API reference](../../types/mote.lua) lists the functions.

## Hook into the session

The session emits `turn_started`, `reply_accepted`, `tool_result_accepted`,
`step_retrying`, `turn_ended` and `queue_changed`. A plugin can add a prompt
section, filter a reply, run a completion check that asks for another step, or
send a message to the agent with `mote.agent.send`. A listener runs after a
turn or tool outcome is accepted; the session waits for `tool_result_accepted`
listeners before continuing. Process output is delivered by
`mote.process.spawn`, and plugin-owned sessions use `mote.session.start` with
`session:show`. See
[processes and messages](../../docs/design/extension-host.md#processes-and-messages-to-the-agent).

## Settings, storage and diagnostics files

| File or folder | Location |
| --- | --- |
| `init.lua`, `mcp.json`, `connections.json`, `settings.json`, `theme.json` | `$XDG_CONFIG_HOME/mote`, or `~/.config/mote` |
| Plugin checkouts and `plugins.lock.json` | `plugins.lock.json` beside `init.lua`; checkouts under `$XDG_DATA_HOME/mote/plugins` |
| Accounts and keys, and MCP approvals and sign-ins | `$XDG_DATA_HOME/mote`, or `~/.local/share/mote` |
| Sessions | `$XDG_DATA_HOME/mote/sessions`, or `~/.local/share/mote/sessions` |
| Images read from history | `<store root>/images` |
| Cached model lists and release-check time | `$XDG_CACHE_HOME/mote`, or `~/.cache/mote` |
| Diagnostic logs | `$XDG_DATA_HOME/mote/logs`, or `~/.local/share/mote/logs` |

Mote also reads `AGENTS.md` files and `.agents/skills` folders in your home
directory and from the project root down to the working directory. Settings
such as the last model, effort and preset live in `settings.json`. `--home DIR`
uses another home for plugins and files Mote reads there, such as `AGENTS.md`.
`--store DIR` selects a session store, and `--dir PATH` sets the directory
recorded for a new session. Environment overrides include
`MOTE_UPDATE_CHECK=off`, `MOTE_INSTALL_DIR`, `MOTE_VERSION`, `RUST_LOG`, the
provider key variables in [Providers](providers.md), and the `key_env` named in
`connections.json`. A [`key_command`](providers.md#keys-from-a-command) there is
a program that Mote runs.

## Write a Lua extension

The API is available from `init.lua` immediately. To grow code, use a file
whose `setup` receives the options from `init.lua`:

```lua
-- greet.lua
return {
    setup = function(opts)
        opts = opts or {}
        mote.commands.register("greet", function(call)
            mote.ui.notify((opts.greeting or "Hello") .. ", " .. (call.arguments[1] or "you") .. "!")
        end, { description = "Say hello" })
    end,
}
```

Enable it with `{ "./greet.lua", opts = { greeting = "Hi" } }`. Check Lua
without the terminal with `mote --headless --invoke hello`; errors go to stderr
and successful commands are not printed. The
[extension guide](writing-extensions.md) starts from three lines and
covers tools, keys, events, sharing with other plugins and testing. The
[public API types](../../types/mote.lua) list every function and field. A
plugin that reaches the network or runs tools is trusted code with your
permissions; Mote has no sandbox for Lua or native modules.
