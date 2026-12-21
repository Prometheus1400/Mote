# Mote implementation plan

**2026-12-21 · First milestone agreed · Proposed work breakdown · Implementation has not started**

[Engineering specification](engineering-spec.md) · [Readiness review](research/implementation-readiness.md) · [Start with task 1A](implementation/first-turn.md#dispatch-order)

**Astra 6.3 orchestrates. DeepSeek V4.1 Flash 1214 high subagents write the code.** This pairing governs development of Mote. Users choose their own providers in the finished agent.

## Detailed implementation plans

| Phase and worker instructions | What changes | Offline integration target |
| --- | --- | --- |
| 1 · [First turn](implementation/first-turn.md) and [Rust interfaces](implementation/first-turn-contracts.md) | Headless session, loop, file tools, scripted requests | `readme_turn` |
| 2 · [Extensions and storage](implementation/extensions-and-storage.md) | Luau setup, context policies, JSONL, resume and fork | `extensions_storage` |
| 3 · [Terminal and controls](implementation/terminal-and-controls.md) | CLI, commands, cancellation, scrollback and recovery | `terminal_controls` |
| 4 · [Providers and shell](implementation/providers-and-shell.md) | OpenAI adapter, both connection types, write and shell | `provider_tools` |
| 5 · [Code Mode and MCP](implementation/code-mode-and-mcp.md) | JavaScript, child calls and a native MCP client | `nested_tools` |
| 6 · [Extensions and release](implementation/extensions-and-release.md) | Composer, widgets, second provider and packaging | `release_contracts` |

The six plans contain 29 worker assignments. Each row links to the proposed files, interfaces and failure tests. Once a target exists, run `cargo test --locked --test <target>` from the repository root. Keep the first README scenario passing as each phase lands.

## Who does what

**Astra 6.3** owns architecture, task boundaries, shared interfaces and acceptance criteria. It reviews patches and independently runs the combined checks. Bring changes to accepted product behavior back to Kaleb.

**DeepSeek V4.1 Flash 1214 high** workers handle scaffolding, feature code, tests, integration and fixes. Use the 1214 revision with reasoning effort set to `high`. Give each worker one bounded task with its file list, dependencies, example and test command.

## Test boundary

[Unit and integration tests must never call a real LLM](decisions/0080-offline-model-tests.md). This includes local inference, retries, direct extension requests, compaction and provider-specific tests. Use in-memory scripts for turns and a [fixture transport](implementation/providers-and-shell.md#offline-test-boundary) for adapter tests. An unexpected request fails immediately. There is no fallback to a configured provider, developer account or recorded live session.

The production executable can contact the selected provider during normal use. No phase requires a live request for acceptance.

## Delivery order

Integrate phases in order. After phase 1, a worker can prepare the synthetic OpenAI streams while others connect Luau.

### 1. A headless edit with a scripted model

Follow the [first-turn assignments](implementation/first-turn.md). Workers build a small Rust application core using Tokio, a headless test client, native `read` and `edit`, and a scripted model that inspects each request. A controllable in-memory store exposes save timing.

**Advance when** the actual file changes once, the six accepted entries line up, a retry never runs a previewed edit and completion waits for the final save. No account or terminal is needed.

### 2. Prove users can replace behavior

One worker implements [the Luau host](design/extension-host.md) and `init.luau` setup. Load a replacement reader, then prove a nested call can yield and resume. With those interfaces settled, split [prompt and context defaults](design/context-and-session-store.md) from the Luau JSONL store over Rust I/O. Use the scripted model for direct summary requests. Include completion checks, custom events and exports.

**Advance when** the same test executable can swap the reader, context manager and store independently via `init.luau`. Check each contract.

- Collect guidance once per step, reuse it on retry and refresh cached project instructions and skills on idle reload. Check that competing editors warn and keep the native default.
- Resume in the original working directory. Only the selected store lists and opens its sessions. Fork before the edit and verify the child sees no later history or callbacks from the parent VM.
- Compare warm and cold history reads. A retrieval plugin can skip bundled compaction and read just the entries it needs.

### 3. Run the same session from the terminal

Split [turn control](design/session-runtime-and-agent-loop.md), the shared command registry and the [terminal client](design/frontend.md). Build the executable with headless and interactive entry points. Start the terminal against captured events while the session worker implements snapshot plus subscription. Add steering, follow-ups, cancellation and save failure. Keep committed output in native scrollback. Exercise the separate viewer and recover a slow client without duplicate output.

**Advance when** terminal and headless runs agree on history, results and closure, including the replacement cases. Cancel between edits and confirm history before reporting interruption. Fail a save and verify a clean exit. On reopen, record any missing result as unknown without replay. Measure the first editable frame and check spinner ticks touch zero committed rows.

### 4. Connect providers and finish native file and shell tools

Use [synthetic response streams](implementation/providers-and-shell.md) to exercise the OpenAI adapter for API keys and ChatGPT sign-in. Add native `write` and `shell` in parallel. Run available tools with full access by default. Plugins may add checks.

**Advance when** both fixture connections drive the same scratch-repo task. The adapter must preserve call IDs and report usage, and a simulated subscription limit must produce zero API-key requests. Verify a direct Luau request through the same adapter. All tests run without credentials.

### 5. Add parallel and external tools

Workers implement [Code Mode and the native MCP client](design/tool-system.md) against the same registry. Use a fresh in-process JavaScript runtime per call. Apply filters consistently to discovery and dispatch, namespace server tools and prevent recursive Code Mode calls.

**Advance when** two scripted reads overlap, an unawaited child delays parent success, and cancellation releases pending work. The UI can inspect each child while the model receives one parent result. Verify a filtered MCP tool is unavailable directly and inside Code Mode.

### 6. Exercise the full extension and provider contracts

Split independent work across the [composer and extension views](design/frontend.md), a second provider through the [shared Rust crate](design/source-map.md#rust-stack), and release packaging. Verify Vim motions, undo, autocomplete contributions, grouped calls, widgets and focus with actual plugins. Embed bundled Luau in the executable and keep development reload working.

**Advance when** the release runs outside the source tree, unmodified plugins work across the tested providers, and terminal resize preserves committed output. Repeat the [performance checks](brief.md#motivation-and-regressions-to-avoid) with long histories and representative extensions. Report measurements against the under-50-ms startup target, with hardware, workload and remaining gaps.

## How the orchestrator runs a batch

1. **Set the shared contract first.** Point to the accepted behavior, expected input and output, and one failure example. Have a worker implement shared types or manifest changes before dependent workers start. Give each shared file one writer.
2. **Dispatch only independent changes together.** Send each worker the relevant excerpt and a focused test command. Keep a task small enough to verify on its own. A worker that needs a new shared interface returns a failing example to the orchestrator.
3. **Integrate and verify.** Workers return their patch, tests actually run and known gaps. Review each diff for changes outside its scope. Have one worker connect the pieces, then independently run the combined scenario.
4. **Route failures back narrowly.** Send the failing trace to the owning worker. If two workers interpreted the contract differently, resolve it once, update the shared example and rerun the affected checks. If the same approach fails again, reassess the split before spending more worker runs.

At handoff, Astra 6.3 records the last passing revision or working-tree state, checks run, remaining failures and next unblocked task. Update the affected work order when an earlier phase changes an interface.
