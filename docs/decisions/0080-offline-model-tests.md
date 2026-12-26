# 0080. Keep unit and integration tests independent of live models

Status: Accepted
Date: 2026-12-21
Decision maker: Kaleb

## Context

A test that calls a model can spend money, depend on credentials and return different answers on each run. Even a fixture that normally stops before the network can accidentally call a provider when an expected reply is missing.

## Decision

Unit and integration tests never call a real LLM, including a locally running model. This applies to the agent loop, direct Luau requests, summaries, provider adapters and every frontend. Keep this true for ignored tests, optional features and CI.

Inject a scripted model for agent behavior. To exercise the provider adapter itself, inject a transport that captures requests and returns synthetic reply fragments. Fail on an unexpected request or exhausted fixture. Test credentials, token counts and model discovery use local fixtures too.

## Consequences

Workers can run the complete suite without accounts or inference services. [Provider tests](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/implementation/providers-and-shell.md) can establish how Mote handles supported inputs, interrupted streams and plan limits. They cannot prove that a provider currently accepts a login or request. Any manual use of a real account is separate from the suite and milestone acceptance.
