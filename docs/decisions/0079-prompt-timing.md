# 0079. Collect prompt contributions once per agent step

Status: Accepted
Date: 2026-12-20
Decision maker: Codex, delegated by Kaleb

## Context

A test can fail halfway through one user turn. A review plugin should be able to change its advice before the next model response. Running the plugin again on every network attempt could give a retry different instructions. [Pi and Codex](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/instructions.md#when-instructions-change) separate stable guidance from work done closer to generation.

## Decision

Once per agent step, the session collects [extension contributions](0060-prompt-contributions.md) and calls the configured prompt builder. Use the tools selected for [that step’s budget](0078-request-budget.md). Pass the assembled guidance to the context manager, which can keep, adapt or omit it. Collect fresh contributions on the next step, including after tools run in the same turn.

[Transient retries](0037-bounded-model-retries.md) reuse the prepared input and tool definitions. They skip contributors, prompt assembly and context selection. [Direct Luau requests](0064-direct-model-requests.md) still use only the caller’s input.

## Consequences

Keep expensive discovery separate. The bundled plugins [reuse project instructions and the skill catalog](0062-guidance-defaults.md) until idle reload or a new session. A change after prompt collection can influence the next step.

Check with a scripted test failure and one dropped connection. The next step should include the plugin’s updated guidance. Its retry should send the same input without invoking the plugin again or rescanning project files.
