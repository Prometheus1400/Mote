# 0028. Keep extension communication local to one session

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

## Context

Work Dock might receive a delayed list of running agents just after the user switches sessions. Showing those rows in the new session could lead the user to stop the wrong agent. The [Pi checks](../../experiments/02-replaceable-services/README.md) show that a callback can resume after its subscription is removed.

## Decision

The extension host scopes [custom events and exported functions](0027-extension-communication.md) to the session that owns them. An event reaches only subscribers in that session. A caller can discover and invoke only that session’s exports. Mote provides no process-wide option for either mechanism. [Decision 0072](0072-session-extension-lifetime.md) clarifies that one session is active per process and session switching rebuilds the extension state, preventing cross-session callback retention.

## Consequences

Different sessions can use the same names independently. A [fork](0003-linear-history-and-forks.md) shares saved history through the fork point and establishes its own live subscriptions and exports. A late callback or result from the parent cannot update the child.

A dashboard spanning multiple sessions would need another way to gather data. This decision leaves open how many sessions can run in one process and whether work continues after a switch. [Experiment 02](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services) will check isolation when switching sessions and forking.
