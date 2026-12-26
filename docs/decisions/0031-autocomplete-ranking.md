# 0031. Let one extension order autocomplete suggestions

Status: Accepted
Date: 2026-12-17
Decision maker: Codex, delegated by Kaleb

## Context

For `@config`, one extension prefers the exact match `config`. Another prefers the recently edited `config.toml`. If each sorts the list in turn, the last sort can undo the first. Users would need to understand the order in which extensions run to predict the first suggestion.

## Decision

Several extensions can contribute suggestions, filter results and add annotations. One selected Luau extension determines the final order of the remaining suggestions. Mote ships a default that works without configuration and uses the same [replacement contract](0008-extension-roles.md) as a user extension.

The [Rust composer](0026-composer-editing-behavior.md) owns the menu and applies the chosen edit. Ranking changes only the order. Each suggestion keeps its original edit.

## Consequences

An issue plugin can supply matches for `#42` without knowing how to rank the menu. Users who want exact matches and recency considered together need one ranking extension that combines both. If two extensions compete to own ranking, the host warns the user and names both.

[Experiment 03](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#03-inline-terminal-rendering) will check that replacing the ranking extension preserves suggestions and their edits. [Decision 0050](0050-composer-menu-input.md) settles popup key handling. The default ranking algorithm remains open.
