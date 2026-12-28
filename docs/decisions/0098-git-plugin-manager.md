# 0098. Install plugins from git with a built-in manager

Status: Accepted; partly superseded by [0116](0116-plugins-follow-releases.md)
Date: 2026-12-26
Decision maker: Kaleb

## Context

First-party plugins are compiled into the binary, and any other plugin is a file path in `init.lua`. There is no way to install, pin or update one. Kaleb wants a manager like lazy.nvim, and `plugins/` as one repository of many plugins, like mini.nvim.

## Decision

1. **The binary embeds only `bundled/`.** Everything in `plugins/` is installed from git, by the same path as a third-party plugin.
2. **`init.lua` names repositories.** A repository holds one plugin (`init.lua` at its root) or several, listed in a `mote-plugins.json` manifest. Users enable each plugin by name. `dir` uses a local folder instead of a clone. A repository can be pinned to a branch, a commit, a release tag, or the newest release that matches a pattern such as `v1.*`.
3. **The manager is optional.** Files, folders and functions in `init.lua` load as before, with no manifest, lockfile or git.
4. **Rust owns git, the lockfile and the checkouts.** It runs the `git` program. The lockfile records exact commits and sits beside `init.lua`, so it can be kept with dotfiles.
5. **A manifest states the Lua API version it needs.** Mote skips a plugin whose version differs from its own and says which side to update. There is no compatibility range.
6. **Dependencies are allowed; deferred loading is not.** A plugin may name others it needs. They must be enabled, and they are set up first. Everything loads at startup.
7. **Options reach a plugin as Lua values.** They may contain functions, so a user can replace how a plugin draws. Before, they were converted to JSON.
8. **The effort key moves to `bundled/effort`**, so Shift+Tab still works on a fresh install.
9. **`bundled.memory` becomes `mote.infinite-context`.** Old sessions keep their full history, but folds saved under the old name are ignored.

## Consequences

- Plugins update without a new binary. A fresh install needs the network and `git` before it has any look or plugin beyond the native ones.
- An API change must bump the version, and `plugins/` must change in the same commit.
- Plugins are trusted code with full access. Installing one runs its Lua at the next load. The lockfile makes an update visible, not safe.

## Rejected alternatives

- **Keep first-party plugins in the binary.** They could never drift from the API and would work offline, but they would update only with Mote and would not use the path other plugins use.
- **Load on first use, as lazy.nvim does.** Mote would need stand-ins for tools and commands before a plugin runs. No measurement shows plugin startup is a problem.

## Supersession

- [0071](0071-plugin-specs.md): "no dependency manager". Deferred loading stays out.
- [0086](0086-required-components-and-plugins.md): embedding `plugins/`, the OptIn policy, and the kept `bundled.memory` ID.
- [0057](0057-embedded-luau-defaults.md): the embedded set is `bundled/` alone again.
