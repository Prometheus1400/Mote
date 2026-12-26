# 0009. Run direct tool calls sequentially and bundle Code Mode

Status: Accepted
Date: 2026-12-16
Decision maker: Kaleb

## Context

Mote needs a way to run independent calls in parallel. The [scheduling comparison](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/tool-system.md#when-can-calls-run-together) considered having Mote decide which calls can overlap. With Code Mode built in, the model can express that intent explicitly.

## Decision

Run top-level tool calls from one model response one at a time, in request order. Bundle Code Mode so a model can explicitly run independent tools in parallel within one call.

## Consequences

Two ordinary reads run sequentially. A Code Mode call can run the same two reads concurrently. The next top-level call waits for Code Mode to finish. The [steering boundary](0006-steering-after-tool-batches.md) stays at the end of the top-level batch.

The sequential rule belongs at the top level. Applying it to every nested call would defeat Code Mode’s purpose. [Pi’s implementation](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/tool-execution.md#pi--code-mode) illustrates this distinction.

Later decisions cover [Code Mode results](0011-code-mode-results.md) and [in-process JavaScript](0013-in-process-code-mode.md). Limits on nested execution remain open. [Experiment 02](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services) will compare direct and nested calls.
