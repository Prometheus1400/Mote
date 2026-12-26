# 0056. Apply user configuration on top of bundled defaults

Status: Accepted
Date: 2026-12-20
Decision maker: Kaleb

Partly superseded by [0086](0086-required-components-and-plugins.md): a fresh start loads Required and Default entries. OptIn entries, including the quiet preset, start only when `init.lua` names them.

## Context

A user creates `init.luau` to add a shortcut or load a Vim extension. If that file took ownership of the entire extension list, the user would also have to configure the session store, context manager and other defaults just to keep working. The [startup comparison](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/bundled-defaults.md) weighs that control against ease of customization.

## Decision

On startup and [idle reload](0015-idle-only-reload.md), the extension host starts with the bundled defaults. A missing or empty [`init.luau`](0040-luau-configuration.md) keeps the same set. Users can add extensions, configure them and disable individual bundled entries.

Apply enabled states before setup. Resolve [replacements per role](0042-select-replacements.md) after registration. A disabled entry never runs setup. Replacing one role leaves unrelated registrations intact. [Decision 0071](0071-plugin-specs.md) defines declarative specs and explicit imports. Mote never scans directories for plugins automatically.

## Consequences

The [first configuration example](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/extension-host.md#starting-with-bundled-extensions) hides the queue preview and replaces the edit tool. The session still delivers queued input. The working indicator stays available.

An upgrade can introduce new defaults even for users with an existing configuration. [Decision 0057](0057-embedded-luau-defaults.md) embeds defaults in the release executable. [Decision 0070](0070-native-tool-defaults.md) supplies the default tools in Rust. A switch to disable all defaults remains open.
