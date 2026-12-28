# Release notes

## v0.1.0 (2026-12-28)

The first beta of Mote, a coding agent for the terminal. The core is Rust, and almost everything you might want to change is Lua.

```sh
curl -fsSL https://raw.githubusercontent.com/Prometheus1400/Mote/main/install.sh | sh
```

### Know this first

- **Tools run without asking.** Mote changes files and runs commands with your permissions. Use it where you can undo that, such as a clean Git checkout.
- **Updates can break things**, saved sessions included. These notes say what breaks. `mote update` updates Mote and its plugins together.
- **The providers are tested against recorded replies, not live services.** If signing in or an answer fails, please [open an issue](https://github.com/Prometheus1400/Mote/issues).
- macOS and Linux only.

### What is in it

- **Models:** a ChatGPT plan, the OpenAI and Anthropic APIs, OpenCode Go, and any server with an API like OpenAI's or Anthropic's.
- **In the terminal:** finished output stays in your scrollback. Steer a turn while it runs, attach files with `@`, run your own commands with `!`, go back with `/rewind`, and continue any session later.
- **Tools:** reading, writing and editing files, a shell, a mode in which the model writes code that calls the tools, and local MCP servers.
- **For scripts:** `mote --headless` runs prompts without a terminal, and `--json` lets another program follow and steer.
- **Updates:** Mote asks GitHub once a day for the newest release and tells you when there is one. `mote update` installs it. `MOTE_UPDATE_CHECK=off` stops the check.
- **Your own extensions:** commands, tools, keys, views and whole replacements for parts of Mote. [Write an extension](https://github.com/Prometheus1400/Mote/blob/main/docs/writing-extensions.md) starts with three lines of Lua.
- **17 plugins** that you choose from, installed from git: looks to switch between, a footer, a todo list, subagents, background processes, web search, Vim editing, a context that folds finished work away, and more. [The list](https://github.com/Prometheus1400/Mote/blob/main/plugins/README.md).

### If you built Mote before this release

- Plugins without a pin now follow releases instead of the newest commit. To keep getting unreleased ones, set `branch = "main"` for that repository in `init.lua` ([#5](https://github.com/Prometheus1400/Mote/pull/5)).
