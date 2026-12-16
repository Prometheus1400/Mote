# Mote — design notes

A fast, terminal-native coding agent with a minimal core and more extensibility than Pi.

- **Rust core:** Own performance-critical infrastructure; keep policy and optional behavior out of the core.
- **Extension-first architecture:** Implement core agent components as bundled Luau extensions using the same public APIs available to third parties. Defaults must be replaceable without modifying Rust or forking Mote. This serves as a continuous test of the extensibility model.
- **Replaceable subsystems:** Extensions should be able to replace, not just hook into, tools, context management, agent workflows, and session storage (persistence format, backend, indexing, and retrieval).
- **Decoupled TUI:** Keep rendering independent of the agent runtime; expose UI composition and customization to extensions.
- **Native scrollback:** Preserve terminal-emulator and multiplexer scrolling and selection.
- **Performance:** Target startup under 50 ms on modern hardware; keep extension loading, reloads, and streaming rendering fast.

First design priority: define the Rust–Luau boundary and the contracts for replaceable subsystems.
