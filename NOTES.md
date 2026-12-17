# Mote — design notes

A fast, terminal-native coding agent with a minimal core and more extensibility than Pi.

- **Rust core:** Own performance-critical infrastructure; keep policy and optional behavior out of the core.
- **Extension-first architecture:** Implement core agent components as bundled Luau extensions using the same public APIs available to third parties. Defaults must be replaceable without modifying Rust or forking Mote. This serves as a continuous test of the extensibility model.
- **Replaceable subsystems:** Extensions should be able to replace, not just hook into, tools, context management, agent workflows, and session storage (persistence format, backend, indexing, and retrieval).
- **Decoupled TUI:** Keep rendering independent of the agent runtime; expose UI composition and customization to extensions.
- **Native scrollback (Codex-style):** Maintain an inline, mutable live viewport for streaming output, active tools, status, and the composer. As rendered transcript content becomes stable, commit it above the viewport into native terminal scrollback and remove it from the live render tree. Keep the uncommitted tail mutable (e.g. incomplete Markdown tables), retain source for replay/reflow, and avoid repeatedly rendering finalized history. Preserve terminal-emulator and multiplexer scrolling and selection; don't require application-owned scrolling for normal conversation.
- **Performance:** Target startup under 50 ms on modern hardware; keep extension loading, reloads, and streaming rendering fast.

First design priority: define the Rust–Luau boundary and the contracts for replaceable subsystems.
