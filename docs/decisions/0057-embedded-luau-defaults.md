# 0057. Embed bundled Luau source in release binaries

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

Partly superseded by [0098](0098-git-plugin-manager.md): only `bundled/` is embedded again.
Partly superseded by [0086](0086-required-components-and-plugins.md): the embedded set now covers `plugins/` as well as `bundled/`, and load policy decides what starts.
Partial supersession: [Decision 0082](0082-lua54-extension-runtime.md) replaces bundled Luau source language and `.luau` filenames with Lua 5.4 and `.lua`; embedded release and development-source behavior remains accepted.

## Context

Users should be able to install one executable. Developers working on a bundled widget should be able to edit Luau and see the change without recompiling Rust. [Yazi’s preset loader](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/bundled-defaults.md#yazi) illustrates how one set of source files can serve both needs.

## Decision

Keep the bundled extensions and their Luau helpers as readable `.luau` files in the Mote repository. Release builds embed their source in the executable. Development builds read the same files from the source tree at startup and on [idle reload](0015-idle-only-reload.md).

Both builds use the same extension identities, [configuration rules](0056-bundled-defaults.md) and public registration contracts. User extensions and `init.luau` still load from disk.

## Consequences

The release executable carries its matching defaults without an installed runtime directory. Updating that embedded copy requires a new build. Users can still disable or replace individual defaults through configuration. [Decision 0070](0070-native-tool-defaults.md) supplies the default tools in Rust. A source export command remains open.
