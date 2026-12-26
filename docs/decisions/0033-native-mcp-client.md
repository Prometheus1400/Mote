# 0033. Make the MCP client a native tool source

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

A user may want to hide certain server tools, block a call or customize its display. These are [tool and UI extension roles](0008-extension-roles.md). A separate Luau client would require either implementing the protocol in Luau or maintaining a second interface to a Rust client.

## Decision

The tool system owns a native Rust Model Context Protocol (MCP) client. Rust manages connections, discovers server tools, translates calls and results, and handles cancellation and cleanup. The agent loop uses the ordinary tool contract. No Luau plugin is required to connect to a server or call its tools.

Luau extensions can filter exposure, check calls, render results and provide management UI. Direct calls and Code Mode use the same [availability rules](0012-tool-availability.md) and checks. A blocked call never reaches the server.

## Consequences

Replacing the protocol client itself requires a Rust change. The [source guide](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/source-map.md#mcp-client) identifies the SDK to evaluate and the relevant Pi code. Server configuration, connection timing and exposure presets remain open. [Experiment 02](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services) will check the shared dispatch path.


Tool namespacing and shared exposure filters are settled by [Decision 0073](0073-tool-exposure-and-children.md).
