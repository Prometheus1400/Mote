# Where Pi and Codex get model instructions

**Source walkthrough · 2026-12-20** · [Mote design question](../instructions.md)

Read the standard Pi coding agent at `01ff087` and Codex Rust core at `16dc7ef`. The links pin both revisions. This comparison follows source code through request preparation. It does not measure runtime behavior.

## Pi

The [agent session](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L1874-L1900) collects the configured prompt, project files, skills and tool guidance. The [tool definitions](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L3809-L3825) supply short descriptions and usage guidelines.

[Before a request](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L1914-L1926), Pi reconciles selected tools with the executable set and updates which declarations are hidden. Its [default prompt builder](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/system-prompt.ts#L169-L180) uses visible declarations for the tool list and rules. [Project files](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/system-prompt.ts#L190-L191) form a separate section. Extensions can [inspect the assembled prompt or supply a replacement](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/runner.ts#L1440-L1474).

The useful part for Mote is the link between a selected tool and its guidance. Pi’s section updates and override mechanism are separate choices.

## Codex

The [session](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/session/mod.rs#L1097-L1101) looks for configured base instructions, then instructions from conversation history, then the model default. [Project instructions](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/context/user_instructions.rs#L13-L32) carry `AGENTS.md` metadata and a user role. The [request type](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/client_common.rs#L27-L39) has distinct fields for base instructions, input items and tool definitions.

This lets us discuss where guidance comes from separately from how a provider represents it. Mote can keep the source of project instructions identifiable without adopting Codex’s history format.

## When instructions change

For the timing check on 2026-12-20, we traced local Pi `f2b1a58` and Codex `16dc7ef` sources. We did not run either agent.

**Pi** invokes [`before_agent_start` while preparing a run](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/core/agent-session.ts#L2028-L2045). When work continues, Pi [refreshes the active tools and their guidance](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/core/agent-session.ts#L985-L1015) using the run’s prompt options. A plugin’s startup hook and a tool refresh have different lifetimes.

**Codex** [reads base instructions before entering the sampling retry loop](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/session/turn.rs#L2352-L2388). An outer retry can capture history again before Codex [builds the prompt with those base instructions](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/session/turn.rs#L2432-L2470). [Streamed output can already have entered history](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/session/turn.rs#L2530-L2535).

**Mote** keeps bundled discovery cached and lets plugins contribute fresh advice each step. Since [only a successful response can dispatch tools](../../decisions/0036-whole-response-before-dispatch.md), [a transient retry can reuse the prepared input](../../decisions/0079-prompt-timing.md) without rerunning extension code.
