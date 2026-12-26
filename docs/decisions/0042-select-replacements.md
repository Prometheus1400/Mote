# 0042. Select one replacement automatically and resolve conflicts explicitly

Status: Accepted
Date: 2026-12-18
Decision maker: Codex, delegated by Kaleb

## Context

A user who enables one alternative editor expects it to work. With two alternatives, load order would let a rename or a reload change which editor writes a file. Requiring explicit selection for every replacement would make all choices visible in configuration, at the cost of extra setup even for a single replacement.

## Decision

Resolve each exclusive role independently after successful registration. Honor an explicit choice in [init.luau](0040-luau-configuration.md). Otherwise use the bundled default when there are no replacements and automatically activate a sole replacement. If several compete, name the role and competing owners in a warning and retain the bundled implementation when present. Load order never breaks the tie. [Decision 0071](0071-plugin-specs.md) specifies how enabled declarations and choices are collected before setup.

[Observers and checks](0008-extension-roles.md) remain independent. [Required session components](0016-extension-load-failures.md) still have to be available. Selecting a new default store cannot silently move an existing session to that store.

## Consequences

Configuration grows with the roles the user wants to pin or needs to disambiguate. Enabling or disabling an extension can change an unpinned role. Users who need stable behavior can select an owner before any conflict occurs.

The [host contract](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/extension-host.md#selecting-a-replacement) illustrates the rule. Exact configuration syntax and how to present an unavailable selection remain implementation questions.
