# 0026. Replace editing behavior over a shared Rust draft

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

## Context

A Vim extension needs to interpret several keystrokes as one command. In the [Pi check](../../experiments/03-inline-terminal-rendering/composer.md), changing the text inside quotes and typing its replacement took one undo. Pi’s Vim extension reaches into [private undo state](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/composer.md#pi-vim-supplies-a-command-interpreter) to achieve this.

## Decision

Rust owns the composer’s draft, cursor, selection, attachments, rendering and undo history. One selected Luau extension can replace how editing input is interpreted. It can consume a sequence, choose a range, group edits for undo or defer to ordinary editing. Vim modes, motions and repeat behavior can live entirely in the extension.

Other extensions can decorate the composer and hook into autocomplete independently of the selected editing behavior. Rust retains the shared completion UI and applies accepted edits to the same draft.

## Consequences

Switching editing behavior preserves the draft and its attachments. An extension that needs its own buffer and rendering engine falls outside this contract. The public editing operations must be expressive enough to implement the [Vim examples](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/composer.md#one-edit-one-undo) without accessing Rust internals.

[Experiment 03](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#03-inline-terminal-rendering) will test grouped undo and independent completion providers. [Decision 0031](0031-autocomplete-ranking.md) settles who orders suggestions. [Decision 0050](0050-composer-menu-input.md) lets the editor handle autocomplete keys or defer them to the menu.
