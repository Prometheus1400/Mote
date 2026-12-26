# 0024. Let a Luau extension order a widget area

Status: Accepted
Date: 2026-12-17
Decision maker: Codex, delegated by Kaleb

## Context

A meta widget can arrange any children that opt in. That works well for Work Dock, where providers share selection and navigation. It leaves a gap when a user wants an unrelated widget between two of those children.

In the [local Pi setup](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/ui-layout.md#local-pi-extensions), the goal and working indicator declare placement roles. The PR and stock widgets know nothing about those roles. Composer Layout still places them between the goal and working indicator by reaching into Pi’s component tree.

## Decision

Widgets register independently with a Mote area. One selected Luau extension can arrange that area’s contributions, including widgets it has never seen before. The bundled default uses the same [replacement contract](0008-extension-roles.md). A widget can still compose its own children privately and appear as one contribution.

The layout extension decides order. Each widget owns its content and behavior. Rust owns registration, available space, drawing, focus and mouse targeting. Reordering must preserve widget identity. Updating content alone must preserve position.

## Consequences

A user can change the order without changing widget authors’ code. The host needs stable widget identities and a way to keep unknown contributions visible. The layout extension has no reason to inspect another widget’s internal tree.

[Experiment 03](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#03-inline-terminal-rendering) will check an independent widget across updates and layout changes. [Decision 0025](0025-working-and-queue-widgets.md) places working status and queued input above the composer by default. The exact ordering API remains open.
