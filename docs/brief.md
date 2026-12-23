# Mote project brief

Status: Working project direction · Updated: 2026-12-23

Mote is a fast, terminal-native coding agent with a minimal core and more extensibility than Pi. Modularity serves Mote first. Judge each boundary by how it helps users and extension authors change the agent’s behavior. Supporting the agent loop as a standalone library for other applications is optional.

The [engineering specification](engineering-spec.md) brings the component contracts together. The [proposed Rust stack and upstream source map](design/source-map.md) separate tested candidates from accepted design decisions.

## Reference strategy

Use [Codex](research/references/codex.md) as the primary reference for TUI architecture, streaming/native-scrollback rendering, frontend–runtime separation, and reusable Rust infrastructure. Reuse or adapt its Rust code where the implementation and dependency scope fit Mote.

Bili is a reference for an alternative long-context strategy. Mote may eventually implement a similar strategy of its own. Compatibility with Bili is outside the project requirements.

Use [Pi](research/references/pi.md) as the starting point for modular agent libraries, extensibility, and plugin/extension architecture: lifecycle events, hooks, registration, and the extension-authoring experience.

Mote combines those foundations with a Rust core and Luau extensions, extending subsystem replaceability where needed, especially context management and session storage. Start from the relevant upstream design and explain departures against Mote's requirements. This strategy guides investigation; specific interfaces, imports, and dependencies still need evaluation.

## Goals and constraints

- **Rust core:** Keep the agent loop and performance-critical infrastructure native. Separate execution mechanism from customizable behavior, with lifecycle events and interception/control points for context, tools, steering, follow-ups, continuation, cancellation, and completion.
- **Extension-first behavior.** Bundled Luau extensions use the public APIs available to third parties. The [five native tools](decisions/0070-native-tool-defaults.md) are individually replaceable through those same contracts. Users can replace defaults without rebuilding Rust.
- **Extension communication.** Extensions in the [same session](decisions/0028-session-local-communication.md) can [publish and subscribe to custom events and export named functions](decisions/0027-extension-communication.md). A status widget can receive a [queued notification](decisions/0029-queued-custom-events.md) about a mode change once the Vim extension yields or returns. Work Dock can [discover activity providers](decisions/0030-host-managed-provider-discovery.md) through the host and ask each for current rows.
- **Composer extensibility.** Extensions can implement [Vim motions over a shared draft](decisions/0026-composer-editing-behavior.md) and independently [hook into autocomplete](research/composer.md#autocomplete-hooks). One [replaceable extension](decisions/0031-autocomplete-ranking.md) orders the suggestions.
- **Extension conflicts.** Detect when multiple extensions compete for the same exclusive role and warn the user. Name the role and the extensions involved.
- **Replaceable subsystems:** Support replacement of tools, context management, agent workflows, and session storage, including persistence format, backend, indexing, and retrieval. [Replacement context managers](decisions/0043-bundled-context-summaries.md) can use independent storage or entirely different strategies without running bundled compaction first.
- **[Full tool access](decisions/0063-full-tool-access.md).** Run available tools without built-in permission prompts. Extensions can opt into blocking or confirmation through tool checks.
- **Built-in Code Mode.** Run direct tool calls sequentially. Let the model [request parallel work explicitly](decisions/0009-code-mode-and-sequential-calls.md) inside a Code Mode call.
- **MCP client.** The [native Rust client](decisions/0033-native-mcp-client.md) supplies server tools through the ordinary tool system. Extensions can check calls and customize presentation.
- **Model providers.** Support [API keys and subscription sign-in](decisions/0065-provider-authentication.md). Use a [dedicated OpenAI Responses adapter](decisions/0066-openai-responses-adapter.md) and a shared Rust crate for other providers. Switching among supported providers should be straightforward. Adding or replacing adapters through extensions is a nice-to-have.
- **Independent frontend:** Decouple rendering from the runtime and expose UI composition and customization to extensions.
- **Native scrollback.** Keep streaming output, active tools, status and the composer live. [Rebuild retained output](decisions/0081-rebuildable-terminal-output.md) on resize, plugin reload or theme confirmation without changing conversation history. Use a [separate transcript viewer](decisions/0019-immutable-scrollback-and-transcript-viewer.md) for search, navigation and expanded details.
- **Performance:** Target startup under 50 ms on modern hardware, with fast extension loading, reload, and streaming rendering. This is a target, not a measured result; hardware and the exact measurement boundary still need definition.

## Motivation and regressions to avoid

These are reported pain points with Pi, not measurements collected in this repo.

**Long-session rendering:** Routine updates should not require render work proportional to total transcript length. Finalized history should leave the live render tree. Compare spinner ticks and streaming updates across increasing history sizes.

**Startup and extension loading:** Measure native initialization, extension discovery/loading, and first interactive frame separately. Investigate lazy initialization and fast reloads.

**Long sessions.** Kaleb observed substantial latency using Pi with the billion-token-context plugin and Bili proxy. The cause is unverified. Measure how much history Mote reads and processes on resume and before the next model request. A strategy that already has the context it needs should be able to process only what changed.

## Current design priority

The [readiness review](research/implementation-readiness.md) recommends validating the contracts together in a [scripted README turn](implementation/first-turn.md). The [implementation plan](implementation-plan.md) shows how the orchestrator can divide work among coding workers.

## Follow-up validation

[Unit and integration tests never call a real LLM](decisions/0080-offline-model-tests.md). Use scripted models and offline provider fixtures throughout.

1. A Rust–Luau prototype demonstrates async calls, streaming, cancellation, and resource cleanup during reload.
2. A fake-model loop swaps context policy, tools, and storage using public extension contracts without rebuilding Rust; the same behavior runs headlessly and through a terminal client.
3. An inline-rendering prototype measures startup and routine update cost as history grows, and exercises resize, scrolling, and selection in terminals and multiplexers.

The [experiment backlog](../experiments/README.md) preserves candidate validation work to select after the high-level architecture identifies specific uncertainties. Full provider coverage, a production crate layout, and a remote-client implementation are outside this initial validation scope.
