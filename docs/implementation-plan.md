# Mote implementation plan

**2026-12-25 · Phases 1–9 complete · Phase 10 in progress: core and memory policy implemented, extended validation open · Live provider compatibility unverified**

**Lua 5.4 migration:** [runtime work order](implementation/lua-runtime.md) is complete: standard module loading, LuaLS types and native SQLite store acceptance checks passed.

[Engineering specification](engineering-spec.md) · [Readiness review](research/implementation-readiness.md) · [Release checks and measurements](implementation/extensions-and-release.md#exit-evidence)

**Astra 6.3 orchestrates.** All workers use DeepSeek V4.1 Flash 1214 (`opencode-go/deepseek-v4.1-flash`) with `high` reasoning effort. This pairing governs development of Mote. Users choose their own providers in the finished agent.

## Detailed implementation plans

| Phase and worker instructions | What changes | Offline integration target |
| --- | --- | --- |
| 1 · [First turn](implementation/first-turn.md) and [Rust interfaces](implementation/first-turn-contracts.md) | Headless session, loop, file tools, scripted requests | `readme_turn` |
| 2 · [Extensions and storage](implementation/extensions-and-storage.md) | Lua 5.4 setup, context policies, SQLite default and optional JSONL, resume and fork | `extensions_storage` |
| 3 · [Terminal and controls](implementation/terminal-and-controls.md) | CLI, commands, cancellation, scrollback and recovery | `terminal_controls` |
| 4 · [Providers and shell](implementation/providers-and-shell.md) | OpenAI adapter, both connection types, write and shell | `provider_tools` |
| 5 · [Code Mode and MCP](implementation/code-mode-and-mcp.md) | JavaScript, child calls and a native MCP client | `nested_tools` |
| 6 · [Extensions and release](implementation/extensions-and-release.md) | Composer, widgets, second provider and packaging | `release_contracts` |
| 7 · [Provider management](implementation/provider-management.md) | Persistent connections, model picker, OpenCode Go and nonblocking startup | `provider_management` |
| 8 · [Terminal appearance](implementation/terminal-appearance.md) | Styled rendering, bundled Lua 5.4 preset, themes and terminal interaction | `terminal_appearance` |
| 9 · [Terminal reflow](implementation/terminal-reflow.md) | Rebuild retained scrollback on resize, reload and theme confirmation | `terminal_reflow` |
| 10 · [Reversible working memory](implementation/reversible-memory.md) and [behavioral parity work orders](implementation/memory-parity.md) | Opt-in Lua manager for selective summaries, search, recall and model-guided compression | `reversible_memory`, `memory_invariants`, `memory_wire`; [combined checks](implementation/memory-parity.md#exit-and-rollback) |

Phases 1–9 contain 47 worker assignments. Each row links to the proposed files, interfaces and failure tests. Test files are grouped into [suites](../tests/suites/). Once a target exists, run `cargo test --locked --test <suite> <target>::` from the repository root. Keep the first README scenario passing as each phase lands.

## First-class effort

[Decision 0085](decisions/0085-first-class-effort.md) accepts model-aware Shift+Tab cycling, confirmed session state, frozen per-step settings and provider continuation. The [delivery plan](implementation/reasoning-effort.md) has landed offline on `feat/reasoning-effort` (work orders A–E, 2026-12-26), with Luna workers explicitly requested by Kaleb for this delivery; live provider compatibility is unverified. [Research](research/reasoning-effort.md) records the rationale. This work does not change Phase 10's status.

## UX gaps

**Proposed.** [Ten plans](implementation/ux/README.md) cover the serious [gaps against Pi, Codex and Claude Code](research/ux-gaps.md), in dependency order. None has started.

## Who does what

**Astra 6.3** owns architecture, task boundaries, shared interfaces and acceptance criteria. It reviews patches and independently runs the combined checks. Bring changes to accepted product behavior back to Kaleb.

**Workers** handle scaffolding, feature code, tests, integration and fixes. Set the model to `opencode-go/deepseek-v4.1-flash` and reasoning effort to `high`. Give each worker one bounded task with its file list, dependencies, example and test command.

## Test boundary

[Unit and integration tests must never call a real LLM](decisions/0080-offline-model-tests.md). This includes local inference, retries, direct extension requests, compaction and provider-specific tests. Use in-memory scripts for turns and a [fixture transport](implementation/providers-and-shell.md#offline-test-boundary) for adapter tests. An unexpected request fails immediately. There is no fallback to a configured provider, developer account or recorded live session.

The production executable can contact the selected provider during normal use. No phase requires a live request for acceptance.

## Delivery order

Integrate phases in order. After phase 1, a worker can prepare the synthetic OpenAI streams while others connect Lua 5.4.

### 1. A headless edit with a scripted model

**Complete in `5b4eb08`.** The [first-turn assignments](implementation/first-turn.md) produced a small Rust application core using Tokio, a headless test client, native `read` and `edit`, and a scripted model that inspects each request. A controllable in-memory store exposes save timing.

**Regression check** · Verify the actual file changes once, the six accepted entries line up, a retry never runs a previewed edit and completion waits for the final save. No account or terminal is needed.

### 2. Prove users can replace behavior

**Complete.** The [persistent headless client](../src/headless.rs) runs Lua 5.4 extensions, prepares context and saves sessions. The [offline integration suite](../tests/extensions_storage.rs) runs the README edit with the reader, context manager and store replaced one at a time via `init.lua`.

**Regression checks** · Run `cargo test --locked --test agent extensions_storage::` alongside `readme_turn`.

- Collect guidance once per step, reuse it on retry and refresh cached project instructions and skills on idle reload. Check that competing editors warn and keep the native default.
- Resume in the original working directory. Only the selected store lists and opens its sessions. Fork before the edit and verify the child sees no later history or callbacks from the parent VM.
- Compare warm and cold history reads. A retrieval plugin can skip bundled compaction and read just the entries it needs.

### 3. Run the same session from the terminal

**Complete.** The [CLI](../src/main.rs) runs an offline scripted model. The [terminal](design/frontend.md) and headless client share [turn controls](design/session-runtime-and-agent-loop.md), commands and history. The terminal keeps committed output in native scrollback and pages through history in a separate viewer.

**Regression checks** · Run `cargo test --locked --test ui terminal_controls::` for client parity, Lua 5.4 replacements, interruption, failed saves and recovery without replay. The [render trace and startup measurements](implementation/terminal-and-controls.md#exit-evidence) show no committed writes during spinner ticks. The first launch after building exceeded 50 ms.

### 4. Connect providers and finish native file and shell tools

**Complete.** The [launcher](implementation/providers-and-shell.md#running-mote) supports explicit API-key and ChatGPT connections through one OpenAI Responses adapter. Native `write` and `shell` use the same Lua 5.4 checks and replacement rules as `read` and `edit`.

**Regression checks** · Run `cargo test --locked --test agent provider_tools::` for [fixture routes and call counts](implementation/providers-and-shell.md#exit-evidence), retry identity, cancellation and direct Lua 5.4 usage. A simulated plan limit left the file unchanged and made zero API-key requests. Live accounts were not tested.

### 5. Add parallel and external tools

**Complete.** [Code Mode and MCP](implementation/code-mode-and-mcp.md#using-the-tools) share a registry with native and Lua 5.4 tools. Each script runs in a fresh QuickJS runtime. The frontend and session history retain child outcomes while the model receives one parent result.

**Regression checks** · Run `cargo test --locked --test agent nested_tools::` for [child settlement, cancellation and filtering](implementation/code-mode-and-mcp.md#exit-evidence). A gated, unawaited edit blocked the next direct call until release. A filtered MCP tool received zero calls.

### 6. Exercise the full extension and provider contracts

The [composer and extension views](design/frontend.md) support Lua 5.4 editors, suggestions, actions and cached widgets. The release embeds bundled Lua 5.4 and loads user plugins from disk. Anthropic uses `genai` alongside the native OpenAI adapter.

**Regression checks** · Run `release_contracts` in debug and release. The same plugin ran across both adapters and both frontends. Resize preserved committed output. See the [outside-tree smoke test and performance measurements](implementation/extensions-and-release.md#exit-evidence) for startup misses and the unverified live transport.

### 7. Configure providers once and start without waiting for the network

**Complete.** [Provider management and model selection](implementation/provider-management.md#connecting-a-provider) supports `/login`, `/logout`, `/models` and OpenCode Go. Model route precedence is explicit CLI model, saved session selection, configured default, then unconfigured. `/models` can change the model while idle; a `mote.model` selection record must be confirmed before switching routes. CLI and global-default choices do not append records. Legacy JSONL settings migrate on open only when no saved selection exists ([Decision 0084](decisions/0084-host-owned-model-selection.md)).

**Regression checks** · Run `cargo test --locked --test agent provider_management::` for route precedence, refresh, switching and logout. `cargo test --locked --bin mote` holds discovery during submission, cancellation and quit. The [startup probe](implementation/provider-management.md#exit-evidence) measures the first echoed key separately from provider readiness.

### 8. Terminal design, presets and themes

**Complete.** The [default preset](design/terminal-appearance.md) is an ordinary plugin using six public `mote.ui` hooks. `/theme` previews and saves one of 14 bundled palettes. Phase 8 leaves printed rows unchanged. Streaming Markdown, tool summaries, diffs and the history viewer use the same styled lines.

**Regression checks** · Run `cargo test --locked --test ui terminal_appearance::` for the visual matrix and `cargo test --locked --test ui keyboard_appearance::` for input and `/help`. The [release measurements](implementation/terminal-appearance.md#exit-evidence) show constant spinner work, but fresh launches and 10,000-entry sessions exceeded 50 ms.

### 9. Rebuild the inline transcript

**Complete.** Resize, successful `/reload` and a saved theme change rebuild the most recent 1,000 rows. [Decision 0081](decisions/0081-rebuildable-terminal-output.md) allows Mote to clear earlier shell output in the pane. The session log and shell command history are unaffected.

**Regression checks** · Run `cargo test --locked --test ui terminal_reflow::` for plugin reload, streaming and resize parity. The [release probes](implementation/terminal-reflow.md#exit-evidence) verify native scrollback in Rex, tmux and WezTerm.

### 10. Recall evidence from a summarized investigation

**In progress.** The opt-in `bundled.memory` plugin supports compression, search, recall, status, and `/memory` inspection. Offline checks cover protected boundaries, nested tiers, malformed/interrupted checkpoint writes, paging and oversize recall; provider-wire checks preserve summary placement for OpenAI, OpenCode Go, and Anthropic. Integration checks cover opt-in selection, manual compact, SQLite/JSONL fold and reload, and pre-/post-fold forks. Oversized evidence is shortened in the request without a model call and stays complete in history. The [offline probe](../experiments/06-session-resume/memory.md) measures early-hit search, not a full-index benchmark; no full-text/content index exists. See [coverage and remaining targets](implementation/reversible-memory.md#coverage-and-remaining-work).

**Behavioral parity:** stable numeric references, selective guidance, tier/growth/pressure policy, request-only reminders and bounded cache/status reports are implemented. The [verification record](implementation/memory-parity-runbook.md#completion-record) separates deterministic and both-store acceptance from adaptations. Position tags stay out of replies through a [reply filter](decisions/0091-reply-filters-and-prefixes.md), and a provider overflow [retries once with less context](decisions/0092-overflow-retry.md). Reminders and shortened messages show as saved [notices](decisions/0089-minimal-native-look-and-notices.md). Still open are the separate performance and interactive targets above.

## How the orchestrator runs a batch

1. **Set the shared contract first.** Point to the accepted behavior, expected input and output, and one failure example. Have a worker implement shared types or manifest changes before dependent workers start. Give each shared file one writer.
2. **Dispatch only independent changes together.** Send each worker the relevant excerpt and a focused test command. Keep a task small enough to verify on its own. A worker that needs a new shared interface returns a failing example to the orchestrator.
3. **Integrate and verify.** Workers return their patch, tests actually run and known gaps. Review each diff for changes outside its scope. Have one worker connect the pieces, then independently run the combined scenario.
4. **Route failures back narrowly.** Send the failing trace to the owning worker. If two workers interpreted the contract differently, resolve it once, update the shared example and rerun the affected checks. If the same approach fails again, reassess the split before spending more worker runs.

At handoff, Astra 6.3 records the last passing revision or working-tree state, checks run, remaining failures and next unblocked task. Update the affected work order when an earlier phase changes an interface.
