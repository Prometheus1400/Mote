# Pi: effort from shortcut to provider

Status: Source investigation · 2026-12-25

Question: what makes reasoning effort a first-class setting in Pi, beyond sending an API parameter? See the [Mote proposal](../reasoning-effort.md) and [delivery plan](../../implementation/reasoning-effort.md).

## Provenance and limits

Read-only inspection of `earendil-works/pi` at **`f2b1a589b0139e2d50bc1c99a1c2d44da393611a`**, from the clean local checkout at `/Users/kaleb/Projects/pi-rust/references/pi`. Method: trace keybindings, session mutations, settings restoration, request preparation and provider encoders; inspect relevant tests without running them. The installed `@earendil-works/pi-coding-agent` package reports **1.10.0**; its compiled keybinding and session methods were spot-checked, not treated as a separately commit-pinned source.

No upstream tests, benchmarks or live provider requests were run. Generated provider catalog JSON is absent from this checkout, so this investigation establishes the capability mechanism, not a complete current model-support matrix. Provider comments and tests describe the inspected implementation, not independently verified service behavior.

## Observations

### One vocabulary, model-specific availability

Pi's [default and ordered levels](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/core/defaults.ts#L1-L12) are:

```text
Default: medium
Order:   off → minimal → low → medium → high → xhigh → max
```

[`getSupportedThinkingLevels` and `clampThinkingLevel`](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/ai/src/models.ts#L1316-L1349) derive the available list from `model.reasoning` and `thinkingLevelMap`:

- A non-reasoning model returns `[off]`.
- A map entry of `null` removes a level. `xhigh` and `max` require explicit mappings; earlier levels are included unless explicitly removed.
- An unsupported request clamps upward to the next available level, then downward if none exists above it. This can **increase** effort, not merely cap it.

These are normalized application levels. They need not correspond one-to-one with native provider controls.

### Shortcut, command and feedback share session state

[`app.thinking.cycle`](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/core/keybindings.ts#L26-L44) defaults to **Shift+Tab**; `app.thinking.save` defaults to Ctrl+S. The editor [binds the cycle action](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L3344), which calls the session's [`cycleThinkingLevel`](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/core/agent-session.ts#L2828-L2910). It advances through the supported list and wraps. Non-reasoning models return no new level.

The [interactive handler](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L4842-L4863) refreshes the footer, recolors the editor border and reports the selected level, or explains that thinking is unsupported. The [footer](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/modes/interactive/components/footer.ts#L230-L246) includes the level beside the model. [`/thinking`](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L5476-L5527) accepts a supported level or opens a selector. Its explicit command rejects unavailable values, although the session setter itself clamps.

### Session selection and saved defaults are different

[`setThinkingLevel`](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/core/agent-session.ts#L2834-L2858) updates agent state, appends `thinking_level_change` when the effective value changes, and publishes both a session event and an extension notification. Cycling is session-only. Saving a default is explicit; that path saves the **requested** default even if the current model clamps it. The [scripted session tests](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/test/suite/agent-session-model-extension.test.ts#L56-L178) assert this distinction and per-model defaults.

[SDK initialization](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/core/sdk.ts#L211-L278) prefers an explicit effort option, then recorded effort for an existing conversation, then per-model/global defaults and `medium`, with capability clamping. An existing conversation without an effort record takes the global/application default in that branch. [Session projection](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/core/session-manager.ts#L418-L433) reads settings along the selected history path. Branch-relative restoration matters; it is not just the last process-wide setting.

On [model switches](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/core/agent-session.ts#L2707-L2726), Pi chooses explicit scoped effort, per-model preference, global preference, current effort, then application default, and clamps against the target. The session setter has no busy guard; [per-request preparation](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/core/agent-session.ts#L874-L904) reads the current effort. It does not retroactively modify a request already sent. This trace does not establish a durable request-boundary guarantee for every upstream retry path.

### Noninteractive callers use the same concept

- [CLI](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/cli/args.ts#L376): `--thinking <level>`.
- [RPC](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/modes/rpc/rpc-mode.ts#L515-L533): set, cycle and list available thinking levels.
- [Extension API](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/core/extensions/types.ts#L1852-L1864): `getThinkingLevel()` and `setThinkingLevel(level)`; the setter changes the session, not the global default.

### Translation and replay are provider work

| Path | Observed behavior | Implication for Mote |
| --- | --- | --- |
| [OpenAI Responses](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/ai/src/api/openai-responses.ts#L388-L406) | Maps native `reasoning.effort`, distinguishes disabling from omission, requests encrypted reasoning content when applicable. | An unset field is not a portable spelling of `off`. |
| [Codex Responses](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/ai/src/api/openai-codex-responses.ts#L528-L604) | Converts `off` to native `none` for reasoning models. Capability-gated configuration updates can carry effort changes within input. | API-key and subscription routes need separate wire fixtures even if Mote shares an adapter. Cache-preserving updates are a separate feature. |
| [Anthropic](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/ai/src/api/anthropic-messages.ts#L1067-L1144) | Uses native effort for adaptive thinking; older paths use token budgets and leave answer room. Default budget helper maps minimal/low/medium/high to 1024/2048/8192/16384 tokens. | A numeric budget and a qualitative effort are not interchangeable. The [budget helper](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/ai/src/api/simple-options.ts#L82-L123) is reference behavior, not a Mote setting to copy blindly. |
| [DeepSeek-format completions](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/ai/src/api/openai-completions.ts#L851-L860) | Sends enabled/disabled thinking and, only when supported, native reasoning effort. | A reasoning-capable model may expose a toggle rather than seven distinct native levels. |
| Replay | [Responses](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/ai/src/api/openai-responses-shared.ts#L360-L380) reuses stored reasoning items. [Anthropic](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/ai/src/api/anthropic-messages.ts#L1590-L1628) preserves signed/redacted blocks. [Completions](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/ai/src/api/openai-completions.ts#L1236-L1309) restores reasoning fields, including the OpenCode Go `reasoning` → `reasoning_content` conversion. | Effort selection needs a lossless provider continuation contract, not just a request field. |

One edge worth testing rather than copying: the Anthropic simple wrapper checks `!options?.reasoning`, but the literal string `off` is truthy. Pi's agent normally [normalizes off to an absent option](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/agent/src/agent.ts#L475-L487). Mote should encode disable/default/level through typed resolution, not caller-specific truthiness conventions.

## Recommendation

Carry over the shared session concept, supported-level cycling, visible feedback, explicit saved defaults and noninteractive API. Adapt ownership to Mote's Rust session task and replaceable Lua presentation. Do not copy TypeScript state mutation, provider assumptions, or terminal routing wholesale. The [proposal](../reasoning-effort.md) makes those departures explicit.
