# 0059. Configure the prompt builder independently of the context manager

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

Switching to a context manager that retrieves selected passages should leave the project’s test instructions and the active editor’s usage guidance available. Making each manager gather those instructions would duplicate work and make it easy to lose guidance. The [Pi and Codex comparison](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/instructions.md) shows how tool guidance can follow tool selection and how instructions can travel separately from callable definitions.

## Decision

The session calls a configurable Luau prompt builder. The bundled builder gathers base instructions, project guidance and guidance for the [selected tools](0042-select-replacements.md). The session gives the result and a history reader to the [selected context manager](0043-bundled-context-summaries.md).

The manager can use, adapt or omit any of those instructions when preparing model input. The loop pairs that input with callable definitions from the tool system. The tool system enforces [availability](0012-tool-availability.md) independently of prompt wording.

## Consequences

Users can replace either the prompt builder or the context manager independently. A manager with its own instruction sources may receive guidance it discards. [Decision 0062](0062-guidance-defaults.md) sets the bundled discovery defaults. Prompt wording remains open.
