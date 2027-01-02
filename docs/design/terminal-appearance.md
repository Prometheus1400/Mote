# Terminal appearance: presets and themes

Code: [`src/clients/tui/`](../../src/clients/tui), [`plugins/presets/`](../../plugins/presets), [`bundled/themes/`](../../bundled/themes) · [Frontend](frontend.md#views-from-plugins) · [Plugin guide](../../plugins/README.md)

A **preset**, or look, is one Lua file that makes UI calls and returns options for the plugins that draw the rest, such as [`mote.tools`](../../plugins/tools/README.md) and [`mote.line`](../../plugins/line/README.md). Mote's own look is native Rust and needs no preset ([visual language](visual-language.md)). The plugin `mote.ui.presets` ships the `codex`, `claude-code` and `mote-minimal` looks, and `/preset` switches between them and [your own](../../plugins/presets/README.md#make-your-own). You can make the same calls directly in `init.lua`. Use `/theme` to choose among 14 first-party color themes without changing the layout. Load policy is in [decision 0086](../decisions/0086-required-components-and-plugins.md); the [plugin guide](../../plugins/README.md) gives the setup steps.

Moving through `/theme` previews a palette on live surfaces only. Confirming one [rebuilds the transcript](frontend.md#scrollback-and-the-live-area) in the new colors.

## The particle mark

The accent of `default-dark` and `default-light` is the colour of the [particle mark](../../assets/README.md), so the composer prompt, headings and whatever a look draws in `accent` take it. The other palettes keep their own accents, and the mark follows them. A token of its own would have kept the mark green in every palette, but would clash with most of them.

In a terminal the mark is half blocks, whose halves are square, or braille where two rows must do. [`mote.dashboard`](../../plugins/dashboard/README.md) draws it on a new session and [`mote.activity`](../../plugins/activity/README.md) builds it while a turn runs. Both are plugin options, so a look can replace them; `codex` and `claude-code` do. A Mote without those plugins shows no mark.

## The mote-minimal preset

[`mote-minimal`](../../plugins/presets/looks/mote-minimal.lua) uses the native message and thinking styles. Its composer uses
the plain terminal background with a muted prompt and one blank row above and
below the input, and its suggestions and pickers mark the selected row with
`›` instead of the native bar.
The dashboard puts the particle mark, in two rows of braille, beside the name and hints.
The working row turns through `·`, `▪` and `■`, the three sizes of the mark, in the accent colour.
The look passes compact defaults to the dashboard, footer, activity, queue,
dock, to-do and subagent plugins. With `mote.widgets`, the widget stack sits
one blank row below the transcript. The queue drops its heading, and its
messages and hint line up with the tool and working rows. The footer shows
model, effort and thinking visibility, with context from 48 columns. The
activity row keeps the
interrupt hint and elapsed time, and the summary keeps a failure or
interruption status, elapsed time and the cached share of input. Both keep the
default blank row above them: without it the working row, which has the indent
of a running call, reads as one more tool line.

The look supplies a `render` function to `mote.tools`. While collapsed, `render` walks `ctx.calls` in order and groups consecutive `read` calls under `explored` and consecutive `shell` calls under `ran`. Edits, writes and any other call (MCP, Code Mode, described calls, and runs of length one) draw on their own row; edits and writes keep their diff below that row.

A group of two or more calls draws one row with a status mark taken from all its calls (error over running over interrupted over unresolved over success), `explored N files` or `ran N commands` in `text.muted`, and a detail after two spaces: comma-separated paths in `text.primary` for `explored`, and the first command in `text.primary` for `ran`, or, when any command in a `ran` group fails, the first failing command and its error text in `tool.error`.

A single call's row is a native status mark, a muted label (or lowercase-first `verb`, or `$` for a shell) and the argument in `text.primary`. A second phrase follows after two spaces only when the mark is not enough: `+a -r` on a successful edit, `not applied` or `cancelled` when interrupted, or the last non-blank line of `output_tail` (`exit N` or `summary` when there is none) in `tool.error` on failure. When a row is too wide, `fit_row` clips the head around a short detail (`detail_width <= cols / 3`), and splits the row in half between head and detail otherwise.

The edit-script module computes line changes from the recorded before and after text. Tool presentation owns line pairing, clipping and styles.

A successful edit or write follows its row with up to 8 rows of its diff, formatted by `mote.ui.format_diff_rows` with a leading blank column and the default gutters, and `╰ … +N more lines` when the diff is longer; for a write the diff is the added content. Added and removed rows set the background on their line number, sign and text, and pad it to the row's right edge, so the red or green band starts at the line number, runs to the right edge, and leaves the gutter and leading blank plain. Failed, cancelled and running edits and writes show no diff. Unlike the summary lines, the diff rows are drawn only while collapsed.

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

Footer rows are sanitized and clipped without an ellipsis at grapheme boundaries, including graphemes whose text crosses styled spans; the chosen line alignment is preserved.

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

### Links

A span with a `url` is a hyperlink, written as OSC 8:

```lua
{ text = "PR #59", url = "https://example.com/pull/59", token = "markdown.link" }
```

The field is the only way to make one. Mote [removes escape sequences](../../src/sanitize.rs) from all text it draws, because that text can come from a model or a tool, so it writes the escape itself from a URL it has [checked](../../src/clients/tui/link.rs): `http`, `https` or `mailto`, printable ASCII without spaces, at most 2048 bytes. The check keeps a URL from ending the sequence early and keeps a click from reaching `file:` or an application's own scheme. The link stays with its text through the `mote.ui` helpers, wrapping and redraws, and a label that wraps is one link on all its rows.

Mote does not ask whether the terminal supports hyperlinks. One that does not ignores the sequence and shows the text alone. Links in a model's Markdown are still drawn as `label (url)`, so the reader sees where a label the model chose leads.

`markdown.inlineCode` colors backtick spans inside prose; `markdown.code` supplies the code-block base color beneath syntax highlighting. Themes without `markdown.inlineCode` fall back to `markdown.code`. `message.thinking` defaults to the muted color.

`mote.ui.register_transcript({ gap = 1, gutter = 1 })` sets transcript spacing. Rust owns the blank rows between blocks: `gap` rows (0-3) separate a user message, a thinking block, a run of assistant prose, a tool group, a notice (adjacent notices are one block) and an extension row. Live commits, replay and resume share one placement rule in `src/clients/tui/spacing.rs`. Blank rows a hook returns at the start or end of a block are trimmed; tinted rows stay. `gutter` (0-8) indents Rust-drawn prose and notice rows, including the rows a notice hook returns; prose wraps within the columns beside it, and the hook is given that width. Prose is not indented again when the `messages` hook already supplies an assistant prefix. Activity, queue and status rows are not yet covered by the gutter.

The structured composer accepts `gap_above` for unpainted separation after visible transcript or before running activity. It defaults to zero for custom components; the bundled composer has one row. An empty transcript has no leading separator. The cursor is the [terminal's own](frontend.md#scrollback-and-the-live-area), so no look or theme gives it a glyph or a colour. `show_cursor = false` hides it.

The renderer supports terminal-default colors, truecolor, 256 colors, basic ANSI and no color, plus bold, italic, underline and dim. In `/theme`, move the highlight to preview a palette. Escape restores the prior choice. Enter saves the selection in `theme.json` in the application settings directory. Escape never requests a transcript rebuild.

## Startup dashboard

The `mote.ui.register_startup` registration supplies a compact, themed dashboard above the composer in a fresh, empty interactive session. [`mote.dashboard`](../../plugins/dashboard/README.md) registers it, takes items from other plugins, and shows Mote's version, working directory, branch, model and command hints in the way the look wants. Without that plugin there is none. Rust supplies cached local facts and dimensions; rendering does not require model discovery, authentication or network requests.

The dashboard is display-only, not a saved message. It is live while the session has nothing else to show. The first submission or active work writes it to scrollback, once, above what follows, and it is never live again for that session. A [rebuild of the transcript](frontend.md#scrollback-and-the-live-area) draws it again above the history, at the new width and theme and with the current facts. Resumed and forked sessions omit it; a newly created session is eligible. Small panes clip dashboard rows before sacrificing the composer.

Keeping it at the top of the transcript is what other terminal agents do. Removing it at the first message lost because what Mote is running, and where, then went out of sight for good. Pinning it above the composer lost because it would take rows from the conversation for the whole session and sit below the history it heads.

## Replacing one part of the UI

Each `mote.ui.register_*` hook accepts a table or a callback that returns one. The looks register `composer`, `messages` and `picker`, `mote.dashboard` registers `startup`, and `mote.tools` registers `tools`, `tool_group`, `agent_message` and `notice`. When one of those four returns `nil`, the native look draws it. The footer is the `status` hook. The UI bridge runs the callback and handles failures; a private status module parses its result, formats fields and clips footer rows. To show just the model there, set it in `init.lua`:

```lua
mote.ui.register_status(function(ctx)
    return { spans = { { text = ctx.model or "", token = "text.muted" } } }
end)
```

One plugin draws the whole footer. For a footer that several plugins can add to, use [`mote.line`](../../plugins/line/README.md): a plugin exports `line_items`, a look offers options for it with `ui.options`, and your options decide the rows, order and colours. An item with `first = true` comes before the other entries on its side when `*` shows it; naming it in `lines` chooses its place. The looks of the presets plugin do that, and have no footer without it. The hook accepts several rows, is called again when its context changes, and `mote.ui.request_refresh("<status>")` asks for one more call.

To share a look, put those calls in a [plugin’s `setup` function](extension-host.md) and load it like any other plugin. Enable the presets plugin with the `codex` look to fill in untouched surfaces, or leave it out for a complete replacement:

```lua
-- init.lua: codex fills in untouched surfaces, minimal overrides some
return {
    { "Prometheus1400/Mote", plugins = { { "mote.ui.presets", opts = { preset = "codex" } } } },
    { "./presets/minimal.lua" },
}
```

Mote resolves each hook independently. Direct calls in `init.lua` take priority over user plugins, which take priority over Mote's own. The presets are a user plugin here. Within a tier, the last successful registration wins, so list your plugin after them. Failed setup publishes nothing. A broken callback produces a diagnostic and a readable fallback for that surface. Independent widgets, custom tool views and editor replacements keep working.

The `messages` callback receives `role = "thinking"` only when thinking is shown. Return prefix rows to change the label or `nil` for the native **Thinking** label. The native label and body share the same indentation. `codex` uses an italic `• Thinking` heading above a two-column body. `claude-code` uses an italic `⏺ Thinking` heading and its `⎿` result marker before the body. `mote-minimal` keeps the native label. The body renders Markdown with its text and code kept in `message.thinking`; a look does not receive the thinking text through this hook.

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
| `mote-minimal` | `• started dev server` |

- **When:** it runs each time the call is drawn, also for old sessions. Derive the answer from the call alone. It does not run while the model is still writing the arguments. Return `nil` to leave a call to the other hints.
- **Status:** `running`, `success`, `error`, `interrupted` or `unresolved`. Give the verb a form for the first three. For the last two the verb is dropped, because the look says what happened.
- **Body:** it applies while collapsed. Expanded always shows the recorded output, so nothing can be hidden for good.
- **Problems:** an error or an unknown field is reported once, and the call is drawn as if it had no `describe`.
- **Secrets:** what it returns is shown as it is, and so are the arguments of a tool without one.

A look gets the subject as `argument`, the detail as `arguments` in `mote.ui.register_tool_group` and as `summary` in `mote.ui.register_tools`, and the verb as `verb`. A look that ignores `verb` still shows the rest. `mote.ui.register_tool_display(name, { describe = ... })` changes the words of any tool, and works inside `mote.ui.set_look`. It replaces the tool's whole hint, so repeat the `label` if you want to keep it. [Tests of the contract](../../tests/tool_describe.rs), [the words of the tools here, such as the todo plugin's](../../plugins/todo/tests/words.lua).

The `messages` callback receives only `role` (`user`, `assistant`, `message` or `thinking`) and returns prefix lines. The last user prefix supplies the background and padding for the wrapped message. Rust renders the body once, including streamed Markdown. The `tools` callback receives a bounded header description, not the original call or result. Rust checks all returned tool summary and detail rows, but only builds rows within the row and span-text byte limits. Invalid rows are reported before limit errors; limit errors give the full counts. Tool details inherit the header background unless a row or span has its own highlight. Compact summaries skip vertical padding. The footer sees display facts such as the model and queued count, and `draft_epoch` but not the draft or queued messages. The [UI hook fixtures](../../tests/ui_hooks.rs) cover plugin composition, a footer-only override alongside independent views, and recovery after a broken callback.
