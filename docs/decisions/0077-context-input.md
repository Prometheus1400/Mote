# 0077. Mix history references and new messages in model input

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

In the [README edit](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/context-and-session-store.md#follow-one-edit), a context manager might summarize earlier work and keep the last edit verbatim. Reconstructing every message in Luau would make each manager responsible for preserving call IDs and provider metadata. References alone would leave no place for summaries or retrieved passages.

## Decision

The selected context manager returns one ordered list. Each item is a reference to an entry or range in the supplied history view, or a new provider-neutral message with a role and content. A manager may use either form exclusively.

Rust resolves references against that same session and history boundary, preserving call IDs and the original entries’ metadata. The model adapter handles provider formatting and uses only metadata compatible with its target. Constructing a message for a request does not append it to session history.

## Consequences

An extension can build a request entirely from its own index or reuse original messages alongside new material. The [bundled summary policy](0044-bundled-compaction.md) remains optional for replacements. [Rust supplies the budget](0078-request-budget.md). Exact Luau syntax remains open.

Check the [mixed example](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/context-and-session-store.md#what-the-manager-returns) with a scripted model. Verify the edit and result retain their shared ID, the new summary appears once and a fork before the edit cannot reference the later call or result.
