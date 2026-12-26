# 0050. Let the selected editor handle autocomplete keys

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

With suggestions open, Escape can mean dismiss the menu, leave Vim Insert mode or interrupt a turn. The [Pi and Neovim checks](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/input-routing.md) show different ways to combine those actions. If the menu always consumes Escape first, a Vim extension needs another key to finish editing.

## Decision

While the composer has focus, its [selected editor](0026-composer-editing-behavior.md) can inspect whether the menu is open and whether a match is selected. It can handle a key and request navigation, acceptance or dismissal, or defer the key unchanged to the standard menu controls. Rust owns the menu and applies the selected edit. [Suggestion providers and ranking](0031-autocomplete-ranking.md) stay independent of key handling.

A locally handled key ends dispatch. Closing the menu cannot send that same Escape on to interrupt the running turn.

## Consequences

A Vim extension can leave Insert mode and dismiss suggestions together. It can also defer Escape to dismiss only the menu. The [frontend example](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/frontend.md#composer-input) illustrates one policy. [Decision 0051](0051-interrupt-shortcut.md) makes Interrupt an ordinary global action. [Decision 0052](0052-input-precedence.md) gives the focused editor a chance to handle input before global shortcuts. The default Interrupt key remains open.
