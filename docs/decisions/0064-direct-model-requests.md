# 0064. Let Luau extensions request a model response directly

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

The [bundled context manager](0044-bundled-compaction.md) may need a summary while the agent loop is waiting for model input. Starting another ordinary turn would ask the same manager to prepare input again. A dedicated Rust summarizer would tie the public capability to one use. [Pi’s custom compaction example](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/model-access.md#pi) shows how an extension can supply its own prompt and consume the response.

## Decision

Expose one public model request operation to bundled and user Luau extensions. The caller supplies the instructions and input for a configured model. Rust handles provider communication, authentication, cancellation and usage accounting. The extension receives the completed response and available usage, or a failure or cancellation.

Requests default to the active conversation model. An extension can name another configured model for one request without changing the conversation model. If the selected model is unavailable, Rust returns an error. Only the extension decides whether to try another model.

The request adds no implicit session history, project prompt or tools. It starts no agent turn, dispatches no tools and runs no completion checks. The caller decides what to save.

## Consequences

A context manager can choose a cheaper model for summaries without risking an automatic switch to a more expensive model. It can save a successful summary under [its own namespace](0043-bundled-context-summaries.md). A title extension can use the same operation without adding an assistant reply. Replacement managers can skip model calls entirely.

[Decision 0065](0065-provider-authentication.md) covers authentication. [Provider configuration, model discovery, context budgets and retries for these requests](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/model-access.md#model-selection-and-authentication) remain open. This decision adds no subagent runtime.
