# 0086. Keep required components in bundled/ and move first-party plugins to plugins/

Status: Accepted
Date: 2026-12-26
Decision maker: Kaleb

Partly superseded by [0098](0098-git-plugin-manager.md): `plugins/` is installed from git instead of embedded, the OptIn policy is gone, and `bundled.memory` is now `mote.infinite-context`.

## Context

Everything embedded in the binary lived under `bundled/`: the context manager and session store that a session cannot open without, the optional `bundled.memory` strategy, the quiet UI preset, the activity widgets, the themes and the effort key. Every entry except memory started on a fresh install. Two problems followed. A reader could not tell which pieces a session needed from which were choices. And the default look, a complete Lua preset, meant that a missing or broken Lua file changed how Mote looked, not only how it behaved.

The [visual language](../design/visual-language.md) sets the default look as Rust with no Lua. Plugins replace it surface by surface through the public `mote.register_ui_*` hooks. [Decision 0057](0057-embedded-luau-defaults.md) and [0056](0056-bundled-defaults.md) embedded and applied one default set. [Decision 0025](0025-working-and-queue-widgets.md) made the working indicator and queue preview default widgets. Those choices no longer match the look Kaleb chose.

## Decision

Split embedded Lua by role. The `bundled/` directory keeps what a session cannot open without (`bundled.context`, `bundled.prompt`, `bundled.project-guidance`, `bundled.skill-guidance`, `bundled.store`), the opt-in memory strategy `bundled.memory`, which keeps its ID because saved sessions name it, and the colour themes `bundled.theme.*` under `bundled/themes/`. Themes are colour data that the built-in `/theme` command and the native look use, so they ship with Mote and start by default. First-party plugins live under `plugins/`: UI presets, the UI presets plugin `mote.ui.presets` (its looks, the shared kit, and the working indicator and queue), and the effort key. They use the same public API as user plugins, and the core does not need them to open a session.

Every embedded entry declares one load policy in `src/extensions/assets.rs`:

- **Required** starts with every session. A user may replace or disable it under [0016](0016-extension-load-failures.md).
- **Default** starts on a fresh install. A user can disable it by name.
- **OptIn** starts only when `init.lua` names it. Modules reached through `require` are OptIn too.

UI presets are one OptIn plugin, `mote.ui.presets`. It runs one look at a time and switches through [0090](0090-runtime-looks-and-plugin-settings.md)'s `set_look`, so the loader has no exclusivity rule. A user plugin's hooks layer over the look like any other user registration.

With no plugin enabled, Mote draws its native look in Rust. Nothing in Lua is needed for the default appearance.

## Audit

Old paths are from `HEAD` unless marked. "Why" gives the reason the code gives, or the reason for the policy.

| Old path | New path | Owner | Load | Why |
| --- | --- | --- | --- | --- |
| `bundled/context/manager.lua` | unchanged | `bundled.context` | Required | Prepares model input. A session cannot open without a context manager. |
| `bundled/context/prompt.lua` | unchanged | `bundled.prompt` | Required | Assembles the guidance each step sends. |
| `bundled/context/project-guidance.lua` | unchanged | `bundled.project-guidance` | Required | Default source of project instructions. Replaceable under 0016. |
| `bundled/context/skill-guidance.lua` | unchanged | `bundled.skill-guidance` | Required | Default skill catalogue. Replaceable under 0016. |
| `bundled/store/sqlite.lua` | unchanged | `bundled.store` | Required | Default session store. A missing store is refused, never substituted ([0016](0016-extension-load-failures.md)). |
| `bundled/store/jsonl.lua` | unchanged | `bundled.store.jsonl` (module) | OptIn | Used only when `bundled.store` selects the JSONL backend. |
| `bundled/memory/init.lua` | unchanged | `bundled.memory` | OptIn | Alternative context strategy. Keeps its ID because saved sessions name it. |
| `bundled/memory/{blocks,manager,tools,search,presentation,guidance,projection,policy,ledger}.lua` | unchanged | `bundled.memory.*` (modules) | OptIn | Helpers for `bundled.memory` only. |
| `bundled/ui/themes/default-dark.lua` | `bundled/themes/default-dark.lua` | `bundled.theme.default-dark` | Default | Palette read by `/theme` and the native look. Not a requirement: `ThemeSession::load` falls back through its candidates and reports the miss. |
| `bundled/ui/themes/default-light.lua` | `bundled/themes/default-light.lua` | `bundled.theme.default-light` | Default | Palette read by `/theme` and the native look. |
| `bundled/ui/themes/terminal.lua` | `bundled/themes/terminal.lua` | `bundled.theme.terminal` | Default | Palette that defers to the terminal's own colours. |
| `bundled/ui/themes/catppuccin.lua` | `bundled/themes/catppuccin.lua` | `bundled.theme.catppuccin` | Default | Four palettes in one file. |
| `bundled/ui/themes/tokyo-night.lua` | `bundled/themes/tokyo-night.lua` | `bundled.theme.tokyo-night` | Default | Four palettes in one file. |
| `bundled/ui/themes/rose-pine.lua` | `bundled/themes/rose-pine.lua` | `bundled.theme.rose-pine` | Default | Three palettes in one file. |
| `bundled/effort/cycle.lua` (uncommitted in the `feat/reasoning-effort` tree, not in `HEAD`) | `plugins/effort/init.lua` | `mote.keys.effort` | Default | Shift+Tab through the public action API. Effort state is host-owned ([0085](0085-first-class-effort.md)), so disabling this removes only the key. Previously `bundled.effort`. |
| `bundled/ui/status.lua` | `plugins/presets/activity.lua` and `plugins/presets/mote-status.lua` | `mote.ui.presets` (module; look `mote-status`) | OptIn | Working indicator, queue preview and footer. The native look draws none of them ([0089](0089-minimal-native-look-and-notices.md)). Previously `mote.ui.status`, a plugin of its own. |
| `bundled/ui/presets/default/init.lua` | `plugins/presets/quiet.lua` | `mote.ui.presets` (look `quiet`) | OptIn | Complete look, one preset at a time. Previously `mote.ui.quiet`. |
| `bundled/ui/presets/default/tools.lua` | `plugins/presets/quiet/tools.lua` | `mote.ui.presets/quiet/tools.lua` (module) | OptIn | Tool rows for quiet. |
| `bundled/ui/presets/default/summaries.lua` | `plugins/presets/quiet/summaries.lua` | `mote.ui.presets/quiet/summaries.lua` (module) | OptIn | Summary renderers for quiet. |
| `bundled/ui/presets/default/previews.lua` | `plugins/presets/quiet/previews.lua` | `mote.ui.presets/quiet/previews.lua` (module) | OptIn | File, shell and codemode previews for quiet. |
| `bundled/ui/presets/default/startup.lua` | `plugins/presets/quiet/startup.lua` | `mote.ui.presets/quiet/startup.lua` (module) | OptIn | Startup dashboard for quiet. |
| none (new) | `plugins/presets/codex.lua` | `mote.ui.presets` (look `codex`) | OptIn | Codex-style look. Not an opt-in default, so it is a choice. |
| none (new) | `plugins/presets/claude-code.lua` | `mote.ui.presets` (look `claude-code`) | OptIn | Claude Code-style look. |
| none (new) | `plugins/presets/kit.lua` | `mote.ui.presets/kit.lua` (module) | OptIn | Text and layout helpers for the presets. It has no look of its own. |

## Consequences

- **Behaviour change.** A fresh install no longer shows the quiet look, the working and queue widgets, or a footer. The native look draws no activity row and no footer ([0089](0089-minimal-native-look-and-notices.md)). Users who want a look add `{ name = "mote.ui.presets", opts = { preset = "quiet" } }` (or `mote-status`) to `init.lua`, or choose one with `/preset`. Themes and the Shift+Tab key stay on.
- **Renamed owners.** Old `init.lua` entries such as `bundled.preset.default` and `bundled.status` no longer match a spec. The loader reads them as file paths and reports `cannot load extension`. Replace them with the new IDs in the table.
- **Coupling that remains.** None in the loader. Rust embeds the presets folder and names only its owner, `mote.ui.presets`. No preset name is in `src/`, and a test checks that. The earlier exclusivity rule (`UI_PRESETS`) is gone with the three preset owners.
- **Same mechanism for both directories.** Release builds embed `plugins/` as they embed `bundled/`. Debug builds read both from the tree on idle reload ([0057](0057-embedded-luau-defaults.md)).
- **Tests.** `directory_matches_load_policy` in `src/extensions/assets.rs` fails if a `bundled/` file is not Required, the memory owner or a `bundled.theme.*` theme, if a theme is not Default, or if a preset is not OptIn.

## Rejected alternatives

- **Keep the UI bundled.** Leaving presets and widgets under `bundled/` with a flag would keep the old reading problem: the directory says "needed" while the contents are choices. It also gives no clear place for a user to look for an example.
- **A Lua default preset.** Kaleb rejected it. The default look must need no Lua, so a broken or missing preset cannot change what Mote draws. Mote's own look stays in Rust, and first-party presets remain examples of the public API.
- **Make the required components plugins too.** The context manager and store are what a session opens with. Moving them to the optional tier would let a session start with no store or prompt, against [0016](0016-extension-load-failures.md).
- **One list with no load policy.** The old table let every entry start. Without a policy, the preset exclusivity and the opt-in memory rule would each need their own special case.

## Supersession

- [0025](0025-working-and-queue-widgets.md): the default placement of the working indicator and queue preview is superseded. They are OptIn `mote.ui.status`. The ordinary-widget contract still holds.
- [0056](0056-bundled-defaults.md): "the same set" on startup now means Required plus Default. OptIn entries do not start unless named.
- [0057](0057-embedded-luau-defaults.md): embedding and the same-identity rule still hold, but the embedded set is `bundled/` plus `plugins/`, not `bundled/` alone.
- [0016](0016-extension-load-failures.md): the rule is unchanged. This record defines which components are Required.
- [0085](0085-first-class-effort.md): the Shift+Tab binding is now the Default `mote.keys.effort` plugin, not a bundled one. Effort state is unchanged.

- Presets: the three preset owners, their exclusivity rule and `mote.ui.status` are replaced by the one OptIn plugin `mote.ui.presets` (see [plugins/README.md](../../plugins/README.md)). The owners `mote.ui.quiet`, `mote.ui.codex`, `mote.ui.claude-code`, `mote.ui.status` and `mote.ui.kit` have no aliases.

The superseded records carry a one-line pointer to this decision.
