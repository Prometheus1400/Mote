# 0078. Rust calculates the request budget

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

An extension can enable dozens of MCP tools without adding a single chat message. Their definitions still consume input space. [Provider limits, preflight counts and reported usage](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/request-budget.md) answer different questions, and their availability varies by connection.

## Decision

Rust calculates the space available to the selected context manager for each model request in the agent loop. Account for the selected model and connection, the intended output reserve, the tool definitions the loop will actually send and provider formatting overhead. Give the manager the remaining budget and a token estimator for its [proposed input](0077-context-input.md).

The manager decides how to divide this space among instructions, history, summaries and retrieved content. Count instructions only as included by the manager. The loop uses the same model and tool definitions when sending the request.

## Consequences

A replacement can change its retrieval or compaction strategy without implementing provider accounting. An estimate can be wrong. A provider can still report [context overflow](0076-implementation-defaults.md). The estimator, reserve size and use of optional provider counting endpoints remain implementation choices.

Check the same conversation with two different tool sets. The larger set should leave less room for the manager and the submitted definitions should match those used for budgeting.
