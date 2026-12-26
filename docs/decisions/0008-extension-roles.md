# 0008. Let extensions observe, influence and implement

Status: Accepted
Date: 2026-12-16
Decision maker: Kaleb

## Context

A counter, a file protection plugin and a replacement editor can all participate in [one edit](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/replaceable-services.md#follow-one-edit). Treating every registration as a replacement would make those plugins compete. Treating every registration as a listener would leave it unclear which plugin performs the edit.

## Decision

An extension can combine three roles through the same facilities available to bundled defaults.

- **Observe.** Multiple listeners can react to an outcome. Their return values leave it unchanged.
- **Influence.** A component asks for input before it decides. For tool calls, any check can block execution.
- **Implement.** One selected implementation serves each exclusive responsibility, such as a named tool or the active context manager.

Warn the user when extensions compete for an exclusive role. Identify the role and both extensions. Multiple listeners or checks can coexist.

## Consequences

Changing the editor leaves independent checks and observers in place. An extension can also contribute UI while using these same roles. The [component map](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/replaceable-services.md#where-each-decision-belongs) is a draft. [UI composition](0021-components-and-styled-lines.md) and [shortcut conflicts](0023-shortcut-precedence.md) have dedicated decisions. [Decision 0042](0042-select-replacements.md) settles how to resolve competing implementations. Hook ordering remains open.

[Experiment 02](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services) will check replacement, observation, blocking and registration warnings together.
