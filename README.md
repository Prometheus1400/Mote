# Mote

A fast coding agent for the terminal. The core is Rust. Almost everything you might want to change is Lua: tools, context handling, session storage, key bindings and the look.

- **It stays in your terminal.** Finished output goes into normal scrollback, so your terminal's own scrolling, search and selection work.
- **You can replace the parts.** A plugin can swap the `edit` tool, the way long conversations are summarised, or the footer, without rebuilding Mote. The parts Mote ships use the same API.
- **Tools run without asking.** Mote reads and writes files and runs shell commands with your permissions, and shows no approval prompts. Add checks with a plugin if you want them.

Mote is in active development. Commands, the plugin API and saved sessions can change without a migration. It has been developed on macOS and is tested on Linux in CI; Windows is untested. Provider support is tested against recorded formats, not live services.

## Install

You need a recent Rust toolchain and a C compiler.

```sh
git clone https://github.com/Prometheus1400/Mote.git
cd Mote
cargo install --locked --path .
```

Then run `mote` in a project directory.

## Connect a model

Without a provider, Mote answers with a scripted echo and makes no network requests. To connect one, start `mote` and use `/login`, or set the key in your environment:

| Provider | Sign in | Or set | First launch |
| --- | --- | --- | --- |
| ChatGPT plan | `/login chatgpt` | | `mote`, then `/models` |
| OpenCode Go | `/login opencode-go` | `OPENCODE_GO_API_KEY` | `mote`, then `/models` |
| OpenAI API | `/login api-key` | `OPENAI_API_KEY` | `mote --connection api-key --model MODEL_ID` |
| Anthropic API | `/login anthropic` | `ANTHROPIC_API_KEY` | `mote --connection anthropic --model MODEL_ID` |

Pick a model in `/models` to use it now and make it the default for new sessions. Mote never switches to another provider or to paid API billing by itself.

## Use it

Type a prompt and press Enter. While Mote works, `/steer TEXT` corrects the current turn and Alt+Enter queues a message for the next one.

| Key | Action |
| --- | --- |
| Esc | Close a menu, or stop the current turn and keep your draft |
| Esc Esc | With an empty composer, go back to an earlier prompt |
| Ctrl+C | Stop the turn, then clear the draft, then quit |
| Ctrl+D | Quit, when the composer is empty and nothing runs |
| Ctrl+J or Shift+Enter | New line |
| Ctrl+G | Edit the draft in `$VISUAL` or `$EDITOR` |
| Ctrl+O | Expand or collapse tool output |
| Shift+Tab | Change reasoning effort |

`/help` lists every command and key. The main commands are `/models`, `/effort`, `/theme`, `/compact`, `/resume`, `/rewind`, `/new`, `/name`, `/fork`, `/reload` and `/history`.

Sessions are saved in `.mote/store` in the directory you start from. `mote --continue` opens the last one you used here. `mote --resume` or `/resume` lists them, and Mote prints the command to come back when you quit. `/name TEXT` names a session, and `/new` starts a fresh one. `/rewind` returns to an earlier prompt in a copy of the conversation, so you can change it and try again. Files on disk stay as they are.

For scripts, use headless mode:

```sh
mote --headless --prompt "Fix the typo in README.md"
```

Add an MCP server with `--mcp 'github=["my-server","--stdio"]'`. `mote --help` lists every option.

## Configure it

`~/.config/mote/init.lua` is optional. It returns the plugins to load, and can call the API directly:

```lua
mote.ui.set_theme("tokyo-night")

return {
    { name = "mote.ui.presets", opts = { preset = "quiet" } },
    { "./my-plugin.lua", opts = { answer = 42 } },
}
```

Run `/reload` to apply changes. The [plugin guide](plugins/README.md) covers looks, themes, Vim editing and writing your own. [`types/mote.lua`](types/mote.lua) describes the whole API and gives completion in editors that use LuaLS.

| Files | Location |
| --- | --- |
| `init.lua`, `settings.json`, `theme.json` | `$XDG_CONFIG_HOME/mote`, or `~/.config/mote` |
| Accounts and keys | `$XDG_DATA_HOME/mote`, or `~/.local/share/mote` |
| Cached model lists | `$XDG_CACHE_HOME/mote`, or `~/.cache/mote` |

Mote also reads `AGENTS.md` files and `.agents/skills` folders, in your home directory and from the project root down to the working directory.

## Work on Mote

[AGENTS.md](AGENTS.md) has the code map, commands and rules. The [architecture](docs/design/architecture.md) explains how the parts fit together, and the [documentation index](docs/README.md) lists the rest.
