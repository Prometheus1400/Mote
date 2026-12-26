# 0022. Scope UI actions to the focused component by default

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

## Context

A user should be able to open [Work Dock](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/ui-components.md#which-actions-are-available) from the composer. Once the dock is open, typing `x` in a draft must be safe even if the dock uses that key to stop a task. Visibility alone tells Mote too little about where to send input.

## Decision

Extensions register named actions. An action is local to its component by default and available while that component has focus. An extension can explicitly declare a global action such as **Open Work Dock**.

The Rust frontend owns focus and shortcut routing. Luau implements the action. A focused component can also opt into direct key events for custom input. Registering a global action gives the extension access to that action alone. Only the focused component can receive direct key events.

When registered bindings compete in the same context, warn the user and identify the shortcut and competing extensions. Two lists that can only take focus separately can both bind Enter without a warning.

## Consequences

Mote can discover and remap named actions. A custom filter can still interpret individual keys. The frontend must track which bindings apply as focus changes. [Experiment 03](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#03-inline-terminal-rendering) will check focus changes and conflict warnings.

[Decision 0023](0023-shortcut-precedence.md) settles which registered binding wins. [Decision 0051](0051-interrupt-shortcut.md) keeps Interrupt overridable. A command palette remains open.
