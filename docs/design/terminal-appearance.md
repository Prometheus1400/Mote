# Terminal appearance: presets and themes

**Implemented design · 2026-12-23** · [Frontend](frontend.md#what-a-view-returns) · [Phase 8 work orders](../implementation/terminal-appearance.md)

A **preset** is an ordinary Luau plugin that groups UI calls. Mote loads [the default plugin](../../bundled/ui/presets/default/init.luau) automatically. You can make the same calls directly in `init.luau`. Use `/theme` to choose among 14 bundled color themes without changing the layout.

## The default preset

Keep Pi’s compactness and borrow Codex’s distinction between an answer and the work behind it. Give code and assistant prose the most space. Use whitespace and muted labels before adding boxes. Reserve strong colors for meaningful changes, focus and failures. Include words or symbols so color is never the only signal. Use ordinary terminal glyphs, with no Nerd Font requirement.

User messages and the editor share a padded, borderless band. Assistant prose stays on the terminal background, with one blank row before each reply. The preset supplies that space once per message, not once per streaming update. Tool summaries use muted labels and a red failure mark. Inline diffs keep their own addition and removal highlights.

The editor follows the transcript. When a picker closes or a draft shrinks, unused rows belong below the footer. Only content that runs out of room pushes earlier rows into native scrollback.

Visual reference: [Pi](https://github.com/earendil-works/pi), installed `@earendil-works/pi-coding-agent` 1.10.0, inspected 2026-12-22 (package revision unavailable). The layout follows a user-provided screenshot of Pi with Catppuccin Mocha. I also checked `dist/modes/interactive/theme/dark.json` and `components/{user-message,assistant-message,tool-execution}.js` under the same interactive directory. Mote expresses those choices in Luau rather than adding Pi’s widgets or importing its renderer.

```text
 Add support for configurable retry limits.


  I'll check how retries are currently handled.

 ▸ Read src/agent_loop.rs                           183 lines
 ▸ Read src/contracts.rs                              92 lines
 ▸ Edit src/agent_loop.rs                              +8 −2

    142   let retry = RetryPolicy {
    143 −     max_attempts: 3,
    143 +     max_attempts: config.max_attempts,
    144   };

 ▸ Shell cargo test --lib                             1.2s
    484 passed

  Retry limits are now configurable through RetryPolicy.
  The existing default remains three attempts.

 ▏ Write a message…

  ~/Projects/Mote  main                  12% context · OpenCode Go
```

During a turn, keep the draft visible. Show what is running and how long it has taken. When space runs out, drop secondary metadata before clipping the active input line.

```text
 ▸ Read src/frontend/core.rs
 ▸ Read src/frontend/render.rs
 ▸ Shell cargo test --locked                         3.2s

  ⠹ Working · step 3

 ▏ Write a message…

  main                         deepseek-v4.1-flash · 18% context
```

Review these states in a real terminal before settling the spacing, symbols and information density. Keep native scrollback selectable. Preview a palette on live surfaces only; [Phase 9](../implementation/terminal-reflow.md) will also recolor retained output when the user confirms a change.

## UI hooks choose presentation. Themes choose colors and attributes.

| Surface | UI hooks decide | Theme decides |
| --- | --- | --- |
| Composer | Borders, padding, prompt marker | Border, prompt and placeholder colors |
| Messages | Labels, spacing, emphasis placement | User and assistant text treatment |
| Tools | Grouping, summary and detail level | Running, success and failure colors |
| Markdown | Heading treatment, indentation, code layout | Heading, link, code and syntax colors |
| Diffs | Line numbers, gutter, context | Added and removed foregrounds and backgrounds |
| Status and pickers | Visible fields, order, shortcuts | Muted text, accent, focus and selection |

```mermaid
flowchart TD
    A[Session events and UI state] --> B[Structured presentation data]
    B --> C[Luau UI hooks from plugins or init.luau]
    C --> D[Components and styled lines]
    D --> E[Rust terminal renderer]
    F[Selected theme] --> E
    E --> G[Native scrollback]
    E --> H[Live region and history viewer]
```

Rust owns terminal lifecycle and writes, input routing, cursor position, measurement, wrapping, clipping, layout primitives, Markdown parsing, syntax highlighting, color resolution and caching. Luau chooses content, composition, spacing, symbols and semantic roles. Pass whole components or lines across the boundary, not a callback per character, syntax token or cell.

Build on [styled lines](../decisions/0021-components-and-styled-lines.md), [cached live views](../decisions/0048-reuse-live-views.md) and [declarative views](../decisions/0049-declarative-extension-views.md). A preset does not take ownership of a widget’s state, an editor’s key bindings, tool execution or the model’s copy of a result.

### Streaming and syntax

Rust tracks [stable blocks](../decisions/0047-streaming-markdown.md) and passes Markdown to `pulldown-cmark` as events, without generating HTML. A code fence can commit complete lines while it is still open. `syntect` carries parser state across those lines and maps scopes to theme tokens. Its bundled syntax set loads on the first language lookup. Unknown languages stay readable as plain code. Tree-sitter would support arbitrary edits, but would require shipping grammars and highlight queries per language. A streamed reply mainly appends text, so line state is enough.

The Rust implementation adapts parts of [Codex’s TUI](https://github.com/openai/codex/tree/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src): word and URL wrapping, table and fence detection, streaming highlights and diff gutters. Mote keeps the output as semantic spans so the same rows can use different palettes. Source comments identify the adaptations; the [license](../../third_party/codex/LICENSE) and [notice](../../third_party/codex/NOTICE) accompany them.

## Configuring a look

Set a palette in `init.luau`. A choice saved through `/theme` takes precedence over the palette named here.

```lua
-- init.luau
mote.theme("catppuccin-mocha")
```

`/theme` starts on `default-dark` unless the user selects another palette. The other built-in choices are `default-light`, `terminal` (the terminal’s own ANSI palette) and these families:

| Family | Names in `/theme` |
| --- | --- |
| Catppuccin | `catppuccin-latte`, `catppuccin-frappe`, `catppuccin-macchiato`, `catppuccin-mocha` |
| Tokyo Night | `tokyo-night`, `tokyo-night-storm`, `tokyo-night-moon`, `tokyo-night-day` |
| Rosé Pine | `rose-pine-main`, `rose-pine-moon`, `rose-pine-dawn` |

Users can inherit any theme and override just the colors they care about.

```lua
mote.register_theme("personal", {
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
mote.theme("personal")
```

### Initial semantic tokens

Extensions can use the same tokens as bundled components. For example, a successful read could return the spans `("✓ ", success)`, `("Read ", tool.name)`, `("src/main.rs", tool.argument)` and `("  142 lines", text.muted)` without knowing the palette.

```text
text.primary   text.secondary   text.muted
accent         success          warning           error
composer.border    composer.prompt    composer.placeholder
message.user       message.assistant  message.userBackground
tool.pendingBackground    tool.successBackground    tool.errorBackground
tool.name          tool.argument      tool.running    tool.success    tool.error
diff.added         diff.removed       diff.addedBackground    diff.removedBackground
markdown.heading   markdown.link      markdown.code
syntax.keyword     syntax.string      syntax.comment   syntax.function   syntax.type
```

The renderer supports terminal-default colors, truecolor, 256 colors, basic ANSI and no color, plus bold, italic, underline and dim. In `/theme`, move the highlight to preview a palette. Escape restores the prior choice. Enter saves the selection in `theme.json` in the application settings directory. Escape never requests a transcript rebuild.

## Replacing one part of the UI

Each `mote.ui` hook accepts a table or a callback that returns one. The default plugin supplies `composer`, `messages`, `tools`, `status`, `picker` and `markdown`. To show just the model in the footer, override `status` in `init.luau`:

```lua
mote.ui.status(function(ctx)
    return { spans = { { text = ctx.model or "", token = "text.muted" } } }
end)
```

To share a look, put those calls in a [plugin’s `setup` function](extension-host.md) and load it like any other plugin. Keep the default enabled to fill in untouched surfaces, or disable it for a complete replacement:

```lua
-- init.luau
return {
    { "bundled.preset.default", enabled = false },
    { "./presets/minimal.luau" },
}
```

Mote resolves each hook independently. Direct calls in `init.luau` take priority over user plugins, which take priority over bundled plugins. Within a tier, the last successful registration wins. Failed setup publishes nothing. A broken callback produces a diagnostic and a readable fallback for that surface. Independent widgets, custom tool views and editor replacements keep working.

The `composer` callback can set `background` to a theme token and `padding` to a table with `left`, `right`, `top` and `bottom` cell counts. Set `border = false` and `prompt = ""` for a band without rules or a prompt marker.

The `messages` callback receives only `role` (`user` or `assistant`) and returns prefix lines. The last user prefix supplies the background and padding for the wrapped message. Rust renders the body once, including streamed Markdown. The `tools` callback receives a bounded header description, not the original call or result. Tool details inherit the header background unless a row or span has its own highlight. Compact summaries skip vertical padding. The footer sees display facts such as the model and queued count, not the draft or queued messages. The [UI hook fixtures](../../tests/ui_hooks.rs) cover plugin composition, a footer-only override alongside independent views, and recovery after a broken callback.
