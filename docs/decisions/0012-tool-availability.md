# 0012. Make tools available inside and outside Code Mode by default

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

## Context

An extension author may want to expose an operation only to scripts or keep it out of scripts entirely. A one-way opt-out covers only the second case. Requiring explicit registration for each setting adds work for every ordinary tool.

## Decision

Each tool can restrict where it runs. Bundled and plugin tools share the same default. [Decision 0073](0073-tool-exposure-and-children.md) further makes Code Mode unavailable inside Code Mode, including indirectly through another tool.

| Tool availability | Outside Code Mode | Inside Code Mode |
| --- | --- | --- |
| Everywhere (default) | Yes | Yes |
| Code Mode only | No | Yes |
| Outside Code Mode only | Yes | No |

The tool system applies configured exposure filters consistently to every source, including MCP, for both direct definitions and Code Mode bindings, then rechecks at dispatch ([Decision 0073](0073-tool-exposure-and-children.md)). A script-only tool is absent from the model’s direct tool list. Requesting it directly by name still fails before its implementation runs. The reverse applies to tools excluded from scripts.

## Consequences

An ordinary plugin can [call other tools](0010-nested-tool-calls.md) outside Code Mode. Nesting alone does not make a call a Code Mode call. Every available tool still goes through the [usual checks](0008-extension-roles.md).

[Pi’s self-exclusion](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/code-mode.md#pi--a-tool-calling-other-tools) illustrates one use for excluding a tool from scripts. [Experiment 02](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services) will check both directions.
