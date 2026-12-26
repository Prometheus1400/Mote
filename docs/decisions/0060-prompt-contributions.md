# 0060. Let extensions contribute instructions to the prompt builder

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

A planning extension wants the model to keep a plan current. A review extension wants it to report untested changes. [Pi lets extensions replace the assembled prompt](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/instructions.md#pi). With two such handlers, one rewrite could discard the other extension’s guidance.

## Decision

Each extension can supply its own instructions to the [configured Luau prompt builder](0059-independent-prompt-builder.md). The builder decides which contributions to include and how to combine them. Contributors have no hook to rewrite the assembled prompt.

An extension that needs control over assembly can [replace the builder](0042-select-replacements.md). The selected context manager still decides what guidance reaches the model.

## Consequences

Several contributors can coexist without competing for the builder role. A contribution is guidance, with no guarantee of inclusion. The session [collects contributions once per agent step](0079-prompt-timing.md). Exact registration syntax and ordering remain open.
