# 0016. Continue loading extensions and block sessions missing a required component

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

Clarified by [0086](0086-required-components-and-plugins.md): that record defines which components are Required. This rule is unchanged.

## Context

A syntax error in a review plugin should leave unrelated tools usable. If the failed plugin supplies the store for an existing session, switching to a default store could make its history appear empty.

## Decision

On startup or [reload](0015-idle-only-reload.md), the extension host reports the failed extension’s name and error, discards its pending registrations and continues loading the others. Only successful registrations participate in [conflict checks](0008-extension-roles.md).

When opening a session, the session runtime checks that its required components are available. If one is missing, identify it and refuse to open that session. Never silently substitute a different backend. Other sessions can open if their own requirements are met.

## Consequences

The host can finish loading even if a particular session cannot open. Discarding registrations does not undo external effects of initialization. Recovery after a backend fails during an active turn remains open.

[Pi’s loader](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/extension-runtime.md#pi-separates-loading-from-live-actions) informed the registration behavior. [Experiments 01 and 02](../../experiments/README.md) cover partial registration and a missing session store.
