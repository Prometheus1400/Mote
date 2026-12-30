<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/mote-mark.svg">
  <img src="assets/mote-mark-light.svg" width="120" alt="">
</picture>

# Mote

A fast coding agent for the terminal.<br>
A small Rust core. The rest is yours to change, in Lua.

[Install](#install) · [Manual](https://prometheus1400.github.io/Mote/) · [Plugins](plugins/README.md) · [Write an extension](docs/book/writing-extensions.md)

<img src="assets/mote-start-screen.png" width="380" alt="Mote's start screen: the particle mark beside the version, directory, branch and model">

</div>

The core is Rust. Almost everything you might want to change is Lua: tools,
context handling, session storage, key bindings and the look.

- **It stays in your terminal.** Finished output goes into normal scrollback,
  so your terminal's own scrolling, search and selection work.
- **You can replace the parts.** A plugin can swap the `edit` tool, how long
  conversations are summarised, or the footer, without rebuilding Mote. The
  parts Mote ships use the same API.
- **Tools run without asking.** Mote reads and writes files and runs shell
  commands with your permissions, and shows no approval prompts. Add checks
  with a plugin if you want them.

It began with an agent that got slow in long sessions, and with a proxy that had
to transform the whole session again for every request, because the agent's own
handling of it could not be replaced. [Why Mote exists](docs/book/why.md) tells
the story.

## The manual

- [Why Mote exists](docs/book/why.md) says what it is for.
- [Install and connect](docs/book/start.md) covers installation, the beta's
  limits and connecting a model.
- [Recipes](docs/book/recipes.md) has whole `init.lua` files to copy.
- [Using Mote](docs/book/usage.md) covers keys, queued messages, sessions,
  context, files, shell commands and troubleshooting.
- [Providers and models](docs/book/providers.md) covers sign-in, compatible
  endpoints, context windows, effort and thinking.
- [Configuration](docs/book/configuration.md) covers `init.lua`, plugins,
  MCP servers, looks, themes, tool display and writing extensions.
- [Automation](docs/book/automation.md) covers headless commands and the JSON
  protocol.

The [first-party plugin guide](plugins/README.md) has every plugin's README and
options. [Write an extension](docs/book/writing-extensions.md) teaches the Lua API, and
[Lua API](docs/book/lua-api.md) says what it is for and has the reference.
The [documentation index](docs/README.md) maps design docs and contributing
material.

## The beta

Mote is in beta. Know this first:

- **Updates can break things.** Commands, configuration, the plugin API and
  the format of saved sessions can change without a migration. An update can
  leave you unable to open old sessions.
- **It acts without asking.** Use it where you can undo what it does, such as
  a clean Git checkout.
- **Providers are tested against recorded replies, not live services.**
  Signing in or streaming can fail in ways that no test has seen.
  [Tell us](#report-a-problem).
- **macOS and Linux only.** The tests run on both. Windows is untested.

[Open issues](https://github.com/Prometheus1400/Mote/issues) list known defects and gaps.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/Prometheus1400/Mote/main/install.sh | sh
```

This puts the newest [release](https://github.com/Prometheus1400/Mote/releases)
in `~/.local/bin`, or in `MOTE_INSTALL_DIR`. It works on Macs with Apple
silicon, and on Linux x86-64 and ARM (aarch64) with glibc 2.35 or newer, such
as Ubuntu 22.04 and Debian 12. Then run `mote` in a project directory. Plugins
also need `git`.

**To update, run `mote update`.** It installs the newest release and updates
your plugins with it, because during the beta, plugins and Mote from different
releases may not work with each other. The [release notes](CHANGELOG.md) say
what breaks.

Mote asks GitHub once a day for the newest release and tells you when yours is
older. The request says nothing about you or your project, and nothing is
installed until you run `mote update`. Set `MOTE_UPDATE_CHECK=off` to stop the
check.

**From source**, for other systems or the newest changes, with a C compiler and
[Rust](https://rustup.rs) 1.95 or newer:

```sh
cargo install --locked --git https://github.com/Prometheus1400/Mote mote
```

Plugins without a pin follow releases. With a Mote that is newer than the last
one, set [`branch = "main"`](docs/design/extension-host.md#which-plugins-load)
for Mote's.

## Connect a model

Start `mote`, type a prompt and press Enter. If no model is connected, the
prompt stays where it is and `/login` opens. You can also run `/login` first,
or set the key in your environment. The [provider guide](docs/book/providers.md)
has the sign-in table, compatible endpoints and context settings.

## Use it

Type a prompt and press Enter. While Mote works, `/steer TEXT` corrects the
current turn and Alt+Enter queues a message for the next one. `!command` runs
a shell command and shows it to the model with your next prompt;
`!!command` keeps it out of the conversation. Enter a path, paste it, or type
`@` to let the model read an image.

Sessions are saved under `~/.local/share/mote/sessions`. `/resume` lists those
from this directory, `/rewind` forks before a prompt without changing files on
disk, and `mote --continue` returns to the last session used here.

For scripts:

```sh
mote --headless --prompt "Fix the typo in README.md"
```

Add `--json` to [follow and steer the session from another program](docs/book/automation.md).
[MCP servers](docs/book/configuration.md#connect-mcp-servers) listed in
`mcp.json` add their own tools. `mote --help` lists the flags and `/help` lists the terminal commands and keys.
The [usage guide](docs/book/usage.md) covers the rest.

## Configure it

A new Mote is plain: no footer, working row, task list or start panel. Those
are [plugins](plugins/README.md), enabled in `~/.config/mote/init.lua`:

```lua
mote.ui.set_theme("tokyo-night")

return {
    { "Prometheus1400/Mote", plugins = {
        "mote.line", "mote.tools", "mote.activity", "mote.paste",
        { "mote.ui.presets", opts = { preset = "codex" } },
    } },
}
```

Run `mote plugins install` to download repositories named in `init.lua`. Then
run `mote plugins update` to move to the newest compatible release, or use
`/plugins` inside Mote. `/reload` applies configuration changes between turns.
See the [configuration guide](docs/book/configuration.md) for plugin entries,
pins, local Lua files, looks, themes and tool display.

**Plugins are trusted code.** A plugin runs in Mote's process without a sandbox
and can do everything you can: read files, run commands and use your sign-ins.
Install only plugins whose source you trust, and check what changed when you
update.

**[Write an extension](docs/book/writing-extensions.md)** to add a command, a tool,
a key or something on screen. It starts with three lines of Lua and ends with a
plugin that others can install.

| Files | Location |
| --- | --- |
| `init.lua`, `mcp.json`, `connections.json`, `settings.json`, `theme.json` | `$XDG_CONFIG_HOME/mote`, or `~/.config/mote` |
| Accounts and keys, and MCP approvals and sign-ins | `$XDG_DATA_HOME/mote`, or `~/.local/share/mote` |
| Sessions | `$XDG_DATA_HOME/mote/sessions`, or `~/.local/share/mote/sessions` |
| Cached model lists, and when Mote last looked for a release | `$XDG_CACHE_HOME/mote`, or `~/.cache/mote` |
| Diagnostic logs | `$XDG_DATA_HOME/mote/logs`, or `~/.local/share/mote/logs` |

Mote also reads `AGENTS.md` files and `.agents/skills` folders in your home
directory and from the project root down to the working directory. See
[Configuration](docs/book/configuration.md#settings-storage-and-diagnostics-files)
for the file table and settings.

## Report a problem

[Open an issue](https://github.com/Prometheus1400/Mote/issues) with:

- What you did, what you expected and what happened.
- What `mote --version` prints, your system and your terminal.
- The provider and model, without keys.
- Whether it also happens without your plugins: `mote --init /dev/null`.
- The log of a run with `RUST_LOG=mote=debug mote`, from
  `~/.local/share/mote/logs/mote.log`. Read it before you post it.

Logs are private files under `~/.local/share/mote/logs` (`$XDG_DATA_HOME/mote/logs`).
They rotate at 5 MiB and keep five files total, shared across launches and
concurrent Mote processes. They include diagnostics but not prompts, replies,
tool arguments or output. See
[diagnostics](docs/design/diagnostics.md) for filtering, metadata and limits.

## Work on Mote

[AGENTS.md](AGENTS.md) has the code map, commands and rules. The
[architecture](docs/design/architecture.md) explains how the parts fit
together, and the [documentation index](docs/README.md) lists the rest.

## Licence

[Apache License 2.0](LICENSE). [NOTICE](NOTICE) lists the code and data that
come from other projects.
