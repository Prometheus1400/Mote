# 0070. Implement the five default tools in Rust

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

The [original design](0058-bundled-coding-tools.md) put a Luau layer in every built-in call so users could customize behavior. The [extension review](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/extension-simplification.md) found that the shared tool registry already supplies that flexibility.

## Decision

Rust supplies the definitions and default implementations of `read`, `write`, `edit`, `shell` and `codemode`. None requires a Luau wrapper. Each can be replaced independently by a Luau tool through the same public contract. Native and Luau implementations share availability, checks, progress, outcomes and rendering hooks.

## Consequences

A plugin can change a diff view without replacing the editor. An editor that matches TOML sections can replace `edit` and reuse Rust’s checked file write. Modifying the native default itself requires a rebuild. Verify both kinds of customization with the [tool walkthrough](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/tool-system.md#bundled-coding-tools).
