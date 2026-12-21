# Pi: modular agent libraries and extension ergonomics

Status: Reference notes · Snapshot: 2026-12-16

Migrated from the original architecture research. Based on upstream main branches and documentation; no inspected commit hashes were recorded. These findings have not been reverified during the restructure. Pin revisions when extending this research. Mote takeaways below remain proposals.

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

Related questions: [Rust–Luau boundary](../rust-luau-boundary.md), [replaceable services](../replaceable-services.md), [session and context](../session-and-context.md).
