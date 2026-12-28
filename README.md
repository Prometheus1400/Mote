# Mote

A fast coding agent for the terminal. The core is Rust. Almost everything you might want to change is Lua: tools, context handling, session storage, key bindings and the look.

- **It stays in your terminal.** Finished output goes into normal scrollback, so your terminal's own scrolling, search and selection work.
- **You can replace the parts.** A plugin can swap the `edit` tool, the way long conversations are summarised, or the footer, without rebuilding Mote. The parts Mote ships use the same API.
- **Tools run without asking.** Mote reads and writes files and runs shell commands with your permissions, and shows no approval prompts. Add checks with a plugin if you want them.

## The beta

Mote is in beta. Know this first:

- **Updates can break things.** Commands, configuration, the plugin API and the format of saved sessions can change without a migration. An update can leave you unable to open old sessions.
- **It acts without asking.** Use it where you can undo what it does, such as a clean Git checkout.
- **Providers are tested against recorded replies, not live services.** Signing in or streaming can fail in ways that no test has seen. [Tell us](#report-a-problem).
- **macOS and Linux only.** The tests run on both. Windows is untested.

[Open work](docs/open-work.md) lists known defects and gaps.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/Prometheus1400/Mote/main/install.sh | sh
```

This puts the newest [release](https://github.com/Prometheus1400/Mote/releases) in `~/.local/bin`, or in `MOTE_INSTALL_DIR`. It works on Macs with Apple silicon, and on Linux x86-64 and ARM (aarch64) with glibc 2.35 or newer, such as Ubuntu 22.04 and Debian 12. Then run `mote` in a project directory. Plugins also need `git`.

**To update, run `mote update`.** It installs the newest release and updates your plugins with it, because during the beta, plugins and Mote from different releases may not work with each other. The [release notes](CHANGELOG.md) say what breaks.

Mote asks GitHub once a day for the newest release and tells you when yours is older. The request says nothing about you or your project, and nothing is installed until you run `mote update`. Set `MOTE_UPDATE_CHECK=off` to stop the check.

**From source**, for other systems or the newest changes, with the current stable [Rust](https://rustup.rs) and a C compiler:

```sh
cargo install --locked --git https://github.com/Prometheus1400/Mote
```

Plugins without a pin follow releases. With a Mote that is newer than the last one, set [`branch = "main"`](docs/design/extension-host.md#which-plugins-load) for Mote's.

## Connect a model

Mote needs a model before it can answer. Start `mote`, type a prompt and press Enter: the prompt stays where it is and `/login` opens. You can also run `/login` first, or set the key in your environment:

| Provider | Sign in | Or set | First launch |
| --- | --- | --- | --- |
| ChatGPT plan | `/login chatgpt` | | `mote`, then `/models` |
| OpenCode Go | `/login opencode-go` | `OPENCODE_GO_API_KEY` | `mote`, then `/models` |
| OpenAI API | `/login api-key` | `OPENAI_API_KEY` | `mote`, then `/model api-key:MODEL_ID` |
| Anthropic API | `/login anthropic` | `ANTHROPIC_API_KEY` | `mote`, then `/model anthropic:MODEL_ID` |

Pick a model in `/models` to use it now and make it the default for new sessions. `--connection NAME --model MODEL_ID` selects one for a single launch. Mote never switches to another provider or to paid API billing by itself.

### Your own endpoint

Mote can use any server with an OpenAI- or Anthropic-compatible API: Ollama, vLLM, LM Studio, a gateway, or another provider. List them in `~/.config/mote/connections.json`, under names you choose:

```json
{
  "ollama": {
    "api": "openai-chat",
    "base_url": "http://localhost:11434/v1",
    "auth": "none",
    "models": [{ "id": "qwen3-coder", "context_window": 32768 }]
  },
  "work": {
    "api": "anthropic-messages",
    "base_url": "https://llm.example.com/anthropic",
    "key_env": "WORK_LLM_KEY",
    "models": [{ "id": "claude-sonnet", "context_window": 200000, "max_output_tokens": 32000 }]
  }
}
```

Restart Mote, then pick a model in `/models`, or run `mote --connection ollama --model qwen3-coder`. A model you name with `--model` does not have to be listed.

| Field | Meaning |
| --- | --- |
| `api` | `openai-chat` (Chat Completions, what most servers offer), `openai-responses` or `anthropic-messages` |
| `base_url` | For OpenAI APIs, include the version, usually `/v1`. For Anthropic, leave it out |
| `auth` | `"bearer"`, `"none"`, or `{ "header": "api-key" }` for a key in another header. The default is `"bearer"`, or the `x-api-key` header for Anthropic |
| `key_env` | Environment variable that holds the key. You can use `/login NAME` instead. Do not put keys in this file |
| `headers` | Extra headers to send with each request |
| `models` | Models to show in `/models`. Set `context_window` to what the server really allows: without it, Mote assumes 100,000 tokens and cannot say how full the context is, only how many tokens it holds. `max_output_tokens` caps each reply. Set `images` to `true` if the model can see images |

Mote knows how much context most models on the built-in connections hold, and uses up to 272,000 tokens of it. Long requests cost more, so it stops earlier for a model whose price goes up sooner. To use another size, name the model under its connection (`anthropic`, `api-key`, `chatgpt` or `opencode-go`):

```json
{
  "anthropic": { "models": [{ "id": "claude-opus-5-6", "context_window": 1000000 }] }
}
```

## Use it

Type a prompt and press Enter. While Mote works, `/steer TEXT` corrects the current turn and Alt+Enter queues a message for the next one.

To show Mote an image, put its path in the message: paste it, drop the file on the terminal, or type `@` to find it.

Start a message with `!` to [run a shell command](docs/design/frontend.md#shell-mode) yourself. The model sees it with your next prompt. With `!!` it never does.

| Key | Action |
| --- | --- |
| Esc | Close a menu, or stop the current turn and keep your draft |
| Esc Esc | With an empty composer, go back to an earlier prompt |
| Ctrl+C | Stop the turn, then clear the draft, then quit |
| Ctrl+D | Quit, when the composer is empty and nothing runs |
| Ctrl+J or Shift+Enter | New line |
| Up, Down | From the first or last line, walk earlier prompts and return to your draft |
| Ctrl+R | Search earlier prompts |
| Ctrl+G | Edit the draft in `$VISUAL` or `$EDITOR` |
| Ctrl+O | Expand or collapse tool output |
| Shift+Tab | Change reasoning effort |

`/help` lists every command and key. The main commands are `/models`, `/effort`, `/theme`, `/compact`, `/session`, `/resume`, `/rewind`, `/retry`, `/new`, `/name`, `/fork`, `/reload`, `/prompt`, `/mcp` and `/history`.

Without a footer, Mote tells you once when the context passes 80% full. `/session` shows the number and the session's token counts at any time.

Mote saves sessions from all projects in one store, normally `~/.local/share/mote/sessions`. `/session` shows the exact path. Use `--store DIR` to keep a separate store.

`mote --continue` opens the last session you used here. `mote --resume` or `/resume` lists sessions from this directory. Press Ctrl+A in the list to see every directory in the store. Mote prints the command to come back when you quit. `/name TEXT` names a session, and `/new` starts a fresh one. `/rewind` returns to an earlier prompt in a copy of the conversation, so you can change it and try again. Files on disk stay as they are.

For scripts, use headless mode:

```sh
mote --headless --prompt "Fix the typo in README.md"
```

Without `--prompt`, each line of stdin is a prompt. Ctrl+C or SIGTERM stops the turn and its commands, and saves the session.

Add `--json` to [follow and steer the session from another program](docs/design/session-runtime-and-agent-loop.md#driving-a-session-from-another-program).

`mote --help` lists every option.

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

Mote also reads a project's `.mcp.json`, but starts its servers only after you approve them. `/mcp` shows each server and its tools. For a remote server that needs a browser sign-in, type `/mcp login NAME`. The [tool system](docs/design/tool-system.md#mcp-servers) has the details.

## Add plugins and configure it

A new Mote is plain: no footer, no working row, no list of tasks. Those are [plugins](plugins/README.md), and you choose the ones you want in `init.lua`.

`~/.config/mote/init.lua` is optional. It returns the plugins to load, and can call the API directly:

```lua
mote.ui.set_theme("tokyo-night")

return {
    { "Prometheus1400/Mote", plugins = {
        "mote.line", "mote.tools", "mote.activity",
        { "mote.ui.presets", opts = { preset = "quiet" } },
    } },
}
```

`mote plugins install` downloads the plugins it names from git, and `mote plugins update` moves them to the newest release that fits your Mote. `/plugins` does the same inside Mote. Run `/reload` to apply changes. The [plugin guide](plugins/README.md) lists the plugins, looks and themes.

**Plugins are trusted code.** A plugin runs in Mote's process without a sandbox and can do everything you can: read files, run commands and use your sign-ins. Install only plugins whose source you trust, and check what changed when you update.

**[Write an extension](docs/writing-extensions.md)** to add a command, a tool, a key or something on screen. It starts with three lines of Lua and ends with a plugin that others can install.

| Files | Location |
| --- | --- |
| `init.lua`, `mcp.json`, `connections.json`, `settings.json`, `theme.json` | `$XDG_CONFIG_HOME/mote`, or `~/.config/mote` |
| Accounts and keys, and MCP approvals and sign-ins | `$XDG_DATA_HOME/mote`, or `~/.local/share/mote` |
| Sessions | `$XDG_DATA_HOME/mote/sessions`, or `~/.local/share/mote/sessions` |
| Cached model lists, and when Mote last looked for a release | `$XDG_CACHE_HOME/mote`, or `~/.cache/mote` |
| Diagnostic logs | `$XDG_DATA_HOME/mote/logs`, or `~/.local/share/mote/logs` |

Mote also reads `AGENTS.md` files and `.agents/skills` folders, in your home directory and from the project root down to the working directory.

## Report a problem

[Open an issue](https://github.com/Prometheus1400/Mote/issues) with:

- What you did, what you expected and what happened.
- What `mote --version` prints, your system and your terminal.
- The provider and model, without keys.
- Whether it also happens without your plugins: `mote --init /dev/null`.
- The log of a run with `RUST_LOG=mote=debug mote`, from `~/.local/share/mote/logs/mote.log`. Read it before you post it.

## Diagnostics

Mote records warnings and errors to private log files in debug and release builds. Run `RUST_LOG=mote=debug mote` for lifecycle events and timings, or `RUST_LOG=off mote` to disable logging. Logs rotate at 5 MiB and keep five files total (25 MiB), shared across launches and concurrent Mote processes. They do not include prompts, replies, tool arguments or output. See [diagnostics](docs/design/diagnostics.md) for filtering, metadata and limits.

## Work on Mote

[AGENTS.md](AGENTS.md) has the code map, commands and rules. The [architecture](docs/design/architecture.md) explains how the parts fit together, and the [documentation index](docs/README.md) lists the rest.

## Licence

[Apache License 2.0](LICENSE). [NOTICE](NOTICE) lists the code and data that come from other projects.
