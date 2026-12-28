# 0113. Treat Mote's own rows as widgets

Status: Accepted (2026-12-27)
Date: 2026-12-27
Decision maker: Kaleb

## Context

[0025](0025-working-and-queue-widgets.md) made the working row and the queue ordinary widgets. The rows that Rust draws, for the queue and for the wait before a retry, had stayed outside. They went away when any plugin registered a view with the ID `queue` or `spinner`, even when that view failed or the layout hid it. Those IDs also decided which view got data.

## Decision

- Mote's rows are the views `mote/queue` and `mote/retry`. Placement, order and visibility work as for the views of plugins. An `order` without `"*"` hides them like any other.
- A view asks for data by name. Asking gives it no claim on anything.
- A plugin can suggest that a view starts hidden. The user's layout wins. The suggestion ends when the plugin is unloaded or its setup fails.
- Hiding and failing are different. A hidden view stays hidden. A view that fails to draw shows one row with the error in its place.

Alternatives:

- **A view declares what it replaces**, with the native row as its fallback. That needs an owner and a winner when two views replace the same one, and ties two views together for one feature.
- **Only the user's layout hides views.** Installing `mote.queue` would show the queue twice until the user hid one.
- **Suggestions through `mote.widgets`.** They would not work without that plugin.

## Consequences

When a plugin's list of the queue fails, the messages are not on screen until it draws again. They still wait and are still sent. Existing layouts that name every view have to add Mote's to show them.
