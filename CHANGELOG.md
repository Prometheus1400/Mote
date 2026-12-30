# Release notes

## v0.5.0 (2026-12-30)

### What breaks

- Collapse pastes with the mote.paste and mote.image plugins ([#137](https://github.com/Prometheus1400/Mote/pull/137))

  Mote no longer collapses large pastes by itself. To keep it:

  - Add `"mote.paste"` to the plugins of `Prometheus1400/Mote` in your `init.lua`.
  - Run `mote plugins install`.

### New

- Show the images the model reads under the tool call ([#138](https://github.com/Prometheus1400/Mote/pull/138))
- Keep image chips in sent messages ([#141](https://github.com/Prometheus1400/Mote/pull/141))
- Bring the particle mark to the start screen, spinner and default themes ([#144](https://github.com/Prometheus1400/Mote/pull/144))
- Keep the dashboard after the first message ([#146](https://github.com/Prometheus1400/Mote/pull/146))
- Report agent status to terminals with OSC 7501 ([#149](https://github.com/Prometheus1400/Mote/pull/149))

## v0.4.1 (2026-12-30)

### New

- Show the Vim mode in the mote.line footer ([#130](https://github.com/Prometheus1400/Mote/pull/130))

### Fixed

- Align the queue widget in mote-minimal ([#125](https://github.com/Prometheus1400/Mote/pull/125))
- **presets:** Replace native bar markers in mote-minimal ([#126](https://github.com/Prometheus1400/Mote/pull/126))
- Raise transcript replay history limits ([#127](https://github.com/Prometheus1400/Mote/pull/127))
- **presets:** Show edit diffs and writes in mote-minimal ([#128](https://github.com/Prometheus1400/Mote/pull/128))
- Keep the live area at the bottom after a shorter rebuild ([#129](https://github.com/Prometheus1400/Mote/pull/129))
- Make web search work when the completed output is empty ([#131](https://github.com/Prometheus1400/Mote/pull/131))
- Fill edit and write diff bands from the line number to the right edge ([#132](https://github.com/Prometheus1400/Mote/pull/132))
- **frontend:** Bound transcript replay by rendered rows ([#135](https://github.com/Prometheus1400/Mote/pull/135))

### Faster

- Reuse live tool rows while typing and redrawing the spinner ([#133](https://github.com/Prometheus1400/Mote/pull/133))

## v0.4.0 (2026-12-30)

Infinite context now shows how much folding saves, lets you browse folds in a list, and reports its figures in the footer. OpenCode Go discovers chat models and uses their native APIs, and `/agents` and `/ps` list and stop agents and processes. Two changes to infinite context break direct callers of its tools and scripts that parse its command.

Run `mote update`. It updates Mote and your plugins together.

### What breaks

Most setups need no changes. These matter if you call infinite context's tools or commands yourself.

- **Fold complete ranges with `infinite_context_compress`** ([#111](https://github.com/Prometheus1400/Mote/pull/111)). Give each range `first`, `last` and `summary`, without `block_id`; to combine summaries, give the first and last positions of the whole range. Use `block_id` with `infinite_context_recall` to read a saved block. A batch that includes invalid or protected ranges now saves its valid folds and lists the skipped ranges in its receipt; overlapping ranges are skipped.
- **Bare `/infinite-context` opens a list** ([#121](https://github.com/Prometheus1400/Mote/pull/121)). The list has three tabs: Overview shows the figures, Blocks lists each fold with its summary and Enter shows its originals, and Cache shows cached input and each fold's savings. Use `/infinite-context status` for the text report, which a headless client needs because it has no list to open. The list's words, preview height and style are options. [Infinite context](https://prometheus1400.github.io/Mote/plugin-infinite-context.html).

### New

- **Discover OpenCode Go models and use their native APIs** ([#113](https://github.com/Prometheus1400/Mote/pull/113)). OpenCode Go now discovers chat models instead of listing only DeepSeek V4.1 Flash, and keeps a bundled snapshot when discovery is unavailable. For example, `/model opencode-go:glm-5.4` uses Chat Completions, `opencode-go:gpt-6-luna` uses Responses, and `opencode-go:claude-haiku-5-5` uses the Anthropic Messages adapter; an unlisted `opencode-go:MODEL_ID` uses Go Chat Completions. [Providers and models](https://prometheus1400.github.io/Mote/providers.html#built-in-connections).
- **List, open and stop agents and processes** ([#117](https://github.com/Prometheus1400/Mote/pull/117)). `/ps` lists background processes with their last output and stops one. `/agents` lists the session's agents, finished ones too, and opens or stops one. Without a dock, `mote.line` shows `1 process · /ps` while something runs. The commands' words and the footer item are options. [Processes](https://prometheus1400.github.io/Mote/plugin-processes.html), [subagents](https://prometheus1400.github.io/Mote/plugin-subagents.html).
- **See how much infinite context folds and saves** ([#118](https://github.com/Prometheus1400/Mote/pull/118), [#119](https://github.com/Prometheus1400/Mote/pull/119)). `/infinite-context status` and the Overview tab show the folded share, how much smaller the summaries are, the window taken by the last request, and the share of input read from the provider's cache. With `mote.line`, the footer shows `≈64% folded`, `fold suggested`, `shortened 2 messages` (then `2 shortened`) or `fold reminders paused` as they apply. A fold's receipt shows what it saved, partial batches too, and a rejected fold, unknown block or bad recall range now ends the call as `failed`. Other plugins can read the figures with `mote.extensions.get("mote.infinite-context", "status")()` or listen for `infinite-context.changed`.
- **Change or drop the `/compact` hint** ([#122](https://github.com/Prometheus1400/Mote/pull/122)). The `hint` setting of the `mote.line` context item changes the text shown from 90% full, or `false` drops it: `{ "mote.line", opts = { items = { context = { hint = false } } } }`. [The footer](https://prometheus1400.github.io/Mote/plugin-line.html).

### Fixed

- **Set the `mote-minimal` working row apart and sum up each turn** ([#109](https://github.com/Prometheus1400/Mote/pull/109)). The working row now has a blank row above it, so it no longer reads as another tool call. A finished turn shows its time and cache share, such as `8s · cache 83%`; a failed or stopped turn says so first.
- **Find complete exchanges across plugin records** ([#110](https://github.com/Prometheus1400/Mote/pull/110)). Small exchanges can now add up to a fold even when the plugin saves bookkeeping records between them. Status, reminders and compression work from the same complete exchanges, and a range that ends on one parallel result includes the whole exchange.
- **Pace reminders and warn when pressure rises** ([#112](https://github.com/Prometheus1400/Mote/pull/112)). After five ignored suggestions, reminders pause for ten minutes; crossing into a higher pressure band allows a fresh warning without repeating it on every request. The plugin offers the 12 largest eligible ranges, and three failed folds allow one recovery suggestion before pausing reminders.
- **Keep looks consistent across footer items, notices and view options** ([#115](https://github.com/Prometheus1400/Mote/pull/115)). `mote-minimal` now shows items that other plugins add to the footer, draws notices and `mote.ask` questions with its own marks, and keeps the detail a tool gives for its call. `codex` and `claude-code` keep context items and the `/compact` hint in the footer; warnings and errors have their colour again. `mote.stash` takes its footer style from a look, and `mote.stash`, `mote.todo` and `mote.subagents` follow a look that turns their view off, also after `/preset`.
- **Keep the last character of notices that a look draws** ([#116](https://github.com/Prometheus1400/Mote/pull/116)). `ctx.width` in the notice hook is now the width beside the gutter, so a wrapped notice row no longer loses its last character.

## v0.3.0 (2026-12-29)

Mote's Lua API now uses one name for everything, MCP servers connect while the terminal opens, and there are new looks and connection options. This release breaks plugins and `init.lua` files written for earlier versions.

Run `mote update`. It updates Mote and your plugins together.

### What breaks

Most setups need changes only if you wrote a plugin or an `init.lua`, or saved the `quiet` preset.

- **Give everything in the Lua API one name** ([#37](https://github.com/Prometheus1400/Mote/pull/37)). If you have plugins or an `init.lua` of your own, use the one name that is left. Mote's errors say where, and which names there are.
  - Tools: `handler`, not `execute`, `run` or `call`.
  - Commands: `handler`, `required_args` (not `min_args`), `completions` (not `complete` or `completion`), and the target `"frontend"` (not `"ui"` or `"composer"`). A result has `draft`, not `replacement_draft`. A completer reads `arguments`, not `preceding`.
  - Keys: `name`, `handler`, `view` and `shortcut`, not `action`, `execute`, `run`, `fn`, `view_id` or `key`.
  - Views: `id` and `render`, not `view_id`, `name`, `draw`, `view` or `handler`.
  - Rows: `text`, `lines`, `id`, `selected`, `type`, `token`, `background` and `alignment`, not `label`, `title`, `heading`, `children`, `items`, `rows`, `content`, `key`, `target_id`, `selected_key`, `selected_id`, `selected_target`, `kind`, `role`, `background_token` or `align`. The type `"spacer"` is `"blank"`. An action in a table has `name`.
  - Styled text: `text`, `token` and `background`, not `content`, `label`, `role` or `background_token`.
  - Rows for `mote.ui.format_diff_rows`: `text`, not `code`.
  - Checks of tool calls: the reason is `content`, not `reason`, `message` or `error`. To allow or refuse, use `allowed` or `rejected`, not `ok`.
  - Editors: `handler`, not `input`, `handle`, `handle_input` or `on_input`. A reply has `handled`, `ops`, `menu`, `submit`, `undo_group` and `presentation`. For `defer = true` write `handled = false`, for `dismiss_menu` and `accept_suggestion` write `menu = "dismiss"` and `menu = "accept"`, and for `begin_group`, `end_group` and `group_undo` write `undo_group = "begin"`, `"end"` and `"begin_end"`.
  - Edit operations: `op`, `text`, `at`, `start`, `end`, `delta`, `anchor`, `head` and `cursor`. `set_cursor` takes `at`, not `index`. The operations are `insert`, `replace_range`, `delete_range`, `move_cursor` and `set_selection`, not `insert_text`, `replace`, `delete`, `move` and `select_range`.
  - Suggestions: `label`, `insert_text`, `detail` and `replace_range`, not `text`, `value`, `name`, `insert`, `edit`, `replacement`, `annotation`, `description` or `range`. A table around the list has `suggestions`, not `items` or `candidates`.
  - Themes: `fg` and `bg`, not `color`, `foreground` or `background`.
  - Plugin entries: `opts`, not `options`, and the name of the plugin first or in `name`, not in `path` or `source`. A plugin returns `setup`, not `register`.
- **Refuse mistakes in what a plugin gives Mote** ([#50](https://github.com/Prometheus1400/Mote/pull/50)). A key action or picker reply is now checked as a whole, and one with a mistake changes and sends nothing. If you write plugins:
  - Return only `draft`, `submit` and `focus` from a key action or a picker's `on_choose`. With any other field, Mote shows a warning and does nothing.
  - Take an item out of a JSON array with `table.remove`, or set it to `mote.null`. `mote.json.encode` refuses an array with a gap or a named key.
  - `mote.json.decode` refuses integers above 9223372036854775807.
- **Remove the `quiet` preset** ([#56](https://github.com/Prometheus1400/Mote/pull/56)). If `init.lua` sets `preset = "quiet"`, change it to `mote`, `mote-minimal`, `codex`, or `claude-code`. If `quiet` was saved with `/preset`, Mote starts with its native look. Run `/preset` to list the available presets and choose one to save your new selection. You can then switch back with `/preset mote`.

### New

- **Browse MCP servers in a searchable picker** ([#55](https://github.com/Prometheus1400/Mote/pull/55)). Bare `/mcp` opens a picker with one row per server, with servers that need approval, sign-in or attention first. Select a server to see its source and connection target, inspect its tools, or choose an action. [Connect MCP servers](https://prometheus1400.github.io/Mote/configuration.html#connect-mcp-servers).
- **Connect MCP servers in the background** ([#61](https://github.com/Prometheus1400/Mote/pull/61)). The terminal now opens at once instead of waiting for every server to connect or fail. A prompt sent early waits for connecting servers before its first request, and Escape cancels the wait. `/mcp` shows a server as connecting and updates by itself.
- **A compact `mote-minimal` look with folded tool summary lines** ([#54](https://github.com/Prometheus1400/Mote/pull/54), [#67](https://github.com/Prometheus1400/Mote/pull/67)). `mote-minimal` groups consecutive tool calls into one-line summaries under `explored`, `edited` and `ran`, and Ctrl+O shows the detail. Its composer sits on the plain terminal background, and its footer, activity row and widgets are smaller. The Codex and Claude Code looks also align plugin rows with the transcript gutter and carry their selection styles into the ask, queue and dock widgets. [Looks, themes and tools](https://prometheus1400.github.io/Mote/configuration.html#looks-themes-and-tools).
- **Get a custom connection's key from a command** ([#58](https://github.com/Prometheus1400/Mote/pull/58)). A connection in `connections.json` can name `key_command`, which Mote runs before each request to get the key. It uses no shell and keeps nothing. [Keys from a command](https://prometheus1400.github.io/Mote/providers.html#keys-from-a-command).
- **List effort levels for custom connections** ([#63](https://github.com/Prometheus1400/Mote/pull/63)). A model in `connections.json` can list `efforts`, so Shift+Tab, `/effort` and `--effort` work with it. [Effort on your own endpoint](https://prometheus1400.github.io/Mote/providers.html#effort-on-your-own-endpoint).
- **Let plugins show labelled links** ([#60](https://github.com/Prometheus1400/Mote/pull/60)). A span can have a `url`, and Mote writes the OSC 8 hyperlink itself. Span text is still sanitized and URLs are checked.

### Fixed

- **Correct the from-source install command and say which Rust it needs** ([#30](https://github.com/Prometheus1400/Mote/pull/30)). The README, manual, installer and `mote update` now name the `mote` package.
- **Keep both changes when parallel edits touch one file** ([#39](https://github.com/Prometheus1400/Mote/pull/39)). Two edits of one file could both pass the conflict check and the later one dropped the earlier change; `edit` and `write` now share one lock.
- **Keep the session usable when a plugin wakes it without a model** ([#40](https://github.com/Prometheus1400/Mote/pull/40)). With no model connected, `mote.agent.send` left the session busy and refused every prompt; its message now waits for the next turn.
- **Refuse a process command list with a gap instead of crashing** ([#41](https://github.com/Prometheus1400/Mote/pull/41)). A nil in the middle of `mote.process.spawn`'s command list is now an error that says where the gap is.
- **Keep unpublished commits when cleaning plugin checkouts** ([#42](https://github.com/Prometheus1400/Mote/pull/42)). `mote plugins clean` now keeps a checkout whose HEAD, a local branch or the stash has a commit that no remote branch or tag has.
- **Refuse to reload while messages are queued** ([#43](https://github.com/Prometheus1400/Mote/pull/43)). `/reload` now refuses while messages are queued, as `/new` and `/resume` do, and puts the command back in the composer.
- **Refuse to fork while messages are queued** ([#44](https://github.com/Prometheus1400/Mote/pull/44)). `/fork` now refuses before it creates a session.
- **Keep the effort and wait for old plugin processes when entering a session** ([#47](https://github.com/Prometheus1400/Mote/pull/47)). `/new` and `/rewind` wait for the old session's plugin processes to end, and `/reload` keeps an `--effort` value.
- **Deliver plugin messages in the order they were sent** ([#48](https://github.com/Prometheus1400/Mote/pull/48)). Two `mote.agent.send` calls now reach the agent and are saved in the order they were sent.
- **Say that a stopped shell command may have taken effect** ([#49](https://github.com/Prometheus1400/Mote/pull/49)). A command stopped while it ran is now recorded as `unresolved`, with the output so far, and a command that had already exited keeps its exit status and output.
- **Keep local commits when updating or restoring plugins** ([#51](https://github.com/Prometheus1400/Mote/pull/51)). `mote plugins update` and `restore` leave a checkout alone when HEAD is a commit you made without a branch, and say how to put it on one.
- **Keep the model you pick after starting with `--model`** ([#52](https://github.com/Prometheus1400/Mote/pull/52)). A model picked in `/models` now lasts across `/reload`, `/rewind`, `/new` and `/resume`.
- **Send the selected effort with conversation turns** ([#62](https://github.com/Prometheus1400/Mote/pull/62)). The effort chosen with Shift+Tab, `/effort` or `--effort` was shown in the footer but never sent; it now goes with the request.
- **Keep tool rows in order when you steer a turn** ([#65](https://github.com/Prometheus1400/Mote/pull/65)). A steer message or a plugin's message no longer moves the calls made before it or loses their paths and commands.
- **Save plugin notices posted during a turn** ([#66](https://github.com/Prometheus1400/Mote/pull/66)). A `persist = true` notice posted while a turn ran was lost on resume and fork; it is now saved.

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
- **Your own extensions:** commands, tools, keys, views and whole replacements for parts of Mote. [Write an extension](https://github.com/Prometheus1400/Mote/blob/main/docs/book/writing-extensions.md) starts with three lines of Lua.
- **17 plugins** that you choose from, installed from git: looks to switch between, a footer, a todo list, subagents, background processes, web search, Vim editing, a context that folds finished work away, and more. [The list](https://github.com/Prometheus1400/Mote/blob/main/plugins/README.md).

### If you built Mote before this release

- Plugins without a pin now follow releases instead of the newest commit. To keep getting unreleased ones, set `branch = "main"` for that repository in `init.lua` ([#5](https://github.com/Prometheus1400/Mote/pull/5)).
