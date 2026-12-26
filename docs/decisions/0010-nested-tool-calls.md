# 0010. Let running tools call other tools

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

## Context

A plugin’s `review_changes` tool might call `diff` and then `read`. Replacing the reader should affect both the reviewer and Code Mode. Giving only Code Mode this ability would force the reviewer to duplicate file access or run a script. Giving every event listener the same ability would let an observer start work without a parent call.

## Decision

Any running tool can invoke another permitted, registered tool through the same public execution contract as Code Mode. The host validates the arguments, applies the usual checks and dispatches to the active implementation. The child returns its outcome to the calling tool. Observing an event alone grants no permission to start a call.

## Consequences

The host must be able to run a child while its parent waits. Otherwise, a reviewer waiting for a read could block the very read it needs. [Sequential scheduling](0009-code-mode-and-sequential-calls.md) still applies to top-level calls.

The parent gives Mote a way to associate progress and cancellation with the work that started each call. [Decision 0011](0011-code-mode-results.md) covers Code Mode child outcomes and [decision 0012](0012-tool-availability.md) covers tool availability. [Decision 0038](0038-nested-tool-visibility.md) settles child visibility. [Decision 0073](0073-tool-exposure-and-children.md) closes child admission when Code Mode returns and waits for admitted children before settling its parent.

See [the access options](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/code-mode.md#who-can-call-tools), [Pi’s tool execution context](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/code-mode.md#pi--a-tool-calling-other-tools) and [the proposed checks](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services).
