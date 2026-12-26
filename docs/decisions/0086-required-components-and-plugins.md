# 0086. Keep required components in bundled/ and move first-party plugins to plugins/

Status: Accepted
Date: 2026-12-26
Decision maker: Kaleb

## Context

Everything embedded in the binary lived under `bundled/`: the context manager and session store that a session cannot open without, the optional `bundled.memory` strategy, the quiet UI preset, the activity widgets, the themes and the effort key. Every entry except memory started on a fresh install. Two problems followed. A reader could not tell which pieces a session needed from which were choices. And the default look, a complete Lua preset, meant that a missing or broken Lua file changed how Mote looked, not only how it behaved.

The [visual language](../design/visual-language.md) sets the default look as Rust with no Lua. Plugins replace it surface by surface through the public `mote.register_ui_*` hooks. [Decision 0057](0057-embedded-luau-defaults.md) and [0056](0056-bundled-defaults.md) embedded and applied one default set. [Decision 0025](0025-working-and-queue-widgets.md) made the working indicator and queue preview default widgets. Those choices no longer match the look Kaleb chose.

## Decision

Split embedded Lua by role. The `bundled/` directory keeps only what a session cannot open without (`bundled.context`, `bundled.prompt`, `bundled.project-guidance`, `bundled.skill-guidance`, `bundled.store`) and the opt-in memory strategy `bundled.memory`, which keeps its ID because saved sessions name it. First-party plugins live under `plugins/`: UI presets, the shared `mote.ui.kit` module, the activity and queue widgets `mote.ui.status`, themes and the effort key. They use the same public API as user plugins, and the core does not need them to open a session.

Every embedded entry declares one load policy in `src/extensions/assets.rs`:

- **Required** starts with every session. A user may replace or disable it under [0016](0016-extension-load-failures.md).
- **Default** starts on a fresh install. A user can disable it by name.
- **OptIn** starts only when `init.lua` names it. Modules reached through `require` are OptIn too.

UI presets are exclusive. `mote.ui.quiet`, `mote.ui.codex` and `mote.ui.claude-code` are OptIn. When `init.lua` enables more than one, `select_ui_preset` in `src/extensions/host.rs` reports a diagnostic and disables all of them, leaving the native look. A user plugin is not part of that rule. Its hooks layer over the look like any other user registration.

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
| `bundled/ui/themes/default-dark.lua` | `plugins/themes/default-dark.lua` | `mote.theme.default-dark` | Default | A palette, not a requirement. `ThemeSession::load` falls back through its candidates and reports the miss. Previously `bundled.theme.default-dark`. |
| `bundled/ui/themes/default-light.lua` | `plugins/themes/default-light.lua` | `mote.theme.default-light` | Default | Palette. Previously `bundled.theme.default-light`. |
| `bundled/ui/themes/terminal.lua` | `plugins/themes/terminal.lua` | `mote.theme.terminal` | Default | Palette that defers to the terminal's own colours. Previously `bundled.theme.terminal`. |
| `bundled/ui/themes/catppuccin.lua` | `plugins/themes/catppuccin.lua` | `mote.theme.catppuccin` | Default | Four palettes in one file. Previously `bundled.theme.catppuccin`. |
| `bundled/ui/themes/tokyo-night.lua` | `plugins/themes/tokyo-night.lua` | `mote.theme.tokyo-night` | Default | Four palettes in one file. Previously `bundled.theme.tokyo-night`. |
| `bundled/ui/themes/rose-pine.lua` | `plugins/themes/rose-pine.lua` | `mote.theme.rose-pine` | Default | Three palettes in one file. Previously `bundled.theme.rose-pine`. |
| `bundled/effort/cycle.lua` (uncommitted in the `feat/reasoning-effort` tree, not in `HEAD`) | `plugins/effort/init.lua` | `mote.keys.effort` | Default | Shift+Tab through the public action API. Effort state is host-owned ([0085](0085-first-class-effort.md)), so disabling this removes only the key. Previously `bundled.effort`. |
| `bundled/ui/status.lua` | `plugins/ui/status/init.lua` | `mote.ui.status` | OptIn | Working indicator and queue preview. The [visual language](../design/visual-language.md) specifies that the native look draws its own activity rows, so the widgets start only when named. Until that Rust drawing lands, a fresh install has no working indicator. Quiet requires this module. Previously `bundled.status`. |
| `bundled/ui/presets/default/init.lua` | `plugins/ui/quiet/init.lua` | `mote.ui.quiet` | OptIn | Complete look, one preset at a time. Previously `bundled.preset.default`. |
| `bundled/ui/presets/default/tools.lua` | `plugins/ui/quiet/tools.lua` | `mote.ui.quiet.tools` (module) | OptIn | Tool rows for quiet. |
| `bundled/ui/presets/default/summaries.lua` | `plugins/ui/quiet/summaries.lua` | `mote.ui.quiet.summaries` (module) | OptIn | Summary renderers for quiet. |
| `bundled/ui/presets/default/previews.lua` | `plugins/ui/quiet/previews.lua` | `mote.ui.quiet.previews` (module) | OptIn | File, shell and codemode previews for quiet. |
| `bundled/ui/presets/default/startup.lua` | `plugins/ui/quiet/startup.lua` | `mote.ui.quiet.startup` (module) | OptIn | Startup dashboard for quiet. |
| none (new) | `plugins/ui/codex/init.lua` | `mote.ui.codex` | OptIn | Codex-style preset. Not an opt-in default, so it is a choice. |
| none (new) | `plugins/ui/claude-code/init.lua` | `mote.ui.claude-code` | OptIn | Claude Code-style preset. |
| none (new) | `plugins/ui/kit.lua` | `mote.ui.kit` (module) | OptIn | Text and layout helpers for presets. It has no look of its own. |

## Consequences

- **Behaviour change.** A fresh install no longer shows the quiet look or the working and queue widgets. The native working and queue rows are specified, not yet in `src/frontend`, so the working indicator is missing until they land. Users who want them add `{ name = "mote.ui.quiet" }` or `{ name = "mote.ui.status" }` to `init.lua`. Themes and the Shift+Tab key stay on.
- **Renamed owners.** Old `init.lua` entries such as `bundled.preset.default` and `bundled.status` no longer match a spec. The loader reads them as file paths and reports `cannot load extension`. Replace them with the new IDs in the table.
- **Coupling that remains.** The host names the preset family (`UI_PRESETS`) for exclusivity, and `specs_for` loads the status module whenever a preset runs, because quiet `require`s it. So the core knows these names. The plugins are still ordinary extensions with no special API, but the claim that nothing in the core depends on them holds only for loading, not for exclusivity.
- **Same mechanism for both directories.** Release builds embed `plugins/` as they embed `bundled/`. Debug builds read both from the tree on idle reload ([0057](0057-embedded-luau-defaults.md)).
- **Tests.** `directory_matches_load_policy` in `src/extensions/assets.rs` fails if a `bundled/` file is not Required or the memory owner, or if a preset is not OptIn.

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

The superseded records carry a one-line pointer to this decision.
