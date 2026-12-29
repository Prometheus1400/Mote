# 0122. Connect MCP servers behind the terminal

Status: Accepted; partly supersedes [0095](0095-mcp-failures.md)
Date: 2026-12-29
Decision maker: Kaleb

## Context

Mote connected every MCP server before it opened. [Each may take](0095-mcp-failures.md) 10 seconds to initialize and 10 to list its tools, so one slow or hanging server held the terminal back for up to 20 seconds, although nothing could use its tools yet.

## Decision

The terminal opens at once and each server connects in a task of its own. A step waits until no server is connecting before it lists its tools. A headless run still waits at startup. How it [looks and behaves](../design/tool-system.md#mcp-servers) is in the design.

## Alternatives

- **Offer whatever has connected, and add tools as they come.** The first prompt would not wait, but whether the model could use a server would depend on timing, a `--prompt` run would be unreliable, and a changed tool list makes the provider's prompt cache useless.
- **Wait only when the model calls a tool of a server.** The model has to be told of a tool before it can call it, which takes the list that the connection gives.
- **Cache each server's tool list.** The first step would not wait, at the cost of a cache that can be wrong about what a server offers.

## Consequences

A hanging server delays the first reply instead of the start. A plugin that reads the tools or calls one before the first step may not find a server's yet. Failures are told as warnings after the terminal is up, not among its first lines. This replaces what 0095 says about a delayed start.

Checks: `tests/program_terminal.rs`, `tests/mcp_startup.rs` and the tests in `src/tools/mcp/hub.rs`.
