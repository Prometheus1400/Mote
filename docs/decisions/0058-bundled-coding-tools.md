# 0058. Bundle five replaceable coding tools

Status: Superseded by [Decision 0070](0070-native-tool-defaults.md)
Date: 2026-12-20
Decision maker: Kaleb

## Context

A fresh installation should be able to inspect a project, change it and run checks. The [Pi and Codex comparison](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/coding-tools.md) shows why editing behavior belongs in an extension. Given the same repeated line, one editor might ask for more context while another can use the surrounding section to pick a target.

## Historical decision

This records the original Luau-first rationale. Decision 0070 makes the five bundled tools native Rust defaults while keeping each replaceable by Luau.

## Decision (superseded)

Ship `read`, `write`, `edit`, `shell` and `codemode` as [bundled Luau tools](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/tool-system.md#bundled-coding-tools). Luau defines each tool’s behavior and model-facing interface. Rust checks and dispatches calls. It provides file operations, process execution and the JavaScript runtime.

For `edit`, Luau chooses the match and builds the replacement. Rust reads the file, checks that the original text still matches and writes the update. The model sees one tool result.

## Consequences

Users can replace a tool through the same registration and [availability rules](0012-tool-availability.md) as any other extension. A different editor can reuse the checked write. The exact matching rules and argument schemas remain open.

The shell can run installed search commands. Dedicated search tools and interactive shell sessions can wait.
