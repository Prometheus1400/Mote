# 0052. Route direct input between local and global shortcuts

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

A Vim extension may use `Ctrl+F` in Normal mode and leave it available for global search in Insert mode. The [shortcut rules](0023-shortcut-precedence.md) establish priority among named actions. The editor also needs to interpret a key according to its current mode.

## Decision

The Rust frontend routes each key in this order. It stops as soon as the key is handled.

1. **Local shortcuts.** Check named bindings on the focused component.
2. **Direct input.** Offer the key to the focused component. In the composer, the selected editor can handle it or defer to the [autocomplete menu](0050-composer-menu-input.md).
3. **Global shortcuts.** Check global bindings, including [Interrupt](0051-interrupt-shortcut.md).
4. **Default behavior.** Apply ordinary input behavior such as typing or submitting the prompt.

At either shortcut stage, a tie between applicable bindings stops dispatch. Warn about the conflict and invoke nothing. Only the focused component can receive direct input.

## Consequences

An explicit local binding wins in both Vim modes. Without one, the editor can consume a key in one mode and defer it in another. A pending Vim command can consume Enter before ordinary submission. A handled Escape cannot also interrupt a turn. See the [worked examples](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/frontend.md#input-precedence).
