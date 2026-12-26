# 0036. Wait for the whole model response before dispatching tools

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

A model requests two edits. The first call looks complete, then the connection drops during the second. Starting the first edit early could save time, but the loop would have to reconcile an unfinished response with a file that may already have changed. The [source comparison](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/model-streams.md) traces both approaches in Pi and Codex.

## Decision

Stream text and tool previews immediately. The model layer must confirm that the entire response finished successfully before the loop dispatches any of its calls. An interrupted, truncated, failed or cancelled response runs no tools, even if an individual call looks complete.

The loop records the completed assistant message with the session, then sends calls through the existing checks in [request order](0009-code-mode-and-sequential-calls.md). The same rule applies to built-ins, extension tools, MCP and Code Mode.

## Consequences

The first tool waits for the remaining model output. In exchange, an interrupted generation leaves no tool effects from that attempt to reconcile. Parallel work inside a running Code Mode script is unchanged.

Once execution starts, an earlier edit can succeed even if a later tool fails. A model retry must never replay earlier tool execution. [Decision 0037](0037-bounded-model-retries.md) settles automatic retries. The exact retry count and backoff timing remain open.

When integrating providers, verify that a disconnect after the first complete call runs neither edit. On successful generation, verify that both calls pass through normal checks once in order.
