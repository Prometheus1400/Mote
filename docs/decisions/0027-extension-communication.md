# 0027. Support custom events and exported functions

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

## Context

A Vim extension can announce a mode change to any interested listeners. Work Dock has a different need. When it opens after two agents have started, it needs their current state. To stop one agent, it needs an answer from that agent’s owner.

The [Pi checks](../../experiments/02-replaceable-services/README.md) showed that a helper collecting replies through events could miss a delayed answer or pick a different provider when registration order changed.

## Decision

Luau extensions can publish custom events and subscribe to events from other extensions. They can also explicitly export named functions for other extensions to call. An event announces a change. A function call targets a provider and returns a result or an error.

The extension host tracks subscriptions and exports, identifies competing claims on [exclusive roles](0008-extension-roles.md) and removes stale registrations on [reload](0014-shared-luau-runtime.md). Each extension owns the state and behavior it shares. Exporting a function alone gives neither the model nor Code Mode access to it.

## Consequences

Work Dock can read current rows through an exported function and subscribe to changes. Another extension can query the same provider in a headless session. Callers can distinguish a missing provider from a provider that reports no active runs.

This avoids implementing a reply protocol for each question or adding a separate request router inside the shared VM. [Decision 0028](0028-session-local-communication.md) sets the session boundary. [Decision 0029](0029-queued-custom-events.md) sets delivery timing. [Decision 0030](0030-host-managed-provider-discovery.md) lets callers discover providers by capability. [Experiment 02](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services) will check late results, conflicts and cleanup.
