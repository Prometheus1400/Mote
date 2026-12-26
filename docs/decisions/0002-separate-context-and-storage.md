# 0002. Separate context management from session storage

Status: Accepted
Date: 2026-12-16
Decision maker: Kaleb

## Context

The [source comparison](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/history-and-context.md) shows a cost of handing extensions a prepared message list. Pi’s standard CLI builds that list even when an extension replaces it. A single combined backend could avoid that work, but requiring one would couple two choices that Mote users should be able to make separately.

## Decision

Use separate, replaceable contracts for session storage and context management. The store saves and retrieves session history. The context manager chooses what history to read and how to prepare model input. Mote can provide history access without first assembling a complete conversation. One extension may implement both contracts and share data internally.

## Consequences

An extension can reuse earlier context and request only changes. A simpler extension can still request the full conversation. The contracts must identify which branch and results are visible to a request.

Separate contracts do not guarantee that an existing session can move between backends. [Decision 0016](0016-extension-load-failures.md) covers missing components at session open.

In [experiment 02](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services), swap each implementation independently and check how much history a warm request reads. The experiment remains unrun.
