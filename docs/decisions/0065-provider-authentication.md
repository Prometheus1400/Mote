# 0065. Support API keys and subscription sign-in in Rust

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

Kaleb wants to use an existing subscription as well as API keys. A user who signs in once should be able to run a coding turn and let a Luau extension summarize history with the same account. [Pi and Codex](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/model-access.md) illustrate how account access and model selection can be separate choices.

## Decision

Mote must support both API keys and subscription sign-in. The Rust model layer manages credentials for the agent loop and [direct Luau requests](0064-direct-model-requests.md). Extensions select a configured model. The model API exposes neither credentials nor hooks for implementing sign-in.

## Consequences

A context manager can use the conversation model without knowing how the user signed in. If it selects a different model, Rust resolves access for that model’s provider.

Evaluate subscription access separately for each target provider. [Decision 0066](0066-openai-responses-adapter.md) covers ChatGPT. The [crate experiment](../../experiments/04-rust-reuse/README.md) confirmed that `genai` compiled. It made no authenticated requests. Other providers, credential storage and the choice of Rust crates remain open.
