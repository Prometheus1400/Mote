# Terminal appearance: presets and themes

Code: [`src/frontend/`](../../src/frontend), [`plugins/presets/`](../../plugins/presets), [`bundled/themes/`](../../bundled/themes) · [Frontend](frontend.md#views-from-plugins) · [Plugin guide](../../plugins/README.md)

A **preset**, or look, is one Lua file that makes UI calls and returns options for the plugins that draw the rest, such as [`mote.tools`](../../plugins/tools/README.md) and [`mote.line`](../../plugins/line/README.md). Mote's own look is native Rust and needs no preset ([visual language](visual-language.md)). The plugin `mote.ui.presets` ships four more, and `/preset` switches between them and [your own](../../plugins/presets/README.md#make-your-own). You can make the same calls directly in `init.lua`. Use `/theme` to choose among 14 first-party color themes without changing the layout. Load policy is in [decision 0086](../decisions/0086-required-components-and-plugins.md); the [plugin guide](../../plugins/README.md) gives the setup steps.

## The quiet preset

This is the design of [`quiet`](../../plugins/presets/looks/quiet.lua), a look of `mote.ui.presets`. Its tool calls are the `summary` layout of [`mote.tools`](../../plugins/tools/README.md).

Keep Pi’s compactness and borrow Codex’s distinction between an answer and the work behind it. Give code and assistant prose the most space. Use whitespace and muted labels before adding boxes. Reserve strong colors for meaningful changes, focus and failures. Include words or symbols so color is never the only signal. Tool icons use Nerd Font glyphs. Keep the tool names readable even if the terminal lacks those glyphs.

In Mote's own look and `quiet`, user messages and the editor share a padded, borderless band. In `codex` the marker of both is at the left edge of that band. `claude-code` draws a message as one shaded row and the editor between two rules. A switch redraws the messages already sent. Assistant prose stays on the terminal background, with one blank row before each reply. The preset supplies that space once per message, not once per streaming update. Tool summaries use muted labels and a red failure mark. Inline diffs keep their own addition and removal highlights.

The editor follows the transcript. When a picker closes or a draft shrinks, unused rows belong below the footer. Only content that runs out of room pushes earlier rows into native scrollback.

Visual reference: [Pi](https://github.com/earendil-works/pi), installed `@earendil-works/pi-coding-agent` 1.10.0, inspected 2026-12-22 (package revision unavailable). The layout follows a user-provided screenshot of Pi with Catppuccin Mocha. I also checked `dist/modes/interactive/theme/dark.json` and `components/{user-message,assistant-message,tool-execution}.js` under the same interactive directory. Mote expresses those choices in Lua 5.4 rather than adding Pi’s widgets or importing its renderer.

The tool layout follows the user's local Pi `quiet-transcript` extension, not stock Pi. Reference: `draw.ts`, `summary.ts`, `output.ts` and `diff-blocks.ts`, inspected 2026-12-23 (revision unavailable). The preset groups routine work by kind, labels `SKILL.md` reads by skill, and hides successful `todo` calls. Commands and Code Mode join the reads around them, so a run between two replies or edits is one row. It has counts, failures and the time taken, but no file names or commands: those are in the activity row while a call runs, and in the expanded transcript. When the row does not fit, each kind gets its own. Edits, writes and failures stay visible. The expanded transcript shows the recorded inputs and results, including calls left out of the summary.

```text
 Add support for configurable retry limits.


  I'll check how retries are currently handled.

 ▸ 󰈙 read 2 ·  shell · 0.4s

 󰏫 edit  src/agent_loop.rs  +1 -1
 │ 142   let retry = RetryPolicy {
 │ 143 -     max_attempts: 3,
 │ 143 +     max_attempts: config.max_attempts,
 ╰ 144   };

 ▸  shell · 1.2s

  Retry limits are now configurable through RetryPolicy.
  The existing default remains three attempts.

 Write a message…

  ~/Projects/Mote  main                  12% context · OpenCode Go
```

During a turn, keep the draft visible. Show what is running and how long it has taken: the turn first, then the call with its own time and how many wait behind it. The last call stays until the next reply, so the row does not flicker between steps. When space runs out, drop secondary metadata before clipping the active input line.

```text
 ▸ 󰈙 read 2 ·  shell 2 · 2 running

 ⠹ 12s · 1.2K out ·  cargo test --locked · 3s · +1

 Write a message…

  main                         deepseek-v4.1-flash · 18% context
```

Moving through `/theme` previews a palette on live surfaces only. Confirming one [rebuilds the transcript](frontend.md#scrollback-and-the-live-area) in the new colors.

## The mote-minimal preset

[`mote-minimal`](../../plugins/presets/looks/mote-minimal.lua) is Mote's native look with folded tool calls. It registers no composer, message, thinking or picker hook, so those surfaces and their spacing stay native, and returns only a `render` function to `mote.tools`. While collapsed, `render` walks `ctx.calls` in order and groups consecutive runs of one category: `read` as `explored`, `edit` and `write` as `edited`, and `shell` as `ran`. Any other call (MCP, Code Mode, described calls, and runs of length one) draws on its own row.

A group of two or more calls draws one row with a status mark taken from all its calls (error over running over interrupted over unresolved over success), `explored N files`, `edited N files` or `ran N commands` in `text.muted`, and a detail after two spaces: comma-separated paths in `text.primary` for `explored`, summed `+a -r` in `text.muted` for `edited`, and the first command in `text.primary` for `ran`, or, when any command in a `ran` group fails, the first failing command and its error text in `tool.error`.

A single call's row is a native status mark, a muted label (or lowercase-first `verb`, or `$` for a shell) and the argument in `text.primary`. A second phrase follows after two spaces only when the mark is not enough: `+a -r` on a successful edit, `not applied` or `cancelled` when interrupted, or the last non-blank line of `output_tail` (`exit N` or `summary` when there is none) in `tool.error` on failure. When a row is too wide, `fit_row` clips the head around a short detail (`detail_width <= cols / 3`), and splits the row in half between head and detail otherwise.

When `ctx.expanded` is true, `render` returns the `default` rows it was handed. Because `mote-minimal` leaves `mote.tools` on `layout = "native"`, those rows are `nil` and Mote draws native detail (or the user's `mote.tools` layout if they chose a non-native one). Ctrl+O therefore needs no extra key handler: the existing expand/collapse toggle switches between the summary lines and native detail, and finished output still moves to native scrollback.

## UI hooks choose presentation. Themes choose colors and attributes.

| Surface | UI hooks decide | Theme decides |
| --- | --- | --- |
| Composer | Borders, padding, prompt marker | Border, prompt and placeholder colors |
| Messages | Labels, spacing, emphasis placement | User, assistant and thinking text treatment |
| Tools | Grouping, summary and detail level | Running, success and failure colors |
| Markdown | Heading treatment, indentation, code layout | Heading, link, code and syntax colors |
| Diffs | Line numbers, gutter, context | Added and removed foregrounds and backgrounds |
| Status and pickers | Visible fields, order, shortcuts | Muted text, accent, focus and selection |

```mermaid
flowchart TD
    A[Session events and UI state] --> B[Structured presentation data]
    B --> C[Lua 5.4 UI hooks from plugins or init.lua]
    C --> D[Components and styled lines]
    D --> E[Rust terminal renderer]
    F[Selected theme] --> E
    E --> G[Native scrollback]
    E --> H[Live region and transcript replay]
```

Rust owns terminal lifecycle and writes, input routing, cursor position, measurement, wrapping, clipping, layout primitives, Markdown parsing, syntax highlighting, color resolution and caching. Lua 5.4 chooses content, composition, spacing, symbols and semantic roles. Pass whole components or lines across the boundary, not a callback per character, syntax token or cell.

Build on [styled lines](../decisions/0021-components-and-styled-lines.md), [cached live views](../decisions/0048-reuse-live-views.md) and [declarative views](../decisions/0049-declarative-extension-views.md). A preset does not take ownership of a widget’s state, an editor’s key bindings, tool execution or the model’s copy of a result.

### Streaming and syntax

Rust tracks [stable blocks](../decisions/0047-streaming-markdown.md) and passes Markdown to `pulldown-cmark` as events, without generating HTML. A code fence can commit complete lines while it is still open. `syntect` carries parser state across those lines and maps scopes to theme tokens. Its bundled syntax set loads on the first language lookup. Unknown languages stay readable as plain code. Tree-sitter would support arbitrary edits, but would require shipping grammars and highlight queries per language. A streamed reply mainly appends text, so line state is enough.

The Rust implementation adapts parts of [Codex’s TUI](https://github.com/openai/codex/tree/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src): word and URL wrapping, table and fence detection, streaming highlights and diff gutters. Mote keeps the output as semantic spans so the same rows can use different palettes. Source comments identify the adaptations; the [license](../../third_party/codex/LICENSE) and [notice](../../third_party/codex/NOTICE) accompany them.

## Detailed tool rendering

**Implemented · 2026-12-24.** Tools and UI extensions can render the body of a recorded tool in the expanded transcript (Ctrl+O) without replacing its execution handler. The compact transcript uses the `mote.ui.register_tool_group` registration; `mote.ui.register_tools` supplies individual tool headers.

A tool plugin registers its default body alongside its execution handler:

```lua
mote.tools.register_detail("inspect", function(ctx)
    return { "Inspection result", ctx.result and ctx.result.content or "No recorded result" }
end)
```

A preset or user configuration can override one tool's detailed body:

```lua
mote.ui.register_tool_detail("inspect", function(ctx)
    return { { spans = { { text = ctx.result and ctx.result.content or "", token = "text.primary" } } } }
end)
```

Callbacks receive the available width, call identity, status, complete recorded arguments, parsed input, result content and compact child identities. They return the usual UI lines or components; `nil` defers. Children carry only retained identities and statuses, not reconstructed output. See [the public Lua types](../../types/mote.lua) for the context fields.

```mermaid
flowchart LR
    A[Recorded tool] --> B[Explicit UI override]
    B -->|defer or failure| C[Selected tool owner's default]
    C -->|defer or failure| D[Rust fallback]
    B --> E[Validated body]
    C --> E
    D --> E
    E --> F[Rust wrapping and layout]
```

An unselected tool implementation cannot supply the selected implementation's default renderer. For native or MCP tools without a selected Lua implementation, renderer-only registrations use the normal first-party, plugin and user priority. Rust retains header decoration, layout, child identity rows and fallback rendering; callbacks never rerun tools. `mote.ui.detail_diff_rows(rows, width)` returns wrapped styled diff lines for detailed bodies, so Lua does not need to implement diff gutters or wrapping.

### Expansion controls

**Ctrl+O** and **F2** switch tools between collapsed and expanded in the transcript ([decision 0088](../decisions/0088-in-place-expansion.md)). A plugin that registers the global action `toggle-expanded` replaces those keys. There is no separate viewer, and single calls cannot be expanded on their own.

**Ctrl+T** toggles [readable thinking](frontend.md#streaming-replies) separately. Rebind it with the global action `toggle-thinking`. The status hook gets `ctx.thinking_visible`. When it is true, [`mote.line`](../../plugins/line/README.md) shows `thinking visible` beside model effort, even before the provider sends any thinking. The tool hooks keep the same `ctx.expanded` flag.

## Configuring a look

Set a palette in `init.lua`. A choice saved through `/theme` takes precedence over the palette named here.

```lua
-- init.lua
mote.ui.set_theme("catppuccin-mocha")
```

`/theme` starts on `default-dark` unless the user selects another palette. The other built-in choices are `default-light`, `terminal` (the terminal’s own ANSI palette) and these families:

| Family | Names in `/theme` |
| --- | --- |
| Catppuccin | `catppuccin-latte`, `catppuccin-frappe`, `catppuccin-macchiato`, `catppuccin-mocha` |
| Tokyo Night | `tokyo-night`, `tokyo-night-storm`, `tokyo-night-moon`, `tokyo-night-day` |
| Rosé Pine | `rose-pine-main`, `rose-pine-moon`, `rose-pine-dawn` |

Users can inherit any theme and override just the colors they care about.

```lua
mote.ui.register_theme("personal", {
    extends = "default-dark",
    colors = {
        accent = "#89b4fa",
        success = "#a6e3a1",
        warning = "#f9e2af",
        error = "#f38ba8",
        ["composer.border"] = "#45475a",
        ["markdown.heading"] = "#cba6f7",
    },
})
mote.ui.set_theme("personal")
```

### Initial semantic tokens

Extensions can use the same tokens as bundled components. For example, a successful read could return the spans `("✓ ", success)`, `("Read ", tool.name)`, `("src/main.rs", tool.argument)` and `("  142 lines", text.muted)` without knowing the palette.

```text
text.primary   text.secondary   text.muted
accent         success          warning           error
composer.border    composer.prompt    composer.placeholder
message.user       message.assistant  message.thinking  message.userBackground
tool.pendingBackground    tool.successBackground    tool.errorBackground
tool.name          tool.argument      tool.running    tool.success    tool.error
tool.read          tool.shell         tool.edit       tool.write      tool.codemode
diff.addedEmphasis diff.removedEmphasis
diff.added         diff.removed       diff.addedBackground    diff.removedBackground
markdown.heading   markdown.link      markdown.code   markdown.inlineCode
syntax.keyword     syntax.string      syntax.comment   syntax.function   syntax.type
```

`markdown.inlineCode` colors backtick spans inside prose; `markdown.code` supplies the code-block base color beneath syntax highlighting. Themes without `markdown.inlineCode` fall back to `markdown.code`. `message.thinking` defaults to the muted color.

`mote.ui.register_transcript({ gap = 1, gutter = 1 })` sets transcript spacing. Rust owns the blank rows between blocks: `gap` rows (0-3) separate a user message, a thinking block, a run of assistant prose, a tool group, a notice (adjacent notices are one block) and an extension row. Live commits, replay and resume share one placement rule in `src/frontend/spacing.rs`. Blank rows a hook returns at the start or end of a block are trimmed; tinted rows stay. `gutter` (0-8) indents Rust-drawn prose and notice rows. Prose is not indented again when the `messages` hook already supplies an assistant prefix. Activity, queue and status rows are not yet covered by the gutter.

The structured composer accepts `gap_above` for unpainted separation after visible transcript or before running activity. It defaults to zero for custom components; the bundled composer has one row. An empty transcript has no leading separator. The cursor is the [terminal's own](frontend.md#scrollback-and-the-live-area), so no look or theme gives it a glyph or a colour. `show_cursor = false` hides it.

The renderer supports terminal-default colors, truecolor, 256 colors, basic ANSI and no color, plus bold, italic, underline and dim. In `/theme`, move the highlight to preview a palette. Escape restores the prior choice. Enter saves the selection in `theme.json` in the application settings directory. Escape never requests a transcript rebuild.

## Startup dashboard

The `mote.ui.register_startup` registration supplies a compact, themed dashboard above the composer in a fresh, empty interactive session. [`mote.dashboard`](../../plugins/dashboard/README.md) registers it, takes items from other plugins, and shows Mote's version, working directory, branch, model and command hints in the way the look wants. Without that plugin there is none. Rust supplies cached local facts and dimensions; rendering does not require model discovery, authentication or network requests.

The dashboard is display-only, not a saved message. First submission or active work dismisses it for that session. Resize, reload and overflow reattachment do not restore it. Resumed and forked sessions omit it; a newly created session is eligible. Small panes clip dashboard rows before sacrificing the composer.

The lifecycle follows Codex's ephemeral empty-state policy, rather than its persistent session-header history cell. Inspected source: `openai/codex` revision `16dc7ef1e1e334790a685683969d64c4190d66e7`, [`app/empty_state_animation/policy.rs`](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/app/empty_state_animation/policy.rs) and [`app/chatwidget/empty_state_policy.rs`](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/app/chatwidget/empty_state_policy.rs), read-only inspection on 2026-12-23. Pi 1.10.0's installed `dist/modes/interactive/interactive-mode.js` uses a retained header with version/help; Mote borrows its compact presentation but not the persistent-header lifecycle.

## Replacing one part of the UI

Each `mote.ui.register_*` hook accepts a table or a callback that returns one. The looks register `composer`, `messages` and `picker`, `mote.dashboard` registers `startup`, and `mote.tools` registers `tools`, `tool_group`, `agent_message` and `notice`. When one of those four returns `nil`, the native look draws it. The footer is the `status` hook. To show just the model there, set it in `init.lua`:

```lua
mote.ui.register_status(function(ctx)
    return { spans = { { text = ctx.model or "", token = "text.muted" } } }
end)
```

One plugin draws the whole footer. For a footer that several plugins can add to, use [`mote.line`](../../plugins/line/README.md): a plugin exports `line_items`, a look offers options for it with `ui.options`, and your options decide the rows, order and colours. The looks of the presets plugin do that, and have no footer without it. The hook accepts several rows, is called again when its context changes, and `mote.ui.request_refresh("<status>")` asks for one more call.

To share a look, put those calls in a [plugin’s `setup` function](extension-host.md) and load it like any other plugin. Enable the presets plugin with the `quiet` look to fill in untouched surfaces, or leave it out for a complete replacement:

```lua
-- init.lua: quiet fills in untouched surfaces, minimal overrides some
return {
    { "Prometheus1400/Mote", plugins = { { "mote.ui.presets", opts = { preset = "quiet" } } } },
    { "./presets/minimal.lua" },
}
```

Mote resolves each hook independently. Direct calls in `init.lua` take priority over user plugins, which take priority over Mote's own. The presets are a user plugin here. Within a tier, the last successful registration wins, so list your plugin after them. Failed setup publishes nothing. A broken callback produces a diagnostic and a readable fallback for that surface. Independent widgets, custom tool views and editor replacements keep working.

The `messages` callback receives `role = "thinking"` only when thinking is shown. Return prefix rows to change the label or `nil` for the native **Thinking** label. The native label and body share the same indentation. `quiet`, `codex` and `claude-code` supply their own prefixes: `quiet` omits the heading and uses its one-column prose indent; `codex` uses an italic `• Thinking` heading above a two-column body; `claude-code` uses an italic `⏺ Thinking` heading and its `⎿` result marker before the body. `mote-minimal` keeps the native label. The body renders Markdown with its text and code kept in `message.thinking`; a look does not receive the thinking text through this hook.

The `composer` callback can set `background` to a theme token and `padding` to a table with `left`, `right`, `top` and `bottom` cell counts. Set `border = false` and `prompt = ""` for a band without rules or a prompt marker.

Suggestions are rows of the composer: a marker, the label, and the details in one column. `menu_rows` limits them, `menu_selected` and `menu_unselected` are the markers (an empty one takes no room), and the tokens `menu_selected_label` and `menu_selected_detail` colour the selected row. `menu_below = true` puts them under the composer, outside its border and background, as `codex` and `claude-code` do. `menu_sources = true` names the plugin or command that offers each one. These are settings and not a callback, so that typing never waits for Lua. Lists such as `/model` have the same choices in `register_picker`: `markers.selected` and the token `selected`.

For a compact transcript, the `mote.ui.register_tool_group` callback receives the available `width` in columns and an ordered `calls` array. Use `mote.ui.display_width(text)` to measure a label before deciding whether to split a row. Each call includes its header fields, tool kind, bounded display text, child counts and, where applicable, highlighted command, code or diff spans. `changed` identifies the edited part of a paired line. `elapsed_ms` is available only when this terminal observed both the start and end of the call. Replay does not invent timings. The callback returns styled lines. Registering with `mote.ui.register_tools` disables the bundled group layout; registering with `mote.ui.register_tool_group` lets you control the entire summary instead.

### Tools that describe their calls

A tool can say what one call does. Every look then draws that in its own style, so a look never has to know the tool, and a tool never has to know the look:

```lua
mote.tools.register({ name = "deploy", handler = run, display = {
    label = "deploy",
    describe = function(call)   -- { name, args, status, output }
        return {
            verb = call.status == "running" and "Deploying" or "Deployed",
            subject = call.args.app,
            detail = "to " .. call.args.region,
            body = false,       -- or shorter text; leave it out for the output
        }
    end,
} })
```

| Look | Draws |
| --- | --- |
| Native | `• deployed shop · to eu-west` |
| `codex` | `• Deployed shop (to eu-west)` |
| `claude-code` | `⏺ Deploy(shop)` with `⎿  Deployed shop (to eu-west)` below |
| `quiet` | `deployed shop · to eu-west`; several calls become a count under the label |
| `mote-minimal` | `• started dev server` |

- **When:** it runs each time the call is drawn, also for old sessions. Derive the answer from the call alone. It does not run while the model is still writing the arguments. Return `nil` to leave a call to the other hints.
- **Status:** `running`, `success`, `error`, `interrupted` or `unresolved`. Give the verb a form for the first three. For the last two the verb is dropped, because the look says what happened.
- **Body:** it applies while collapsed. Expanded always shows the recorded output, so nothing can be hidden for good.
- **Problems:** an error or an unknown field is reported once, and the call is drawn as if it had no `describe`.
- **Secrets:** what it returns is shown as it is. Arguments are masked by name only for tools without one.

A look gets the subject as `argument`, the detail as `arguments` in `mote.ui.register_tool_group` and as `summary` in `mote.ui.register_tools`, and the verb as `verb`. A look that ignores `verb` still shows the rest. `mote.ui.register_tool_display(name, { describe = ... })` changes the words of any tool, and works inside `mote.ui.set_look`. It replaces the tool's whole hint, so repeat the `label` if you want to keep it. [Tests of the contract](../../tests/tool_describe.rs), [the words of the tools here, such as the todo plugin's](../../plugins/todo/tests/words.lua).

The `messages` callback receives only `role` (`user`, `assistant`, `message` or `thinking`) and returns prefix lines. The last user prefix supplies the background and padding for the wrapped message. Rust renders the body once, including streamed Markdown. The `tools` callback receives a bounded header description, not the original call or result. Tool details inherit the header background unless a row or span has its own highlight. Compact summaries skip vertical padding. The footer sees display facts such as the model and queued count, not the draft or queued messages. The [UI hook fixtures](../../tests/ui_hooks.rs) cover plugin composition, a footer-only override alongside independent views, and recovery after a broken callback.
