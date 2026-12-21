# 0055. Report completion check errors and keep other feedback

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

A test extension can report a failing test or throw while reading the results. Only the first case gives the agent a finding to act on. A separate checklist may still have useful feedback in either case.

## Decision

If a completion check throws, Mote shows the user the extension’s name and error. The failed check contributes no continuation request. Keep feedback already collected and evaluate the remaining [independent checks](0053-independent-completion-checks.md) as usual.

## Consequences

An exception alone neither fails the turn nor triggers another model step. Other checks and pending steering can still keep the turn open. Otherwise the session follows its [normal completion rules](../design/session-runtime-and-agent-loop.md#what-completion-guarantees).

A completed turn can have an unresolved verification error. An extension that wants the agent to address a finding must explicitly request another step.
