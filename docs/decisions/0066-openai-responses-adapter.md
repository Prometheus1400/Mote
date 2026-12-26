# 0066. Use a dedicated OpenAI Responses adapter

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

ChatGPT is Mote’s first subscription target. The [source review](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/chatgpt-plan.md) found two gaps in the shared crate’s OpenAI adapter. Its default tool declarations do not fit the plan’s request format, and it drops the error code on a failed response. Running Codex app-server would put another agent’s thread and turn interface between Mote and the model.

## Decision

Use [approach B](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/chatgpt-plan.md). The Rust model layer owns one OpenAI Responses adapter for both API keys and Sign in with ChatGPT. Use a shared provider crate for other providers.

The adapter translates Mote’s prepared input and tools into a request the selected connection supports. It returns streamed output, call IDs, usage when available and a terminal outcome. It preserves provider error codes so callers can distinguish a plan limit from a temporary failure.

## Consequences

Mote maintains one additional adapter. The loop and [direct Luau requests](0064-direct-model-requests.md) share it. A summary can use the signed-in account without starting a turn. On an edit, Mote still [waits for the complete response](0036-whole-response-before-dispatch.md) before dispatching tools.

[Decision 0067](0067-explicit-billing-switch.md) covers ChatGPT usage limits. The [Rust libraries](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/source-map.md#rust-stack) and credential storage remain open. The integration has not been tested with a live account.
