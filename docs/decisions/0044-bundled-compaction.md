# 0044. Bundle automatic and manual compaction in Luau

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

Long conversations can exceed the model’s input budget. The bundled manager should keep recent work available in full and let users make room before starting another task.

## Decision

Implement the bundled context manager as a replaceable Luau extension. It compacts automatically as the conversation approaches the model’s context limit. Users can also request compaction with `/compact`.

Summarize older conversation and retain recent messages verbatim. Append the summary under the manager’s [own namespace](0043-bundled-context-summaries.md). Keep the original entries accessible for inspection and forks.

## Consequences

Only the selected manager prepares context. A replacement can set its own policy or skip summarization entirely. Neither trigger invokes the bundled manager behind a replacement.

The automatic threshold and amount of recent history to retain remain implementation choices. [Implementation checks](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/context-and-session-store.md#checks-for-implementation) cover both triggers and preservation of the original conversation.
