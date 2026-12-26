# 0068. Share one command registry across frontends

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

## Context

The terminal needs to suggest commands and collect input. A script may already know the fork position or goal it wants to use. Separate command lists can disagree about which plugin handles a name. Parsing every prompt in the session would also make it responsible for editor actions such as restoring a draft.

## Decision

Adopt [option B](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/command-routing.md). Rust combines built-ins and successful Luau registrations in one registry. Each command has a name, description, handler and execution target. It can also supply argument completions. Clients use the same definitions for discovery and dispatch.

The frontend handles actions that require its UI. Terminal and headless clients can both invoke session commands by name and arguments. The session checks whether the operation is available and routes it to its owner. A client can submit literal prompt text separately.

## Consequences

The terminal can ask where to [fork](0003-linear-history-and-forks.md) while a script supplies the position directly. Both reach the same session operation. A command that restores a composer draft is available only with a composer.

Invoking a command creates no automatic chat entry or turn. A handler can explicitly [save extension state](0004-extension-history-entries.md) or ask the session to start work. [Decision 0069](0069-command-replacements.md) applies the usual replacement rules to built-in names.
