# 0006. Deliver steering after the current tool batch

Status: Accepted
Date: 2026-12-16
Decision maker: Kaleb

## Context

One model response can request several tools. If the user steers during the first call, skipping the remaining calls could prevent an unwanted edit. It could also force the model to request the same tools again for an unrelated correction. [Pi’s sequential tool test](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/turn-control.md#pi-cli-and-agent-loop) illustrates the simpler ordering.

## Decision

When steering arrives during a batch, finish handling the calls requested by that model response. Deliver the correction with the results to the next model request in the same turn. This timing is built into Mote. Extensions cannot change it.

Steering received during preparation waits for the [next step boundary](0075-turn-boundaries.md) without restarting preparation.

Steering alone never skips or cancels a tool. Cancellation and ordinary tool checks still apply.

## Consequences

An edit waiting to start can still run after the user steers. To stop work, the user can cancel. An edit already in progress may still change the file.

[Experiment 02](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services) will check that both results precede the correction, even when the second call was waiting when the user steered. [Decision 0007](0007-session-turn-ownership.md) covers turn ownership.
