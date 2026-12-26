# 0043. Store bundled summaries in history and keep context strategies independent

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

The bundled manager needs to recover summaries after resume and know which summaries a fork inherits. A different manager may retrieve original passages from an external index or maintain its own compressed representation. Running the bundled strategy first would impose unnecessary work and a data format on every replacement.

## Decision

The bundled context manager appends summaries under its own namespace using the [ordinary extension history contract](0004-extension-history-entries.md). Original entries stay intact. A summary follows the same [fork boundary](0003-linear-history-and-forks.md) as any other entry.

Only the selected context manager prepares model input. Replacements may ignore bundled summaries, keep state in a separate store or external index, or use no summaries at all. Mote must not run bundled compaction or assemble a full conversation as a prerequisite. A replacement can use the existing [session store](0002-separate-context-and-storage.md) or supply its own implementation of that separate contract.

## Consequences

The bundled manager can recover its summaries using ordinary history reads. Other managers own the validity and recovery of any state they maintain. All managers must respect the requested session and history boundary, including when reusing external state.

[Implementation checks](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/context-and-session-store.md#checks-for-implementation) should verify that a manager with an independent index can prepare a request without the bundled manager or its summary format.
