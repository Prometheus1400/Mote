# 0039. Keep Code Mode availability throughout a script’s calls

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

Checking only the immediate caller would let a script reach an outside-only tool through a Luau helper.

## Decision

Apply [inside Code Mode availability](0012-tool-availability.md) to discovery and dispatch for all registered tool calls descended from a script. Ordinary nesting outside a script keeps outside availability.

## Consequences

A reviewer can use an outside-only reader when called directly by the model. The same read is denied when a script calls the reviewer. Normal tool checks still apply.
