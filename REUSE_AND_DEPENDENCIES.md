# Reuse and dependency shortlist

Research snapshot: 2026-12-16. See [architecture references](ARCHITECTURE_REFERENCES.md) and [design principles](NOTES.md). These are candidates, not installed dependencies or verified standalone builds.

## Reuse upstream Codex code where it reduces work

The [Codex repository license](https://github.com/openai/codex/blob/main/LICENSE) is Apache-2.0. When importing source, retain its applicable licenses and copyright/attribution notices, mark modified files, and include applicable NOTICE material on redistribution. Some files have additional upstream notices (e.g. Ratatui-derived custom_terminal.rs is also derived from MIT-licensed source). Pin source to a specific upstream revision, record provenance and modifications, and retain tests. No UI design cloning is required to reuse rendering internals.

The following classifications are based on inspection of upstream main source and Cargo manifests. Workspace inheritance, target-specific dependencies, patched upstream dependencies, test helpers, and build flags still need to be resolved before importing.

### Best initial imports — limited production dependency coupling

| Upstream module | Production dependencies / rationale |
| --- | --- |
| [terminal-detection](https://github.com/openai/codex/tree/main/codex-rs/terminal-detection) | supports-color, tracing. Environment-based terminal/multiplexer detection; useful for inline mode and compatibility. |
| [ansi-escape](https://github.com/openai/codex/tree/main/codex-rs/ansi-escape) | ansi-to-tui, ratatui, tracing. Decode ANSI output into styled terminal text. |
| [file-search](https://github.com/openai/codex/tree/main/codex-rs/file-search) | ignore, nucleo, crossbeam-channel, Tokio, Serde, etc. Existing asynchronous fuzzy path search. Use the library, not its binary. |
| [utils/pty](https://github.com/openai/codex/tree/main/codex-rs/utils/pty) | portable-pty, Tokio, Unix/Windows support crates; pipe/PTY spawning, process groups and I/O. Retain cancellation and descriptor handling tests. |
| [utils/head-tail-buffer](https://github.com/openai/codex/tree/main/codex-rs/utils/head-tail-buffer) | No production dependencies; bounded output retaining prefix and suffix. |
| [utils/stream-parser](https://github.com/openai/codex/tree/main/codex-rs/utils/stream-parser) | No production dependencies; select generic incremental UTF-8/text parsing, not Codex-specific markup semantics. |
| [utils/fuzzy-match](https://github.com/openai/codex/tree/main/codex-rs/utils/fuzzy-match) | nucleo; candidate for command/model palettes. |

### High-value extraction/adaptation

- [tui/src/insert_history.rs](https://github.com/openai/codex/blob/main/codex-rs/tui/src/insert_history.rs) and [custom_terminal.rs](https://github.com/openai/codex/blob/main/codex-rs/tui/src/custom_terminal.rs): scrollback control, viewport updates and escape sequence edge cases. Start with upstream Ratatui's inline viewport and insert_before API first; extract additional code only where compatibility tests expose deficiencies.
- [tui/src/streaming/controller.rs](https://github.com/openai/codex/blob/main/codex-rs/tui/src/streaming/controller.rs), [markdown_render.rs](https://github.com/openai/codex/blob/main/codex-rs/tui/src/markdown_render.rs), wrapping/width/reflow code: stable history vs mutable tail, incomplete table holdback, source-backed reflow, syntax highlighting. Preserve algorithms and tests while defining Mote's own styling and component API.
- [tui/src/bottom_pane/textarea.rs](https://github.com/openai/codex/blob/main/codex-rs/tui/src/bottom_pane/textarea.rs): composer editing, cursor, Unicode graphemes, wrapping, paste, selection and atomic placeholders. Separate from Codex keymaps and widgets if reused; compare a small editor implementation first.
- [apply-patch](https://github.com/openai/codex/tree/main/codex-rs/apply-patch): extract parser/applicator and tests; the current full crate depends on exec-server, shell-command, path crates, tree-sitter and tree-sitter-bash. Expose as a native primitive callable by a bundled Luau tool.
- [utils/output-truncation](https://github.com/openai/codex/tree/main/codex-rs/utils/output-truncation) and [shell-command](https://github.com/openai/codex/tree/main/codex-rs/shell-command): strip Codex-specific protocol dependencies, separate output limiting and shell parsing from tool-specific policies.
- [git-utils](https://github.com/openai/codex/tree/main/codex-rs/git-utils): reference for diffs/workspace discovery, but its filesystem/protocol/PTY coupling means selective extraction; use git CLI or gix initially.

### Reference only unless a concrete capability warrants more

- codex-core, codex-tui (whole crate), app-server: large dependency graphs and product-specific behavior. Mote should own its agent loop and frontend API.
- codex-api/client/login: useful for official OpenAI API streaming, retry, auth and model handling patterns, but tightly coupled to Codex protocol/client. Keep a Mote-specific provider contract; validate supported authentication flows rather than assuming subscription entitlement is transferable.
- thread-store/rollout/state: use as contract references for history append, metadata, pagination and replay, not as Mote's storage model. Implement the default store as Luau over native I/O primitives.
- exec-server/sandboxing: cross-platform execution and sandboxing deserve serious study, but the full crates depend on numerous other internal crates. Avoid importing all of them just to run a shell command. Treat actual sandbox guarantees as separate work; do not infer them from a Luau VM sandbox or a PTY.
- Upstream Codex currently pins a fork of Crossterm and enables some unstable Ratatui features in its TUI. Check exact APIs and upstream compatibility when porting rather than wholesale copying patched dependencies.

## Proposed Rust dependencies

Start minimal. Add optional capabilities as their owning extensions require them, not as a blanket dependency set.

| Area | Candidate crates | Priority |
| --- | --- | --- |
| Embedded Luau | [mlua](https://docs.rs/mlua/latest/mlua/) with luau, async, serde features; evaluate vendored build and send only as needed | Essential |
| Async and streams | [tokio](https://docs.rs/tokio/latest/tokio/), tokio-util (CancellationToken), futures-util | Essential |
| TUI | [ratatui](https://docs.rs/ratatui/latest/ratatui/), crossterm, unicode-width, unicode-segmentation; textwrap if needed | Essential |
| Serialization / schemas | serde, serde_json, schemars, uuid | Essential (schemas as needed) |
| Diagnostics / CLI | clap, thiserror, anyhow, tracing, tracing-subscriber, directories or dirs | Essential |
| LLM providers | [genai (rust-genai)](https://docs.rs/genai/latest/genai/) behind Mote provider interface | Prototype |
| HTTP / custom providers | reqwest with rustls and streaming; eventsource-stream or equivalent SSE parser; tokio-tungstenite only for WebSocket providers | As needed |
| Markdown | [pulldown-cmark](https://docs.rs/pulldown-cmark/latest/pulldown_cmark/), ansi-to-tui; syntect + two-face for syntax highlighting (defer loading large syntax data) | Early |
| Execution / search | tokio::process, [portable-pty](https://docs.rs/portable-pty/latest/portable_pty/), [ignore](https://docs.rs/ignore/latest/ignore/), [nucleo](https://docs.rs/nucleo/latest/nucleo/), rg subprocess or grep crates | Early |
| Files and diffs | similar / diffy, tempfile, globset, git CLI or [gix](https://docs.rs/gix/latest/gix/) | Early / optional |
| Session backend | native atomic/append file I/O for JSONL; [rusqlite](https://docs.rs/rusqlite/latest/rusqlite/) or sqlx for optional SQLite backend; isolate blocking rusqlite work | Early / optional |
| MCP | [rmcp](https://github.com/modelcontextprotocol/rust-sdk), official Rust SDK | Optional extension |
| Credentials / configuration | keyring, toml, notify (watch/debounce), arboard (clipboard) | As needed |
| Testing & measurement | insta, proptest, wiremock, tempfile, assert_cmd, criterion or divan; hyperfine for whole-process startup | Dev only |

### Luau boundary

- mlua embeds Luau directly and supports native Rust functions, async functions driven by an executor, Rust/Luau typed conversion and VM sandbox controls. Use a dedicated owner task/thread or a LocalSet initially; do not enable Send merely because Tokio is multi-threaded.
- [Lune](https://github.com/lune-org/lune) is a useful standalone Luau runtime reference for host libraries, scheduler and script ergonomics. Inspect reusable code/library boundaries rather than pulling the entire runtime into Mote.
- Publish Mote API declaration files for [luau-lsp](https://github.com/JohnnyMorganz/luau-lsp) so extensions have completion and static checking. Keep typed userdata/table boundaries where beneficial; do not serialize every in-process call through JSON.
- Provide async fs/process/http/model/terminal primitives with explicit capabilities. Default extensions use the same public bindings as user extensions. Consider memory/interrupt limits and resource cleanup on reload.

### Model providers

- rust-genai supports multiple model APIs and streaming responses; its adapter dispatcher is statically implemented. It is a useful first candidate for provider transport, but **not** the public Mote provider registry.
- Keep Mote's own normalized stream events and provider-specific metadata (reasoning signatures, usage, tool call IDs, cache controls). Let Luau register new providers using native HTTP/stream primitives without rebuilding Rust.
- Prototype actual tool-call deltas, cancellation, reasoning replay, model switches and auth with OpenAI and Anthropic before selecting the library. A lightweight raw HTTP adapter may be preferable for features missing from genai. Do not use a complete agent framework just to get provider adapters.

## First practical implementation

1. Build the minimal native executable with mlua, Tokio, Ratatui/Crossterm, Serde and basic logging.
2. Prototype inline viewport plus stable history insertion using upstream Ratatui; run compatibility tests in Rex, tmux, SSH and common terminals. Import Codex's low-level fixes as needed.
3. Implement a Rust-native agent loop with a fake streaming model. Expose lifecycle and interception hooks; demonstrate replacing context policy, tools and session storage without rebuilding Rust.
4. Add one real provider through genai or raw HTTP, then read/write/exec/search primitives; only import additional Codex modules at this point.
5. Benchmark cold startup, extension initialization/reload, long-session rendering, subprocess cancellation and memory; features not required for an initial interactive frame should be lazily initialized.

No benchmark or standalone build has been run during this research. Selection, versions and exact extraction boundary are subject to prototypes.
