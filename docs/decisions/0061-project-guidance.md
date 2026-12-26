# 0061. Discover project instructions and skills in separate Luau extensions

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

A team might keep its skills in a shared directory while using ordinary `AGENTS.md` files in each repository. The [Pi and Codex walkthrough](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/project-guidance.md) shows how instruction files and skills can follow different search rules.

## Decision

Bundle two independently replaceable Luau extensions.

- The project instructions extension chooses which instruction files apply and in what order. It contributes their text to the [prompt builder](0060-prompt-contributions.md).
- The skills extension chooses where to look for skills and which entries to list. It contributes the catalog to the builder and offers the same skill names to [autocomplete](0031-autocomplete-ranking.md).

Rust provides directory traversal, file reads and skill metadata parsing through the public extension interface. Each extension owns its discovery rules. Discovering a skill document does not run its scripts or register a Luau plugin.

## Consequences

Users can change skill discovery without changing project instructions, the prompt builder or the context manager. The builder still chooses which contributions to include.

[Decision 0062](0062-guidance-defaults.md) sets the bundled search boundaries, loading and refresh behavior. Project trust and explicit skill invocation remain open.
