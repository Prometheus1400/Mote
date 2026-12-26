# 0040. Use init.luau for user configuration

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb
Partial supersession: [Decision 0082](0082-lua54-extension-runtime.md) replaces the `init.luau` filename and Luau language contract with `init.lua` and Lua 5.4; explicit configuration and setup behavior remains accepted.

## Context

A user with one personal extension may want to name it directly. Someone maintaining a collection in dotfiles may prefer to add a file and reload. [Pi’s entry points and the local Neovim configuration](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/extension-runtime.md#programmable-configuration) illustrate how to support both workflows.

## Decision

Use `init.luau` as the central user configuration entry point. It returns declarative extension specifications, can explicitly import spec modules, and can supply options and enabled state beside each specification. See [Decision 0071](0071-plugin-specs.md) for the setup order. Mote never scans for plugins automatically.

## Consequences

A user can explicitly import a module that returns specifications. Other extensions can be included conditionally through `enabled`. Ordinary imports alone do not register extensions.

The [host example](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/extension-host.md#how-extensions-enter-the-loaded-set) illustrates the API. [Decision 0056](0056-bundled-defaults.md) keeps bundled defaults with or without a user file. Project-local loading remains open.
