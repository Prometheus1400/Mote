# 0053. Combine independent completion checks into one continuation request

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

A test extension reports that `parse_empty` still fails. A checklist extension reports that the regression test is missing. Both findings matter before the agent finishes. Requiring one workflow to coordinate them couples the extensions. Sharing a mutable decision lets one extension erase another’s feedback. The [comparison](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/continuation.md) considers both alternatives.

## Decision

Before normal completion, the loop asks the extension host for [independent checks](0008-extension-roles.md). Each check sees the same proposed answer and can supply its own reason to continue or stay silent. A check cannot edit or veto another check’s contribution.

The loop combines all reasons into one request for another step in the same turn. The [session](0007-session-turn-ownership.md) retains authority over continuation and closure. Cancellation takes precedence. If no check requests more work, the usual completion rules apply.

## Consequences

Installing two checks requires no coordinator or exclusive role selection. The [next step](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/session-runtime-and-agent-loop.md#completion-checks) can address both findings together. A general goal reminder and a specific failure can both reach the model.

This decision covers one completion attempt. [Decision 0054](0054-extension-stopping-rules.md) leaves stopping rules to each extension. [Decision 0055](0055-completion-check-errors.md) preserves other feedback when a check throws.
