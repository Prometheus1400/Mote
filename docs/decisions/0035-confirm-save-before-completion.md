# 0035. Confirm the save before normal turn completion

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

The editor can change README while the session store is still saving the conversation. The next model request needs the edit result immediately. If Mote reports completion before the store confirms the final entries, a user could exit after a successful turn and resume without the [edit result or explanation](../research/session-and-context.md#when-should-a-turn-count-as-complete).

## Decision

Save incrementally during the turn. Make accepted history available to context immediately and stream the answer as it arrives. Before publishing normal completion or starting a queued follow-up, the [session task](0034-session-task.md) waits for the store to confirm all history through the final entry of that turn.

This gives completion a clear meaning under the selected backend’s recovery guarantees. Finishing before confirmation would avoid waiting for slow storage but would let a save failure surface after Mote had already reported success.

## Consequences

The store can batch writes. If it has already confirmed the final position, the session can finish immediately. Otherwise a slow store delays the next turn. The session task can still handle commands while it waits.

A failed save cannot produce normal completion. It does not undo the editor’s work. The backend defines its recovery guarantees. This decision leaves physical flush policy, save error handling and [cancellation timing](0032-cancellation-grace-period.md) separate.

[Experiment 05](../../experiments/05-session-loop/README.md) checks ordering with delayed acknowledgements. Reopening a completed turn against a persistent backend remains an [integration check](../../experiments/README.md#02-replaceable-services).
