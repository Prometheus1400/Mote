# 0038. Keep every nested tool call inspectable

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

A Luau reviewer asks to read a protected file. The check blocks the read, but the reviewer can still return useful findings. If the parent alone chose what to reveal, its summary could hide the [blocked child call](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/tool-system.md#inspecting-nested-calls).

## Decision

Extend the [Code Mode visibility rules](0011-code-mode-results.md) to every [nested tool call](0010-nested-tool-calls.md) through Mote’s tool system. The host links each child to its parent and makes the child’s identity, progress and outcome available to the frontend, including denials and failures the parent handles.

Keep compact child records with the parent in session history. Omit full intermediate output by default. The calling tool receives the child result. The model receives one result for the top-level call.

## Consequences

A user can inspect what happened even when a parent tool provides no custom view. A renderer can [group calls](0020-live-tool-groups.md) or show a single summary. More calls produce more history records, and those records alone cannot reconstruct all intermediate data.

When implementing the [reviewer example](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/tool-system.md#inspecting-nested-calls), let the parent handle a denial and succeed. Verify that the blocked read remains inspectable after resume and that the model receives one review result.
