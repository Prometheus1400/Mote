# 0069. Apply existing replacement rules to command names

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

A plugin might want `/fork` to create a Git worktree alongside the child session. Reserving built-in names would require a second command. Requiring a special override setting would give commands different rules from tools and other replaceable behavior.

## Decision

Adopt [option C](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/command-routing.md#can-an-extension-replace-a-built-in). Each name in the [shared command registry](0068-shared-command-registry.md) is an exclusive role under [Decision 0042](0042-select-replacements.md), including built-in names.

Honor an explicit owner in `init.luau`. Otherwise, keep the built-in when there are no replacements and activate a sole replacement automatically. If several replacements compete, warn the user with the command name and competing owners. Keep the [built-in when available](0071-plugin-specs.md) until the user selects one. Load order never decides.

## Consequences

With the worktree plugin as the only replacement, typing `/fork` and invoking `fork` by name from a script both reach the plugin. It can ask the session to [create a child](0003-linear-history-and-forks.md) and add its own worktree step. The session still owns fork history and lineage.

Enabling a plugin can change an existing script’s behavior. Users who need a stable command can select its owner in advance. Command discovery, argument completion and dispatch all use the selected registration.
