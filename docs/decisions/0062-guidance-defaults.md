# 0062. Discover guidance once per session and read skills on demand

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

Project instructions apply across tasks. A release procedure may matter only once in a long session. The [Pi and Codex comparison](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/project-guidance.md) shows how to give the model a list of skills while keeping their full text out of unrelated requests.

## Decision

The [two bundled Luau extensions](0061-project-guidance.md) discover guidance once per session and refresh it on [idle reload](0015-idle-only-reload.md).

- Load global instructions first, then `AGENTS.md` files in order from the project root down to the working directory.
- Discover skills in user and project `.agents/skills` directories. The bundled prompt lists each skill’s name, description and path.
- When a skill applies, the model requests its `SKILL.md` through the [ordinary `read` tool](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/tool-system.md#bundled-coding-tools). The selected reader and normal tool checks apply.

## Consequences

Later steps reuse the instructions and catalog. After adding a skill, reload to refresh the catalog and autocomplete. The catalog limits how much text reaches the model. Discovery may still read an entire file to parse its metadata.

Users can change either discovery policy independently. Project trust and explicit skill invocation remain open.
