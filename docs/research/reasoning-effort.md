# First-class reasoning effort

Status: Design accepted in [0085](../decisions/0085-first-class-effort.md); offline implementation landed for work orders A–E · 2026-12-26. Live provider compatibility is unverified; see the [work orders](../implementation/reasoning-effort.md) for commands and limitations. One departure from the rule at "Do not manufacture missing material" is recorded in [OpenCode Go](opencode-go.md).

Audience: Mote maintainers implementing effort selection through terminal, headless and Lua APIs, persistence, provider translation and continuation. Baseline source findings below precede implementation; current delivery status is in the [work orders](../implementation/reasoning-effort.md). No live-provider validation is included.

**Product requirement from Kaleb:** effort is a first-class concept; **Shift+Tab cycles it**. Kaleb authorized implementation of this contract with Luna workers on 2026-12-25; [0085](../decisions/0085-first-class-effort.md) records the settled semantics. [Pi source trace](references/pi-effort.md) · [Delivery plan](../implementation/reasoning-effort.md)

## Finding

Pi's shortcut is the small part. Effort is typed session state with model capabilities, visible feedback, saved preferences, branch restoration and public APIs. Mote currently has none of that contract. Its adapters also discard reasoning continuation material; OpenCode Go disables thinking on tool-bearing requests to avoid an invalid continuation.

Recommend one Rust-owned effort selection and one provider-aware resolver, used by ordinary steps and direct requests. A bundled Lua action binds Shift+Tab; Lua presentation displays the result. Provider support must include a two-request tool continuation before the UI advertises it. Merely adding `reasoning.effort` to JSON is not parity.

## Evidence in Mote

Source inspection at **`c3f8a7a90fd25ab5d398a2302a4196e3aee1eb2b`**, clean worktree before documentation changes, 2026-12-25. Links below point to the inspected local files. No runtime tests or measurements were run for this investigation.

| Boundary | Observation | Planned change |
| --- | --- | --- |
| [Core contracts](../../src/contracts.rs) | `Request` contains model, connection, input and tools. `DirectRequest` has an optional model alias, input and tools. `Reply` has text, calls, usage and provider provenance, but no reasoning replay payload. | Typed effort selection, resolved request settings and optional replay data; backward-compatible history decoding. |
| [Preparation](../../src/prepare.rs), [loop](../../src/agent_loop.rs) | Preparation uses fixed model/connection/limits; the loop wraps the prepared request in an `Arc` and reuses it for retries. | Freeze effort and its budget at a session-ordered step boundary; preserve retry identity. |
| [Headless routing](../../src/headless.rs), [direct requests](../../src/runtime.rs) | Routes and limits change together while idle. Direct calls have both routed and injected paths. A running turn holds the headless operation guard. | Do not send an effort update through the idle route-switch guard. Both direct paths must use the resolver. |
| [Catalog](../../src/providers/catalog.rs), [settings](../../src/providers/catalog/management.rs) | Model keys include connection/account/model. Cached entries contain availability, not effort capabilities; cached model IDs alone do not establish support. | Add capability metadata and explicit effort preferences without changing model identity. |
| [OpenAI](../../src/providers/openai.rs) | Sends no reasoning settings; ignores reasoning output items. | Map verified controls and retain applicable encrypted reasoning items. |
| [Anthropic/genai](../../src/providers/shared_crate.rs) | Builds default `ChatOptions`; ignores reasoning/signature stream events and constructs text/tool-only messages. | Translate effort and preserve ordered continuation blocks. |
| [OpenCode Go](../../src/providers/opencode_go.rs) | Tool-bearing requests force `thinking.type = disabled`; reasoning text is ignored. | Remove that limitation only after lossless continuation and gateway mapping fixtures exist. |
| [Input](../../src/frontend/input.rs), [composer](../../src/frontend/composer.rs) | `BackTab`, including events without a Shift modifier, already normalizes to `shift+tab`. Existing local/focused/global/default routing supports ordinary actions. | Reuse decoding and action routing; no special terminal escape parser. |
| [Frontend API](../../src/frontend/session_port.rs), [status](../../src/frontend/ui.rs), [Lua types](../../types/mote.lua) | No effort state or controls. | Query/set/cycle APIs, snapshot/subscription data and replaceable live status. |

The pinned **genai 0.7.7** dependency already has `ReasoningEffort`, including explicit `Zero` versus unset, `ChatOptions::with_reasoning_effort`, reasoning capture and signed/custom content parts. This is a candidate, not proof that Mote's current conversion preserves them. Inspected Cargo registry source reports repository `jeremychone/rust-genai`, VCS revision **`30334a2a173d53707563d903c42177adc84b1bde`** in `.cargo_vcs_info.json`; [options source](https://github.com/jeremychone/rust-genai/blob/30334a2a173d53707563d903c42177adc84b1bde/src/chat/chat_options.rs) and [Anthropic conversion](https://github.com/jeremychone/rust-genai/blob/30334a2a173d53707563d903c42177adc84b1bde/src/adapter/adapters/anthropic/adapter_shared.rs). [Cargo.lock](../../Cargo.lock) records package checksum `c0a2a54dbcfb826da78eaf41d7d741108bac31a685755cc1d849b6d89cc40c70`. No dependency upgrade is proposed.

## Contract

### Vocabulary and capabilities

Use **effort** in Mote's public API. Pi calls the same application concept thinking level. Start with its ordered vocabulary, but never assume every model implements all seven values.

```rust
// Proposed shapes, not existing API.
enum EffortLevel { Off, Minimal, Low, Medium, High, XHigh, Max }
enum EffortChoice { ProviderDefault, Level(EffortLevel) }
enum EffortSupport {
    Unknown,
    Unsupported,
    Levels(SupportedEfforts), // validated nonempty, ordered, unique
}
```

`ProviderDefault` means omission, **not off**. `Off` requires a verified native disable operation. Always-thinking models omit `Off`. Unknown support is not equivalent to a known non-reasoning model. A toggle-only provider should expose its meaningful settings, not invent distinct low/medium/high behavior.

Capabilities belong to the resolved provider/protocol/model route, with a typed native mapping and budget requirements. Start with a small versioned, locally available capability table for Mote's existing routes. Consume discovery metadata where it supplies verified semantics; a bare ID is insufficient. Unknown models stay usable with provider defaults and explain why explicit effort is unavailable. Do not infer support from a model name containing “reasoner.” Future overrides must be typed and validated; arbitrary wire JSON is not part of this proposal.

Resolve once for each request. Return the requested choice, effective level when known, native mapping/budget, and any adjustment reason. A resolved request cannot contain an unsupported explicit level. Keep the user's request separate from its effective value so switching temporarily to a non-reasoning model does not erase the preference.

**Strict explicit selection, visible fallback for restoration/defaults.** Commands, CLI and direct overrides reject unsupported levels before dispatch. Defaults and restored choices can normalize using Pi's upward-then-downward order, but must report requested versus effective; never silently label a fallback as the requested value. Resolving `Off` on an always-thinking model reports that thinking cannot be disabled. Unknown capabilities cannot be clamped to a guessed value: restored/default preferences use provider default with an explicit unavailable-control notice, while retaining the requested preference. Do not infer the effective level from a reasoning-token count.

### State ownership and request timing

Rust owns selection, validation, persistence and effective request settings. Lua can request changes through the same public operation as a headless client, but cannot mutate the underlying state or provider payload. This does not grant extensions permission to change the conversation model under [0084](../decisions/0084-host-owned-model-selection.md).

```mermaid
flowchart LR
    K[Shift+Tab bundled action] --> C[Session effort command]
    H[CLI / headless / Lua] --> C
    C --> S[Confirm selection record]
    S --> E[Publish effort state]
    E --> B[Freeze next step settings]
    B --> R[Resolve capability and budget]
    R --> P[Prepare context]
    P --> Q[Immutable request and retries]
    Q --> A[Provider adapter]
    E --> U[Live status / subscription]
```

Allow cycling while the agent is working. A change applies at the **next step whose preparation has not begun**, never to an in-flight request or its retries. Add a session-inbox request-boundary operation that returns frozen settings and a history bound after applicable effort records are confirmed. Order selection and boundary messages in that inbox. Do not read a mutable global value halfway through context preparation. The session must continue processing cancellation and save reports while a confirmation is pending.

Example: request A is streaming at `medium`. Shift+Tab selects `high`; the status shows `medium · next high` after confirmation. If A retries, its effort remains medium. If A calls a tool, the following step uses high. If A finishes the turn, the next turn uses high. No request is restarted just to change effort.

Expose both selected/future effort and the active request's frozen effort in snapshot plus subscription. During persistence, show a pending indicator rather than claiming the new choice is applied. Save failure follows Mote's fatal history-save policy; do not dispatch a request under an unconfirmed selection. During final closing, accept the setting for subsequent work without changing the turn's outcome. Retired generations cannot update the new session.

This is more work than an idle-only setting, but avoids making Shift+Tab mysteriously stop working during the main interaction it is meant to control. Model-route switching remains idle-only.

### Persistence and selection precedence

Store effort changes as a reserved host-owned extension record, proposed owner `mote.effort`, kind `selected`, with a versioned requested choice and selection-time target/effective diagnostic data. Context managers must not send these control records as conversation text. Use the existing append/confirmation machinery and reserve the namespace against plugin forgery, as for model selection.

- **Launch:** explicit `--effort` → saved session effort → target-model preference → global preference → application default.
- **Application default:** `medium` on verified reasoning routes, normalized visibly to their supported set; provider default on unknown routes; no effort control on known unsupported routes.
- **Model switch:** target-model preference → current requested session effort → global/application default, then resolve for the target. Prepare model, limits and effective effort together; never publish a mixed route. Retain the requested session choice when the target cannot use it.
- **Persistence scope:** cycling and `/effort <level>` change the session only. Explicit default-saving operations update global or exact-`ModelKey` preferences without changing the current selection; cycling never rewrites defaults. CLI effort is launch-only, like the existing CLI model override.
- **Resume/fork/reload:** read the latest effort selection at or before the selected history position, including inherited entries. No record means use the precedence above; keep old stores readable without a migration rewrite. Reload preserves Rust state. Forks must not inherit later parent choices, including a launch-only CLI override.

The model-switch precedence deliberately differs from Pi, which prefers a global default over the current session value. Keeping the current requested effort avoids losing a deliberate session choice when cycling models. CLI effort applies to initial activation only, not a later resume or fork within the same process.

A launch-only value still needs historical traceability. Record the effective effort/native mapping on successful reply provenance, not an invented saved selection. Old replies decode with those fields absent; do not reconstruct their effort from today's defaults.

### Public controls and presentation

Proposed public surfaces, all using one resolver and mutation path:

```text
Shift+Tab                       cycle supported levels, wrap; session-only
/effort                         show current, requested/effective and available levels
/effort high                    select supported effort for this session
/effort default                 use provider default explicitly
/effort save high               save global preference explicitly
/effort save-model high         save preference for the exact active ModelKey
mote --effort high              launch-only override, terminal and headless
```

`default` is an escape hatch, not another qualitative level in the cycle. From provider-default state, cycle from the known effective level if available, otherwise select the first supported level. A single available level explains that it is fixed; unsupported, unconfigured or unknown targets show an explanation and append nothing. Repeated no-op settings do not append duplicate records.

Add typed headless query/set/cycle operations and equivalent proposed Lua calls `mote.effort.get()`, `mote.effort.set(choice)`, `mote.effort.cycle()`, plus a host notification after confirmation. An extension mutation is session-only; changing saved defaults is an explicit user operation. Add LuaLS declarations in `types/mote.lua`. Do not introduce an RPC server just to match Pi's RPC names.

The bundled action must use ordinary public action registration and precedence: local shortcut → focused editor/menu → global action → default. A focused picker can consume Shift+Tab. Conflicts must warn and stop dispatch, not accidentally cycle twice. The bundled action is rebindable/removable like other defaults; decoding `BackTab` needs no new special case. Route errors go to status, not into the draft.

Display the effective level beside the model in the live status, with requested/fallback and active/next distinctions when needed. Extend the status field vocabulary and presentation context so a replacement preset/widget can render the same data. Text is required; border color may supplement it but cannot be the only feedback. An effort change refreshes the live region, not native scrollback or past messages. Include the binding in `/help`.

### Direct requests and budgeting

Add an optional typed `effort` override to `DirectRequest` and `mote.model.request`. Without an override, a call using the active target inherits the session's confirmed requested effort at **call admission**; a named different target uses its own per-model/global/application default. Explicit provider-default remains distinguishable from omission/inheritance. A direct override never changes the session, its transcript or saved defaults. A suspended direct call keeps its admitted settings.

Both routed direct requests in `headless.rs` and injected requests in `runtime.rs` must carry resolved settings. Expose effective settings in the reply. Preparation-triggered summary requests receive the frozen step default, not a later user change, so budget and request behavior agree.

Effort can consume output capacity. Resolve budget requirements before computing remaining context capacity, keep answer room under a shared provider ceiling and enforce the same cap on the wire where supported. Include replay material in input estimates. Do not double-count reported reasoning tokens when they are a subset of output tokens. Usage counters remain observations, separate from requested effort.

### Provider readiness includes continuation

Preserve provider continuation material as a versioned, provider-tagged payload on successful assistant replies and their wire DTOs. Retain ordered signed/redacted Anthropic blocks, applicable Responses reasoning items and DeepSeek reasoning fields without flattening them into answer text. Adapters validate compatibility with the target protocol/model/account before replay; foreign opaque items are omitted or rejected according to an explicit mapping rule, never passed blindly to another provider.

Keep replay out of ordinary transcript rendering and prompt instructions. Do not manufacture missing material in old history. Cancellation or failed streams cannot commit partial replay data. History references retain complete compatible entries; summaries may replace completed groups but must not split an unresolved tool exchange or copy signatures into summary prose. A replacement context manager can omit whole exchanges; submitting an invalid retained exchange must fail before dispatch with an actionable context error.

| Route | Readiness gate before advertising effort |
| --- | --- |
| OpenAI API key | Verified per-model native effort/off mapping, output reserve and a reasoning → tool call → result → next request fixture with `store: false`. |
| ChatGPT subscription | Its own request/body and continuation fixtures, unchanged account and billing route. Do not assume API-key capabilities or import Pi's configuration-update/cache protocol without evidence. |
| Anthropic via genai | Adaptive effort and legacy budget fixtures as applicable; signed/redacted blocks survive streaming, store round-trip and next request in order. Verify genai 0.7.7 first. |
| OpenCode Go | Verify the gateway's thinking/effort shape and complete required `reasoning_content` replay across tool and non-tool assistant turns. Until then, show effort control as unavailable for that path rather than pretend cycling changes it. |

Support can land by route; the feature is not “Pi parity complete” while an existing route silently disables the selected thinking mode. Offline fixtures prove encoding and invariants, not current gateway acceptance. Any later live compatibility check is a separately authorized production probe, never a unit/integration test.

## Alternatives and costs

- **Shortcut plus JSON field:** smallest patch, but no truthful capabilities, persistence, direct requests or tool continuation. Reject as the final design.
- **Idle-only effort:** reuses model-switch guards and is a plausible first internal increment. It does not satisfy the proposed working-agent UX; do not call that parity.
- **Copy Pi verbatim:** useful behavioral baseline, but its mutable TypeScript state, persistence mechanics and provider coverage do not fit Mote's ordered Rust runtime, replaceable stores and Lua input routing.

The main cost is extending assistant history/DTOs and the step-boundary contract, with additional stored replay data and provider-specific fixtures. Keep those changes bounded to effort and required continuation. Thinking-block viewers, arbitrary sampling settings, a provider-registration framework, new providers and cache-preserving mid-conversation configuration updates are non-goals.

## Delivery gates

[0085](../decisions/0085-first-class-effort.md) settles defaults, normalization, model-switch precedence, busy-turn timing and Lua mutation authority. The [delivery plan](../implementation/reasoning-effort.md) sequences shared contracts before dependent adapters and UI work. Capability evidence and offline continuation checks gate each advertised route; live service compatibility remains unverified.
