# 0117. Look for a new release once a day

Status: Proposed
Date: 2026-12-28
Decision maker: Kaleb

## Context

Mote comes from an installer and not from a package manager, so nothing tells people about a new release. During the beta, releases are frequent and fix a lot. Until now Mote made no request that the user had not asked for, and [0110](0110-model-context-sizes.md) turned down fetching the model list at startup.

Kaleb agreed on 2026-12-28 to add a daily check and `mote update` to `v0.1.0`, with the check on by default and a way to turn it off.

## Decision

- When the terminal opens, Mote asks GitHub which release is the newest, at most once a day. If it is newer than this Mote, one line says so.
- The request says nothing about the user, the project or the version in use. Startup does not wait for it, and trouble goes to the log only.
- Headless mode never asks.
- **Nothing is installed until the user runs `mote update`.** It replaces only a program that came from a release. For one built from source it prints the command.
- `MOTE_UPDATE_CHECK=off` stops the check.

Alternatives:

- **Off by default.** Those who most need to hear about a fix would not know there is a check.
- **Update automatically.** An update can break saved sessions and plugins during the beta, so the user picks the moment.
- **A key in `settings.json`.** Mote rewrites that file, so a manual edit can be lost ([0099](0099-configured-endpoints.md)).

## Consequences

GitHub sees one request a day from the address of each user. Unlike the model list, the answer changes nothing about how Mote works.
