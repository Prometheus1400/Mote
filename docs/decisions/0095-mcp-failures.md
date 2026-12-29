# 0095. Contain MCP server failures

Status: Accepted; partly superseded by [0122](0122-background-mcp-connections.md)
Date: 2026-12-26
Decision maker: Kaleb, who delegated this review to Claude

## Context

One server that failed to start stopped Mote from opening, and one that never listed its tools hung the launch. An image in a result was dropped without a word, or reached the model as base64. A call cancelled after it was sent was recorded as cancelled, although the server may have carried it out.

## Decision

- Servers start together. One that fails is left out, and one line says why. Starting and listing tools are each limited to 10 seconds. Tool calls have no limit.
- Ctrl+C or SIGTERM during startup stops every server already started.
- Each image, audio or binary block becomes a short note with its type and size. The payload is never passed on.
- A call cancelled before it is sent is cancelled. After it is sent, Mote tells the server to stop and waits half of the [cancellation grace](0032-cancellation-grace-period.md) for an answer. Without one, the outcome is unknown. The other half leaves time for a Code Mode or workflow parent to record its own outcome.

## Consequences

A hanging server still delays the start by up to 20 seconds. A left-out server is not retried until Mote restarts. The model learns that an image exists but cannot see it. A connection that drops during a call, without a cancel, is still recorded as failed.

Checks: `tests/mcp_startup.rs`, `tests/nested_tools.rs` and the tests in `src/tools/mcp.rs`.
