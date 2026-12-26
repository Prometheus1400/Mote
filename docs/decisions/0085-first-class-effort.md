# 0085. Make reasoning effort confirmed session state

Status: Accepted
Date: 2026-12-25
Decision maker: Kaleb (authorized implementation of the [proposed contract](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/reasoning-effort.md))

Pointer: the Shift+Tab binding is now the Default `mote.keys.effort` plugin under [0086](0086-required-components-and-plugins.md). The effort design is unchanged.

## Context

Effort affects request encoding, output capacity and provider continuation. A shortcut that only changes a request field would disagree with direct requests, history restoration and retries. [Pi's implementation](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/pi-effort.md) demonstrates the shared session concept; Mote needs ordered Rust ownership and replaceable Lua controls.

## Decision

Rust owns typed effort selection and capability resolution. The vocabulary is off, minimal, low, medium, high, xhigh and max; provider default means omission, not off. Expose only supported, meaningful levels for the exact route. Explicit unsupported choices fail before dispatch; restored preferences may normalize visibly, retaining the requested choice. Unknown routes remain usable at provider default.

Session changes append a host-owned `mote.effort` record and become effective after save confirmation. Freeze settings before step preparation; changes during a turn affect the next unprepared step, never an existing request or its retries. Snapshot and subscription expose pending, selected and active-request state. Cancellation and save reports remain processable while confirmation is pending. Model switching remains idle-only under [0084](0084-host-owned-model-selection.md).

Launch precedence is explicit CLI effort, branch-relative saved selection, exact-model preference, global preference, then application default. Default to medium on supported reasoning routes and provider default otherwise. Model switching prefers the target-model preference, then the current requested session choice. CLI effort applies only to initial activation, not subsequent resume/fork activation. Cycling and extension mutations are session-only; saving defaults is an explicit user operation that does not change the current selection.

Bundled Shift+Tab cycling uses ordinary public action registration and input precedence. Headless, slash and Lua controls share the same host operations. Direct-call overrides are isolated; calls without an override inherit a frozen active-target selection or another target's own defaults. Successful replies retain effective settings and compatible, versioned continuation data without turning it into displayed answer text.

Advertise a provider route only after offline encoding and reasoning/tool-continuation fixtures pass. Unknown support is not inferred from model names. Live service compatibility is a separate claim, never tested by unit or integration calls to a model.

## Consequences

Settings survive resume and forks without rewriting old histories; active changes preserve retry identity and cancellation. Replaceable controls and presentation do not bypass validation or persistence.

The cost is a request-boundary operation, more assistant-history metadata and provider-specific replay fixtures. An idle-only setting would be smaller but would disable the control while the agent is working. Thinking viewers, arbitrary provider JSON and cache-preserving configuration updates remain outside this delivery. See the [delivery plan](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/implementation/reasoning-effort.md) for progress and checks.
