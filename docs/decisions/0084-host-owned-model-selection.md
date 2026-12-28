# 0084. Keep conversation model selection host-owned

Status: Accepted
Date: 2026-12-24
Decision maker: Kaleb

Partly superseded by [0112](0112-no-model-choice-migration.md): a model choice saved outside an old JSONL session is no longer looked up.

## Context

The active conversation model affects every step, retries, and context budgeting. Allowing arbitrary extensions to alter it would make those coordinated settings depend on mutable plugin state. Model choice also needs to survive session resume without storing credentials in session history.

## Decision

Rust owns selection and route changes; the active model can change while the session is idle through `/models`. Extensions cannot change the conversation model, though they may make direct requests under [Decision 0064](0064-direct-model-requests.md).

At launch, route precedence is explicit CLI model, saved session selection, configured global default, then unconfigured. CLI and global-default choices do not append session records. A saved selection is a `mote.model` extension entry with `kind = "selected"` and `payload.selection = ModelKey`. Validate the key against the model catalog when selected. A runtime switch prepares the new route, appends the entry, waits for store confirmation, then installs the route and limits. If preparation, append, or confirmation fails, the prior route remains active. No history confirmation is required merely to activate a session.

Only when opening a legacy JSONL session with no saved selection, look up its old settings by both session ID and store-root scope. If present, append and confirm the corresponding `mote.model` entry, then clear the legacy setting. Do not migrate it on CLI override, from the global default, or for other backends. This model-settings migration does not convert history between storage backends.

## Consequences

Idle switches are durable and ordered with history; failed switches cannot leave the running route ahead of the confirmed session record. CLI overrides affect only that launch, while a global default applies only when no session selection exists.
