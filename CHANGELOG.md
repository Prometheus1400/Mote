# Release notes

## v0.2.0 (2026-12-28)

Mote now reads MCP servers from a file and signs in to remote ones, the process dock is easier to read, and there is a [manual online](https://prometheus1400.github.io/Mote/).

Run `mote update`. It updates Mote and your plugins together.

### What breaks

Most setups need no changes. These matter if you wrote your own look or plugin.

- **The cursor is the terminal's own**, in the shape you set up there. Everyone sees this. If you styled the cursor ([#19](https://github.com/Prometheus1400/Mote/pull/19)):
  - Remove `cursor` and `cursor_blink` from `mote.ui.register_composer`, `query_cursor` from a picker style and `cursor` from the `mote.ask` widget options. They are ignored.
  - Remove `cursor` from the `tokens` of a composer or picker style. It is now an error, and the style is not used.
  - To hide the cursor while keys act on something else, set `show_cursor = false`. A blank `cursor` did that before.
  - A composer or picker that a plugin draws as plain lines has no cursor.
- **Details in `mote.dock` take the place of the composer.** If you restyle the dock or put rows in it ([#16](https://github.com/Prometheus1400/Mote/pull/16)):
  - `inspect` returns `fields = { { label, value } }` instead of `facts`.
  - The `output` option is gone. `rule` and `border` set the line above the details and the box around the output.
  - The `facts` token is now `field` and `value`, and there are new `rule` and `border` tokens.
  - `render` is also called for the details, with `ctx.view == "dock-details"`.

### New

- **MCP servers** are read from `mcp.json` in your configuration folder and from a project's `.mcp.json`. A project's server starts only after `/mcp approve NAME`. Remote servers work over streamable HTTP, with headers or a sign-in through `/mcp login NAME`, and `/mcp` shows and changes them. `--mcp` still works. [How to connect them](https://prometheus1400.github.io/Mote/configuration.html#connect-mcp-servers) ([#15](https://github.com/Prometheus1400/Mote/pull/15)).
- **The dock shows each row's state** with an icon and a colour, and each look styles it its own way. You can change the icons, colours and parts of a row ([#17](https://github.com/Prometheus1400/Mote/pull/17)).
- `mote.vim` has a blinking bar cursor in Insert mode and a steady block in the others ([#19](https://github.com/Prometheus1400/Mote/pull/19)).
- **A manual**, with recipes and a Lua API reference, at [prometheus1400.github.io/Mote](https://prometheus1400.github.io/Mote/) ([#22](https://github.com/Prometheus1400/Mote/pull/22), [#24](https://github.com/Prometheus1400/Mote/pull/24)).

### Fixed

- A plugin's model request can use another configured connection, such as a separate one for web search. It failed with `unknown_address` before ([#18](https://github.com/Prometheus1400/Mote/pull/18)).
- Long notices no longer lose the last character of each wrapped line ([#15](https://github.com/Prometheus1400/Mote/pull/15)).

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
