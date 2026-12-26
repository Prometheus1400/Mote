# Phase 8 · Terminal design, presets and themes

**Complete · 2026-12-22 · Fresh copies and long histories missed the startup target** · [Delivery order](../implementation-plan.md#8-terminal-design-presets-and-themes) · [Visual direction, mockups and Lua 5.4 API](../design/terminal-appearance.md)

Ship a compact default look as bundled Lua 5.4 (since [0086](../decisions/0086-required-components-and-plugins.md) the quiet preset is opt-in and the default look is native), with independently selectable color themes. A user must be able to replace a footer, change the whole preset or switch palettes without touching session behavior. Preserve native scrollback and the [frontend contracts](../design/frontend.md).

## Starting point and order

At `6ea45ab`, `src/frontend/render.rs`, `core.rs` and `writer.rs` pass plain strings through most of the pipeline. `views.rs` already tracks a theme identifier for cache invalidation. `bundled/ui/status.luau` (now `plugins/ui/status/init.lua`, see [0086](../decisions/0086-required-components-and-plugins.md)) supplies the working indicator and queue through ordinary widgets. Extend these paths rather than building another UI framework.

Follow the [orchestration and offline test rules](../implementation-plan.md#who-does-what). Start the visual fixtures in 8A and use them at each review. Freeze the styled-line contract before 8B and 8C, then review the theme and UI hook interfaces together before parallel surface work. Give shared integration files such as `core.rs`, `loop.rs` and `src/extensions/host.rs` one editor at a time. The 8A owner integrates the finished surfaces in 8H.

```mermaid
flowchart TD
    A[8A Styled rendering and fixtures] --> B[8B Themes]
    A --> C[8C Public UI hooks and bundled default]
    B --> D[8D Composer, status and pickers]
    C --> D
    B --> E[8E Markdown and syntax]
    C --> E
    B --> F[8F Tools and diffs]
    C --> F
    C --> G[8G Input and terminal behavior]
    D --> H[8H Visual review and performance]
    E --> H
    F --> H
    G --> H
```

### 8A · Styled rendering foundation

Own the shared types, `src/frontend/{render,writer,core}.rs` integration and `tests/terminal_appearance.rs`. Introduce lines of spans with semantic roles, text attributes and backgrounds. Supply alignment, padding, separators and simple borders. Use the same primitives for committed content, live frames and the viewer. Keep plain strings valid for existing extensions and preserve plain-text trace assertions alongside styled-cell snapshots.

**Gate:** Wrap, clip and resize multi-span text containing combining marks, wide characters and emoji. Check cursor and pointer geometry, style boundaries, background fill and terminal control characters. No extension or model text can issue raw terminal commands. A spinner tick must not revisit committed history.

### 8B · Theme engine

Own theme resolution, first-party palettes under `bundled/themes/` (formerly `bundled/ui/themes/`, see [0086](../decisions/0086-required-components-and-plugins.md)) and `/theme` through the shared command registry. Implement the [semantic tokens and terminal fallbacks](../design/terminal-appearance.md#initial-semantic-tokens), named themes, inheritance and partial overrides. Reuse the picker and user preference mechanisms where appropriate. Define selection precedence, malformed-theme diagnostics and fallback behavior before exposing the API.

Bundle the 14 [theme choices](../design/terminal-appearance.md#configuring-a-look), including Catppuccin, Tokyo Night and Rosé Pine, through the public Lua 5.4 API. Record source revisions, palette adaptations and licenses.

**Gate:** Preview, cancel, confirm and restart with each bundled theme. Keep the highlighted choice visible in short terminals. Test overrides, missing parents, cycles, terminal colors and no color. Switch during a turn without changing the draft, focus, session or committed lines. Invalidate only affected live output.

### 8C · Public UI hooks and default preset

Own presentation registration in the Lua 5.4 host, `src/frontend/views.rs`, bundled asset loading and the quiet preset under `plugins/presets/quiet/` (formerly `bundled/ui/presets/default/`, see [0086](../decisions/0086-required-components-and-plugins.md)). Make the preset an ordinary plugin that calls `mote.ui` hooks. Give callbacks structured, read-only presentation data and let them return components and styled lines. Support per-surface overrides in plugins and `init.lua`, with a readable fallback if rendering fails. Reuse the existing status widgets. Keep parsing, layout, input and terminal writes in Rust.

**Gate:** Run the default, a footer-only override and a substantially different test preset through the same public API. Render each with two different themes. Verify independent widgets, editor replacements, custom tool views, reload and error recovery. Check the embedded default outside the source tree.

### 8D · Composer, status and model picker

Own `src/frontend/{composer,picker,ui}.rs` and the corresponding quiet preset modules under `plugins/presets/quiet/`. Review the [idle and working sketches](../design/terminal-appearance.md#the-quiet-preset) in a terminal. Give the composer clear boundaries, an empty state, bounded multiline growth, paste presentation and autocomplete. Distinguish idle, working and interrupted states. Keep the active cursor line visible.

Show directory, branch, provider, model, context usage, elapsed work and queued input when known and space permits. Do not invent usage or run Git on each frame. Group models by provider and account, highlight search matches, distinguish highlighted, active, default and unavailable rows, and show relevant keys.

**Gate:** Edit a multiline draft, paste wide text, open and dismiss both pickers, resize and interrupt. Verify draft, cursor and selection survive. Keep the highlighted model stable across refresh and preserve masked login input.

### 8E · Streaming Markdown and syntax highlighting

Own Markdown and syntax rendering behind the 8A interface. Evaluate `pulldown-cmark`, `syntect` and Tree-sitter-based options for incremental work, startup cost and release assets before selecting dependencies. Cover headings, bold, italics, inline and fenced code, ordered and unordered lists, quotes, links, tables and horizontal rules. Map syntax classes to semantic tokens. Unknown languages remain readable as plain code.

**Gate:** Split streams inside Markdown delimiters, tables and fences. Resize, cancel and retry while a block is unfinished. Follow the [stable-block rule](../decisions/0047-streaming-markdown.md): commit stable output once, keep the unfinished suffix live and avoid parsing the whole reply per chunk. Compare streaming with completed output and check highlighting across themes.

### 8F · Tool calls, diffs and nested activity

Own tool presentation helpers and the default preset’s tool summaries. Use recorded data only. Preserve call identity through grouped, nested and interrupted work. Support compact summaries, detailed views and extension-provided renderers.

| Tool | Show by default when available |
| --- | --- |
| `read` | Path, range and line count |
| `edit` | Path, addition/removal counts and a highlighted inline diff with gutter |
| `write` | Path and concise change summary |
| `shell` | Command, duration, exit status and bounded output |
| Code Mode | Execution summary and nested calls |
| MCP | Server, tool name and concise result |

**Gate:** Exercise running, completed, failed and interrupted calls. Mark truncation explicitly and expose full recorded details in the history viewer. Check nested groups during resize and resume. Changing a renderer must not change dispatch, model-visible results or persisted history.

### 8G · Keyboard and terminal behavior

Own `src/frontend/input.rs`, help registration in `src/commands.rs` and interaction fixtures. Generate `/help` from registered commands and actions. Show focus and contextual shortcuts. Apply [input precedence](../design/frontend.md#input-precedence) consistently to Escape, interrupt, pickers, autocomplete and viewer navigation.

**Gate:** Check keyboard-only use, pointer targets, native selection and scrolling, narrow layouts, resize, interruption and terminal restoration on exit. Exercise Rex, another conventional terminal and tmux. Record versions and mark unavailable environments untested.

### 8H · Visual review, integration and performance

Finish the offline fixture viewer and styled-cell snapshots started in 8A. Provide a repeatable interactive preview with scripted events, a manual clock and fixed widths and heights. Use no real accounts, providers, shell side effects or model calls. Review actual terminal output as well as snapshots before accepting the default appearance.

Cover idle, multiline drafts, streaming, a Markdown document, successful edits, failed shell commands, nested execution, long histories, both pickers, compaction and interruption. Compare narrow, ordinary and wide terminals in each bundled theme. Check colorless output too.

**Checks** from the repository root:

```sh
cargo fmt --check
cargo check --locked --all-targets
cargo test --locked --test ui terminal_appearance::
cargo test --locked --test ui terminal_controls::
cargo test --locked --test agent release_contracts::
cargo test --locked --test ui spinner_trace:: -- --nocapture
cargo test --locked
cargo build --release --locked
```

Repeat the [Phase 6 rendering measurements](extensions-and-release.md#exit-evidence) and [Phase 7 provider startup probe](provider-management.md#exit-evidence). Compare 10 and 10,000 entries. Record committed writes, unrelated view callbacks and streaming work, plus time to first prompt and first echoed key. Report first launches separately from repeats against the 50 ms target. Phase 7 missed it on fresh copies. Record hardware, terminal, build, plugins, commands and test counts, including any skipped checks.

To step through the 13 scripted states in a terminal, run:

```sh
MOTE_APPEARANCE_PAUSE=1 cargo test --locked --test ui -- --ignored --exact terminal_appearance::preview::interactive_appearance_preview --nocapture
```

The preview uses `default-dark` at 80×24. The automated matrix also checks narrow and wide layouts, all 14 themes and truecolor, 256-color, basic ANSI and colorless output.

## Exit evidence

Formatting and the locked all-target check passed. With outbound networking blocked, `cargo test --locked` reported **780 passes, zero failures and two ignored tests**. The separate targets passed: 11 appearance checks, 27 terminal controls, seven release contracts and one spinner trace. The two opt-in tests are the interactive preview and the provider PTY fixture, run separately below.

### Visual review

The [fixture viewer](../../tests/terminal_appearance/preview.rs) exercised 13 states at 44×18, 80×24 and 120×30 across 14 themes and four color modes. Three styled-cell snapshots pin representative frames. Reviewing the 80×24 preview exposed clipped viewer controls and repeated shell output. The controls now wrap, and the shell header uses only the recorded exit status beside the command.

In Rex 1.0.2-preview.1, I checked `/help`, saved `rose-pine-main` and inspected the VT output of a scripted echo. The user row had a full-width background. The assistant rendered bold text and inline code without a background. In WezTerm 20240203-110809-5046fc22, I saved `tokyo-night-day` and checked clean exit. The [tmux 3.8a probe](../../experiments/03-inline-terminal-rendering/appearance_probe.py) verified draft preservation through resize, theme preview and cancellation, all ten history markers exactly once, and terminal mode restoration. Automated tests cover pointer hit targets. I did not verify dragging a native text selection with a mouse.

Only the default **preset** ships. Palettes and presentation callbacks use the public Lua 5.4 API. The footer shows the known context window, not a guessed percentage. The session does not track current occupancy, and recorded shell results do not include duration. Neither display adds fields to history.

### Rendering work

`cargo test --locked --test ui spinner_trace:: -- --nocapture` held a scripted reply after catch-up. Three clock ticks drew 24 live lines at each size, up from [12 in Phase 6](extensions-and-release.md#exit-evidence). The unrelated widget stayed at one callback. The taller composer costs more live output but the cost per tick did not grow with history.

| Records | Live writes | Committed writes | Committed lines |
| ---: | ---: | ---: | ---: |
| 10 | 17 → 20 | 11 → 11 | 23 → 23 |
| 10,000 | 173 → 176 | 10,001 → 10,001 | 20,003 → 20,003 |

`cargo test --locked --test ui markdown_stream:: -- --nocapture` compared streamed output with a single render. For 1,000 paragraphs delivered one per update (52,999 source bytes), the parser processed 52,000 bytes as committed blocks and 52,000 as live text. No update reparsed more than 52 live bytes. With byte-sized updates to a 205-byte document, the live parser processed 7,131 bytes, versus 203 committed bytes. The cost of previewing an unfinished block depends on how often it changes.

### Release startup

Apple M3, macOS 27.2.1 arm64, Rex, `xterm-256color`, 100×30 PTY without tmux, Rust 1.97.0-nightly (`d7f14d3d8`), Python 3.15.3. The [release probe](../../experiments/03-inline-terminal-rendering/release_probe.py) copied `mote` (SHA-256 prefix `3cbda50730dd`) outside the checkout once. It resumed alternating user and assistant entries with bundled plugins and a disk widget. Both the working widget and the deliberately broken plugin smoke cases passed. Times in milliseconds start at spawn, not after history loading.

| Records | Editable prompt, in launch order | First key echoed, in launch order |
| ---: | --- | --- |
| 10 | 267.9, 19.9, 18.2, 17.5, 17.9 | 268.6, 20.3, 18.6, 17.9, 18.3 |
| 10,000 | 54.2, 51.9, 53.0, 51.7, 52.8 | 54.6, 52.4, 53.4, 52.1, 53.2 |

Only the first short run used a fresh binary copy. Short repeats met the 50 ms target. Every long run missed it. The median long-history prompt was 52.8 ms, versus 50.5 ms in [Phase 6](extensions-and-release.md#exit-evidence). Five runs do not isolate the cause.

The [provider probe](../../experiments/03-inline-terminal-rendering/provider_probe.py) used the release fixture (`f245d9e4f7c8`), bundled plugins, ten history entries and synthetic accounts and discovery. Each cell shows **first launch of a fresh copy / median of four repeats**, in milliseconds from spawn. As in [Phase 7](provider-management.md#exit-evidence), every fresh copy missed 50 ms and every repeat met it, even with discovery held indefinitely. No live account or model was used.

| Route and catalog cache | Prompt | First key echoed |
| --- | ---: | ---: |
| Scripted, empty | 282.0 / 18.20 | 282.8 / 18.60 |
| Scripted, populated | 239.7 / 17.75 | 240.2 / 18.15 |
| ChatGPT, empty | 220.9 / 16.50 | 221.4 / 16.90 |
| ChatGPT, populated | 237.3 / 17.55 | 238.0 / 17.95 |
| Go, empty | 226.9 / 17.90 | 227.4 / 18.30 |
| Go, populated | 239.4 / 18.15 | 240.0 / 18.55 |
| ChatGPT, discovery held | 239.1 / 17.50 | 239.7 / 17.90 |

```sh
export CARGO_INCREMENTAL=0 CARGO_NET_OFFLINE=true
cargo test --release --locked --test bench --no-run
d=experiments/03-inline-terminal-rendering
p='(version 1)(allow default)(deny network-outbound)'
sandbox-exec -p "$p" python3 -B "$d/release_probe.py" --smoke target/release/mote
sandbox-exec -p "$p" python3 -B "$d/release_probe.py" target/release/mote
sandbox-exec -p "$p" python3 -B "$d/provider_probe.py" --runs 5 --timeout 30
sandbox-exec -p "${p}(allow network-outbound (remote unix-socket))" python3 -B "$d/appearance_probe.py" --binary target/release/mote
```

## Outside this phase

No general Lua 5.4 layout engine, CSS dialect, theme marketplace, animation system, image rendering, arbitrary escape sequences, full-screen replacement for native scrollback or separate editor implementation.
