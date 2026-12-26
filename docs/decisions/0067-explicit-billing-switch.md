# 0067. Require an explicit switch to API billing

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

The [OpenAI adapter](0066-openai-responses-adapter.md) can reach the same model through a ChatGPT plan or an API key. Retrying a [plan limit](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/chatgpt-plan.md#what-the-provider-requires) with a configured key could incur unexpected charges.

## Decision

When ChatGPT reports a usage limit, Mote reports the limit and leaves the selected connection unchanged. Only the user can switch that work to API billing. This applies to the agent loop and direct Luau requests.

## Consequences

[Retries for transient failures](0037-bounded-model-retries.md) stay on the same connection. A confirmed plan limit stops retries. An extension receives the error and can still [choose another configured model](0064-direct-model-requests.md) for a separate request. Model selection grants no automatic billing fallback.
