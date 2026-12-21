# 0073. Filter all tool sources and finish Code Mode children

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

A server may advertise `edit` and a script may return before a child write finishes. The [tool system](../design/tool-system.md) must make tool identity and completion predictable across call paths.

## Decision

Always qualify MCP names with their server, for example `github__edit`. Keep the source and original name with the registration. Advertising an MCP tool never implicitly replaces a local tool.

Configuration and Luau extensions can filter native, extension and MCP tools dynamically. Apply the same availability rules when listing definitions, exposing JavaScript bindings and dispatching calls. [Full access](0063-full-tool-access.md) remains the default for available tools.

Expose `codemode` only outside Code Mode. [Descendants inherit the restriction](0039-inherit-code-mode-availability.md), including calls through Luau. When JavaScript returns, close admission and wait for every admitted child before completing the parent. Cancellation still follows the [grace period](0032-cancellation-grace-period.md).

## Consequences

An unawaited write cannot race the next direct tool after a successful script return. Preserve [one parent result and inspectable children](0038-nested-tool-visibility.md). Check a filtered server tool from both paths, an indirect recursive invocation and a script returning during a held write.
