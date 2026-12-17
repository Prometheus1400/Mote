# Mote — design notes

A fast, terminal-native coding agent with a minimal core and more extensibility than Pi.

- **Rust core:** Implement the core agent loop and performance-critical infrastructure in Rust, following Pi's separation of the execution mechanism from customizable behavior. Expose comprehensive lifecycle events and interception/control points for extensions (context, tool execution, steering/follow-ups, continuation, cancellation, and completion).
- **Extension-first architecture:** Implement replaceable agent policies and surrounding components as bundled Luau extensions using the same public APIs available to third parties. Defaults must be replaceable without modifying Rust or forking Mote. This serves as a continuous test of the extensibility model.
- **Replaceable subsystems:** Extensions should be able to replace, not just hook into, tools, context management, agent workflows, and session storage (persistence format, backend, indexing, and retrieval).
- **Decoupled TUI:** Keep rendering independent of the agent runtime; expose UI composition and customization to extensions.
- **Native scrollback (Codex-style):** Maintain an inline, mutable live viewport for streaming output, active tools, status, and the composer. As rendered transcript content becomes stable, commit it above the viewport into native terminal scrollback and remove it from the live render tree. Keep the uncommitted tail mutable (e.g. incomplete Markdown tables), retain source for replay/reflow, and avoid repeatedly rendering finalized history. Preserve terminal-emulator and multiplexer scrolling and selection; don't require application-owned scrolling for normal conversation.
- **Performance:** Target startup under 50 ms on modern hardware; keep extension loading, reloads, and streaming rendering fast.

## Motivation and performance regressions to avoid

Based on observed pain points with Pi:

- **Long-session rendering:** Avoid render work proportional to the total transcript length on routine updates. Render only dirty/live content; finalized history belongs in terminal scrollback. Benchmark spinner ticks and streaming updates against increasing history sizes.
- **Slow startup and extension loading:** Measure startup phases separately (native initialization, extension discovery/loading, first interactive frame). Avoid eager expensive work; support fast reloads and lazy initialization where appropriate.
- **Long-context storage mismatch:** With the billion-token-context plugin and Bili proxy, the mismatch between Pi's transcript storage and the proxy's context representation has caused substantial perceived latency in long sessions. Treat this as motivation to decouple canonical conversation history from model-visible context, expose replaceable storage/context services, and support incremental reads, writes and projections rather than full-history materialization on each turn. Benchmark long-session resume and next-turn preparation with an external context backend. The exact Pi/Bili bottleneck still needs profiling.

First design priority: define the Rust–Luau boundary and the contracts for replaceable subsystems.
