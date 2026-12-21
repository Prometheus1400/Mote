# 0040. Use init.luau for user configuration

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

A user with one personal extension may want to name it directly. Someone maintaining a collection in dotfiles may prefer to add a file and reload. [Pi’s entry points and the local Neovim configuration](../research/references/extension-runtime.md#programmable-configuration) illustrate how to support both workflows.

## Decision

Use `init.luau` as the central user configuration entry point. It can select individual extensions, opt into discovery for a directory, import shared configuration modules and supply extension options. The two loading styles can coexist in one configuration.

## Consequences

A user can enable a whole directory once and add extensions there without editing the configuration again. Other extensions can be loaded conditionally. Ordinary imports alone do not register extensions.

The [host example](../design/extension-host.md#how-extensions-enter-the-loaded-set) illustrates the API. [Decision 0056](0056-bundled-defaults.md) keeps the bundled defaults with or without a user file. Exact paths, function names and project-local loading remain open.
