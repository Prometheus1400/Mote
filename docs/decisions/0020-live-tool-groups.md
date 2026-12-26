# 0020. Keep tool groups live across model responses

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

## Context

The model may request five reads across three responses during one turn. Committing a summary after each response would split one stretch of exploration into three rows. Combining them afterward would require rewriting [committed scrollback](0019-immutable-scrollback-and-transcript-viewer.md).

## Decision

An extension can group consecutive tool calls within a turn. The frontend keeps the group live across model responses. A response ending or a tool finishing does not by itself close the group.

Close the group when visible assistant text begins, when the extension presents the next tool separately, or when the turn completes or is cancelled. Commit the stable summary once, in transcript order. Later calls cannot join a committed group.

## Consequences

With two reads, then two more, then one, a single live summary can progress from `read 2` to `read 4` to `read 5`. Only the final summary enters scrollback. The transcript viewer can still show each recorded call.

Grouping changes presentation only. Each call keeps its identity and outcome. [Tool scheduling](0009-code-mode-and-sequential-calls.md) and [steering after a batch](0006-steering-after-tool-batches.md) remain unchanged.

The [local Pi tests](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/frontend.md#local-pi-extensions--separate-progress-from-the-final-record) illustrate grouping across messages. [Experiment 03](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#03-inline-terminal-rendering) will check each closing condition in Mote.
