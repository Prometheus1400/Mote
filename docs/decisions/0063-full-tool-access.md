# 0063. Run tools with full access by default

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

Mote should run available tools without interrupting the user for permission. A native approval workflow would add pending requests to the session and require clients to handle them. The [comparison with Pi, Codex and Claude Code](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/tool-approvals.md) shows how an extension can own that behavior when a user wants it.

## Decision

Give every available tool full access within its execution environment. Mote adds no built-in permission rules, approval prompts or bundled blocking checks. This applies to direct calls, nested calls including Code Mode, and MCP tools in both terminal and headless sessions.

An extension can use an [existing tool check](0008-extension-roles.md) to reject a call. If it wants confirmation, the extension handles the interaction and decides what to do when nobody can answer. The session has no approval queue or special approval response.

## Consequences

A valid `shell` call can change files or run commands without confirmation. Operating system permissions and external service authorization still apply. Rust continues to enforce [tool availability](0012-tool-availability.md), argument validation, registered extension checks and [cancellation](0018-rust-owned-cancellation.md).
