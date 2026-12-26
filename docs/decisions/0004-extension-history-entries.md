# 0004. Allow extensions to append namespaced session entries

Status: Accepted
Date: 2026-12-16
Decision maker: Kaleb

## Context

A checklist extension needs to recover the list as it stood when a conversation forked. Saving only the latest list loses that information. [Pi’s todo example](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/state-recovery.md#pi-cli--save-a-complete-value-in-history) shows how an extension can restore a complete list from a recorded value.

## Decision

Extensions can append arbitrary data under their own namespace to the same ordered history as messages and tool results. Each entry follows the [usual history rules](0003-linear-history-and-forks.md). It stays immutable, and a fork inherits it if it falls at or before the fork point.

The extension defines what its data means. It can read the most recent complete value or reconstruct state from individual changes. Saving an entry does not automatically send it to the model. The [context manager](0002-separate-context-and-storage.md) decides what to include.

## Consequences

Extensions can recover earlier state without requiring Mote to understand each extension’s data or enforce event sourcing. Each extension must be able to interpret its earlier records. The exact API and the need for a separate mutable session store remain open.

In [experiment 02](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services), reopen the parent and a fork taken before task completion. Verify that only the parent sees the completion and that each extension can distinguish its own entries.
