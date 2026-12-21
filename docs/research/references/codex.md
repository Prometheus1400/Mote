# Codex: native runtime and frontend architecture

Status: Reference notes · Snapshot: 2026-12-16

Migrated from the original architecture research. Based on upstream main branches and documentation; no inspected commit hashes were recorded. These findings have not been reverified during the restructure. Pin revisions when extending this research. Mote takeaways below remain proposals.

[Source repository](https://github.com/openai/codex) · [App Server architecture](https://openai.com/index/unlocking-the-codex-harness/)

| Component | What to study |
| --- | --- |
| [core/session/turn.rs](https://github.com/openai/codex/blob/main/codex-rs/core/src/session/turn.rs) | Rust agent loop: build model input, stream response, execute tools, update state, continue or stop. Session and thread managers own execution lifecycle. |
| [app-server](https://github.com/openai/codex/tree/main/codex-rs/app-server) / [app-server-client](https://github.com/openai/codex/blob/main/codex-rs/app-server-client/README.md) | Request/response/notification protocol separates clients from the agent. TUI and headless exec use the in-process client with typed channels; external transports use JSON-RPC. The same logical contract supports local and remote UIs. |
| [thread-store](https://github.com/openai/codex/blob/main/codex-rs/thread-store/README.md) | `ThreadStore` trait, local and memory implementations, `LiveThread` managing persistence. Local storage uses JSONL history plus SQLite metadata when available. History appends and metadata updates are separate operations. |
| [TUI runtime](https://github.com/openai/codex/blob/main/codex-rs/tui/src/tui.rs) / [streaming controller](https://github.com/openai/codex/blob/main/codex-rs/tui/src/streaming/controller.rs) | Ratatui/Crossterm, inline viewport with terminal history insertion, stable streaming Markdown prefix versus mutable tail, queued commits. |
| [transcript reflow](https://github.com/openai/codex/blob/main/codex-rs/tui/src/transcript_reflow.rs) / [Markdown renderer](https://github.com/openai/codex/blob/main/codex-rs/tui/src/markdown_render.rs) | Source-backed history enables reflow after resize; using native scrollback requires handling late Markdown definitions, tables and other changes to previously displayed text. |
| [tool registry](https://github.com/openai/codex/blob/main/codex-rs/core/src/tools/registry.rs) / [tool plan](https://github.com/openai/codex/blob/main/codex-rs/core/src/tools/spec_plan.rs) | Tool definitions, dispatch, policy and lifecycle. Native extension contributors coexist with core tools and MCP. |
| [plugin architecture](https://developers.openai.com/plugins/concepts/plugins) | User-installable skills, lifecycle hooks, and MCP integrations. Distinguish external plugins from the internal Rust extension interfaces. |

**Takeaway:** Adopt the separation between runtime, persistence, and frontend. Prefer typed in-process events; support a serialized transport at process boundaries without requiring a server subprocess for local use. Study Codex's scrollback/streaming algorithms rather than copying its UI or entire harness.

Related questions: [terminal rendering](../terminal-rendering.md), [session and context](../session-and-context.md), [replaceable services](../replaceable-services.md).
