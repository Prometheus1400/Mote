# First-class effort: delivery plan

Status: Offline implementation landed on `feat/reasoning-effort` (work orders A–E) · 2026-12-26. No live provider was tested. See [Status](#status-2026-12-26) for what ran and what remains.

[Research and proposed contract](../research/reasoning-effort.md) · [Pinned Pi trace](../research/references/pi-effort.md) · [Current implementation phases](../implementation-plan.md)

**Goal:** Shift+Tab cycles supported effort levels, visibly and durably, through the same first-class contract used by headless clients, Lua and provider requests. Kaleb authorized this implementation with Luna workers. [Decision 0085](../decisions/0085-first-class-effort.md) records the contract. Work remains unverified until the acceptance checks below run.

Follow the [project dispatch workflow](../implementation-plan.md#how-the-orchestrator-runs-a-batch). Before implementation, settle the landing branch and shared-file ownership; keep personal/account preferences in settings, not source. Do not let this proposal implicitly displace unfinished Phase 10 work.

## Dependencies and milestones

```mermaid
flowchart LR
    A[A: approve and freeze contracts] --> B[B: session state and persistence]
    A --> C[C: continuation and adapters]
    B --> D[D: controls and presentation]
    C --> E[E: integrated acceptance]
    D --> E
```

B and C can run in parallel only after A lands and shared DTOs are frozen. D can prepare against B's public interfaces, but must not advertise a route until C's readiness gate passes. All work orders have landed with offline tests; the recorded results are in [Status](#status-2026-12-26). Commands in the sections below name the checks; they are evidence only where Status records a run.

| Work order | Deliverable / exit criterion | Dependency | File owner |
| --- | --- | --- | --- |
| A · Shared contracts (landed) | Accepted behavior, typed effort/capabilities, replay DTO and request-boundary interfaces; old history decodes. | [0085](../decisions/0085-first-class-effort.md) | Luna contract worker; orchestrator approves shared interfaces |
| B · Runtime and preferences (landed) | Ordered session changes, confirmation, frozen request effort, resume/fork and explicit preferences; both direct paths agree. | A | Runtime worker |
| C · Provider readiness (landed offline) | Capability-backed encoding plus lossless continuation and budgeting for each supported existing route. | A | Adapter worker |
| D · User/public controls (landed) | Shift+Tab, `/effort`, CLI, Lua/headless controls and replaceable live feedback use B/C, without special input priority. | B; C before enabling | Controls worker |
| E · Integration (landed) | Offline end-to-end scenarios, route coverage and truthful docs/help. | B–D | Integration worker after ownership handoff |

## A. Freeze the shared contract

**Proposed ownership:** `src/contracts.rs`, `src/providers.rs`, effort-related types in `src/providers/catalog.rs` and `src/providers/catalog/management.rs`, `types/mote.lua`; focused contract fixtures/tests. Stop parallel edits to these files until handoff.

Approve the research document's open policy choices. Define `EffortLevel`, default-versus-explicit choice, validated supported levels, resolved settings and selection/active-request views. Specify host APIs and notification payloads. Freeze the session request-boundary operation and versioned replay data, including origin compatibility and legacy absence. Keep provider-native details in adapters, not the agent loop. A also owns the mechanical compatibility-default additions at existing request/reply/snapshot literals and fixtures, handing those files back before B/C start; behavior wiring remains in later work orders.

**Gate:** synthetic capability tables cover unknown, unsupported, fixed/always-on, toggle-only and full-range models, explicit errors and restored normalization. Old SQLite/JSONL reply fixtures decode with optional fields absent. Malformed settings fail locally. Tests exercise types/resolution without credentials or a terminal, and `cargo test --locked --no-run` checks that all affected callers still compile. If approval requires an ADR, record it here before claiming the proposal is accepted.

## B. Session state, persistence and request admission

**Proposed ownership after A:** `src/session.rs`, `src/headless.rs`, `src/runtime.rs`, `src/prepare.rs`, `src/agent_loop.rs`, effort preference implementation in `src/providers/catalog/management.rs`; new focused runtime tests. Any contract edit goes back through A's owner.

Add reserved effort records, confirmation and snapshot/subscription state. Effort changes use the session inbox, not the operation guard held for an entire running turn. Implement the frozen preparation boundary and cancellation-aware waits without blocking inbox processing. Model switches install the route, limits and effective effort coherently. Restore through the selected history position, with no fabricated records for launch overrides or old defaults.

Wire all production request construction paths, including routed and injected direct calls. Bind context-service direct requests to the frozen step default. Make global and per-model default saving explicit and failure-aware; a default-save failure must not be presented as success. Do not attempt a two-store transaction by silently changing confirmed session history.

**Gate:** a scripted model captures effort/budget on every request. Held saves and streams establish ordering, retry identity, active/next display state, shutdown/cancellation and generation isolation. SQLite and JSONL cover resume, reload, fork before/after selection, legacy absence and CLI overrides. Capability changes on reopen produce visible resolution, not silent invalid settings. No record for a no-op cycle or failed explicit selection.

## C. Provider mappings, continuation and budgeting

**Proposed ownership after A:** `src/providers/openai.rs`, `src/providers/opencode_go.rs`, `src/providers/shared_crate.rs`, capability tables and associated fixture data; focused adapter tests. If separate adapter workers become worthwhile, split by file, with one shared readiness owner. No dependency upgrade without a failing genai 0.7.7 example and approval.

First verify supported controls for concrete models/routes and record evidence. Add local capability resolution; preserve old bare-ID cache readability. Build native effort and disable/default mappings. Decode complete provider continuation material, round-trip it through history and feed it back only to compatible targets. Account for provider thinking/output ceilings and replay input costs before context selection. Preserve cancellation, whole-response dispatch and explicit billing boundaries.

**Per-route gate:** fixture response with reasoning and a tool call → saved assistant/result → captured next request, plus a non-tool assistant turn where required. Cover absent/invalid replay data, split signatures, redacted/opaque blocks, unknown events, truncated/cancelled streams and cross-model/provider/account switches. API-key and subscription OpenAI fixtures are separate. Anthropic covers adaptive effort and legacy budgets. Go must stop forcing thinking off only when continuation and mapping are ready. Do not downgrade a user's explicit effort to make a failing request pass.

Pi's generated catalog JSON is absent from the inspected checkout. Do not invent the initial support table from that source trace; verify concrete provider metadata/docs and offline payload expectations. Mark service acceptance as unverified until a separately authorized production probe exists.

## D. Controls, extension contract and live feedback

**Proposed ownership after B interfaces settle:** `src/main.rs`, `src/commands.rs`, `src/frontend/session_port.rs`, `src/frontend/core.rs`, `src/frontend/loop.rs`, `src/frontend/ui.rs`, necessary `src/extensions/host.rs` bindings, `plugins/effort/` and `plugins/ui/` (formerly `bundled/effort/` and `bundled/ui/`, see [0086](../decisions/0086-required-components-and-plugins.md)), and LuaLS annotations by handoff from A.

Implement the proposed `--effort`, `/effort`, headless and `mote.effort` surfaces using B's operations. Register the first-party Shift+Tab action through the same public path available to a user plugin. Reuse current `BackTab` decoding. The action must not depend on installing the default visual preset. Extend status fields and context so another preset can display requested/effective/active/next effort. Update `/help` from actual registrations.

**Gate:** BackTab with/without Shift cycles exactly once; local editor/menu consumption and action conflicts preserve existing precedence. Test wrap, fixed/unsupported/unknown/unconfigured routes, provider-default entry, no-op history and direct override isolation. A replacement preset/action and a headless client observe the same confirmed state. Cycling preserves the draft/undo, invokes no model by itself and writes no committed transcript rows. Pending saves remain nonblocking to input.

## E. Integrated acceptance and handoff

**Owner:** integration worker after all earlier owners hand off their files. Add a proposed offline integration target `tests/reasoning_effort.rs`; it does not exist yet.

Worked acceptance scenario:

1. Start a known-capability fixture route at medium. Submit a prompt; hold request A.
2. Press Shift+Tab. Hold the effort-record save; input and cancellation remain responsive, and no request uses unconfirmed high.
3. Confirm the setting. Show medium for A and high for the next request. Force a transient failure: A's retry still uses medium, identical input/tools and the same budget.
4. Return reasoning plus a tool call. Run the tool once; capture the next request at high with valid provider continuation.
5. Switch models while idle. Verify target capability resolution, visible adjustment and unchanged billing/account identity.
6. Resume and fork on both sides of the effort record. Verify only the correct lineage restores it. A launch override is not mistaken for a saved selection.
7. Make a Lua direct call with a different supported effort. Confirm the conversation selection, saved defaults and draft remain unchanged.

**Proposed commands after implementation:**

```sh
cargo test --locked --test agent reasoning_effort::
cargo test --locked --test agent -- provider_management:: provider_tools::
cargo test --locked --test ui -- terminal_controls:: keyboard_appearance::
cargo test --locked --test agent -- extensions_storage:: release_contracts::
cargo test --locked --test agent memory_wire::
cargo test --locked --bin mote
```

Run narrow unit filters during each work order, then the combined targets at integration. Use scripted responses and a fixture transport only: missing fixtures fail, with no fallback to a real provider. Check that memory summaries/reference resolution retain complete compatible exchanges without replaying host control records as prompts. Record actual commands, route coverage and remaining limitations; a proposed check is not evidence of passing.

Enable controls only for ready routes. If a route fails acceptance, leave it explicitly unavailable rather than silently ignore effort. Runtime controls and unrelated provider access must remain usable. Document compatibility as separate from offline correctness. Thinking viewers, new providers and cache-preserving configuration updates stay out of this delivery.

## Status 2026-12-26

Work orders A–E are implemented with offline tests. Nothing here contacts a live provider, and no credentials were used. Route support is compatibility evidence for the fixtures only; live service behaviour remains unverified.

| Order | State | Evidence |
| --- | --- | --- |
| A · Contracts | Landed | `tests/effort_contract.rs` (4 tests), typed resolution in `src/effort.rs` |
| B · Session and preferences | Landed | `tests/reasoning_effort.rs`: held save, loop boundary, cycling, idle switch, resume/fork on SQLite and JSONL, launch, preferences, direct-call isolation |
| C · Provider encoding and continuation | Landed offline | `tests/effort_routes.rs` encodes every advertised (route, model, level); per-provider fixtures in `src/providers/openai.rs`, `src/providers/opencode_go.rs`, `src/providers/shared_crate.rs` |
| D · Controls | Landed | Bundled Shift+Tab (`plugins/effort/init.lua`), `/effort`, `mote.effort`, `mote.model.request({effort=...})`; composer priority tests in `src/frontend/composer.rs`; view test in `src/frontend/views.rs` |
| E · Integration | Landed offline | `tests/reasoning_effort.rs` (15 tests) and `tests/effort_routes.rs` (2 tests) |

### Changes in this pass

- Interactive effort changes return once the record is accepted. `HeadlessCore::request_effort` serves `mote.effort.set/cycle`, the bundled action and `/effort`; `HeadlessCore::set_effort` still waits for confirmation for headless callers. Cycling steps from the newest accepted choice, so two presses move two steps.
- The bundled action shows `effort <level> (saving)` while a save is held. It checks for strings because JSON null is a truthy sentinel in Lua.
- `mote.model.request` accepts an optional `effort` (`default` or a level). It is strict, never changes the session selection, and is documented in `types/mote.lua`.
- Anthropic: `tests/effort_routes.rs` now covers all 14 listed models on the Anthropic, OpenAI, ChatGPT and OpenCode Go routes, not only `claude-sonnet-4-6` and `claude-opus-4-5`. No advertised row failed to encode, so none was removed.

### Commands run

```sh
cargo test --locked --test agent reasoning_effort::      # 15 passed
cargo test --locked --test agent effort_routes::         # 2 passed
cargo test --locked --test agent effort_contract::       # 4 passed (full run)
cargo test --locked --lib bundled_shift_tab      # 2 passed
cargo test --locked --lib user_shift_tab_action  # 1 passed
cargo test --locked --no-fail-fast               # 1129 passed, 0 failed, 6 ignored (rerun after orchestrator fixes)
```

The `extensions::assets` owner-list test, which was already failing on `main`, had a stale expected list; with it updated the full run has no failures. The 6 ignored tests are existing PTY probes and sized benchmarks that run only by hand. The first full run also exposed a real bug (the bundled action treated JSON null as pending); it is fixed and the view test passes.

### Orchestrator check in the running app

The binary was run against the OpenCode Go DeepSeek route with a fake key, a dead proxy, isolated data directories and no prompt sent. Two defects the tests missed were fixed: the default footer omitted the `effort` field, and the first Shift+Tab from `medium (using high)` stayed at `high`. After the fixes, Shift+Tab moved `high → max → off → low → high`, the draft survived, and `/effort` showed state and rejected unsupported values. A footer narrower than the provider and model text clips the effort badge.

### Remaining limitations

- The host notification to Lua after a confirmed effort change, proposed in the research document, is not implemented.
- A held save is proven at the session inbox (`tests/reasoning_effort.rs`). Headless has no seam to hold the SQLite or JSONL writer, so the headless non-blocking path is covered by code and by the accept-only tests, not by a gated headless test.
- The Lua pending branch (`(saving)`) is exercised only by code review, since the view test fake reports no pending state.
- No table row has a fixed (single-level) route, so the "fixed" cycle refusal is not reachable from the current table.
- Anthropic: wire-body checks exist for `claude-sonnet-4-6` and `claude-opus-4-5`. The other advertised models are checked for encoding and mapping only.
- OpenCode Go: an empty `reasoning_content` is sent for assistant turns without valid replay when thinking is on, following Pi's DeepSeek handling (Pi commit `f2b1a589b`; cited from the work order, not re-inspected here). This departs from "do not manufacture missing material" and is unverified against the live gateway.
- OpenAI carries no reasoning continuation at provider default: without an explicit effort, the Responses request does not ask for `reasoning.encrypted_content`, so no replayable reasoning item is captured or sent back.
- Thinking viewers, new providers, cache-preserving configuration updates and live probes remain out of scope.
