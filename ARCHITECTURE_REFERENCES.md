# Architecture references: Codex and Pi

Research snapshot: 2026-12-16. Based on upstream main branches and documentation, not pinned release checkouts. Findings are references; the Mote recommendations below are proposals, not settled implementation decisions.

## Codex — native runtime and frontend architecture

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

## Pi — modular agent libraries and extension ergonomics

[Source repository (formerly badlogic/pi-mono)](https://github.com/earendil-works/pi) · [How Pi works](https://docs.pi.dev/latest/how-pi-works)

| Component | What to study |
| --- | --- |
| [packages/ai](https://github.com/earendil-works/pi/blob/main/packages/ai/README.md) | Provider-neutral model/message/tool types, streaming, auth, model-specific options, usage accounting, custom providers. |
| [packages/agent](https://github.com/earendil-works/pi/blob/main/packages/agent/README.md) / [agent-loop.ts](https://github.com/earendil-works/pi/blob/main/packages/agent/src/agent-loop.ts) | Model/tool loop independent of CLI. Lifecycle events, streaming, context transformation, conversion from internal messages to model messages, steering and follow-up queues. |
| [AgentSession](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/src/core/agent-session.ts) | Higher-level lifecycle integrating the loop, persistence, compaction, retries, resources, model settings and extensions. Shared by interactive, print and RPC modes. [SDK](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/sdk.md) embeds the agent. |
| [Extensions](https://docs.pi.dev/latest/extensions) | In-process TypeScript modules with event interception, tool/command/provider registration, prompt/context customization, compaction replacement and custom UI. Reload and session lifecycle are important contracts. |
| [Session format](https://docs.pi.dev/latest/session-format) / [SessionManager](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/src/core/session-manager.ts) | Default CLI sessions use JSONL entries linked by ID and parent ID, supporting branches and forks. The extension context exposes read-only session access and customization; the documented CLI still centers on SessionManager rather than a general user-registered storage backend. |
| [packages/tui](https://github.com/earendil-works/pi/blob/main/packages/tui/README.md) | Component interface, differential line/row updates, synchronized terminal output; shared TUI interface with main-screen and alternate-screen renderers. |
| [packages/durable](https://github.com/earendil-works/pi/blob/main/packages/durable/README.md) | Separate experimental durable harness: transactional state, restart recovery, task/conversation abstractions, and memory, JSONL, SQLite, IndexedDB and cloud-backed implementations. Study separately from the standard CLI SessionManager; do not assume the experimental architecture is the default. |

**Takeaway:** Pi's key strengths are provider portability, small composable libraries, programmable lifecycle events and easy extension authoring. Mote should match these ergonomics while making subsystem implementations replaceable, not merely interceptable.

## Proposed synthesis for Mote

```text
  TUI / headless client / optional remote client
                    |
          typed commands + events
                    |
       Rust host: native agent loop, async runtime,
       Luau VM, terminal I/O and capability enforcement
                    |
          public extension contracts
                    |
       Bundled Luau defaults (user-replaceable)
         context policy | tools | workflows
         session store | commands | UI composition
```

- **One API for everyone:** Replaceable built-in agent policies and components are bundled Luau extensions, with no private behavioral API. Native Rust primitives may implement expensive operations; the same operations are exposed to replacements.
- **Native agent loop:** Rust owns the agent state machine, streaming, scheduling, cancellation, and dispatch. Like Pi's agent core, it exposes lifecycle events, interception, context transformations, steering/follow-up queues and continuation controls to extensions; the loop itself is not a bundled Luau extension.
- **Explicit services and hooks:** Register implementations of service contracts (e.g. SessionStore, ContextPolicy, ModelProvider, UI renderer/composition). Use events for observation and middleware, not as a substitute for replacement. Define deterministic selection, ordering and lifecycle.
- **Storage independence:** A session's identity and transcript must not depend on a filename. Define append/read/list/query/fork/flush semantics independently of format; keep logical events, context projection, and index storage distinct. Early implementations could be JSONL and in-memory, with SQLite as a replacement test.
- **Frontend independence:** Shared event model and cancellation semantics; an inline native-scrollback renderer as default. Keep stable rendered history separate from the mutable streaming tail; retain source for reflow. Coalesce updates and invalidate only affected components.
- **Performance and safety:** Benchmark cold start to first interactive frame, reload, long-session memory and per-frame work. Batch native/script crossings; don't hold host locks while awaiting extension callbacks. Expose explicit permissions for filesystem/process/network access, rather than assuming Luau alone provides a security boundary.
- **Prove extensibility:** Run a fake-model tool loop; swap storage backends and context/compaction policies without Rust changes; run identical behavior headlessly and through the TUI; verify reload unloads old subscriptions/resources.

## Next investigation

1. Trace Codex's streaming commit/reflow path and Pi's renderer invalidation in detail.
2. Compare Pi's conventional session manager, experimental durable storage and Codex's ThreadStore contracts for the smallest useful Mote session API.
3. Prototype the Luau boundary (async calls, streaming, cancellation and typed service registration) before committing to a specific crate layout or full architecture.
