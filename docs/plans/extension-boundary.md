# Extension API and the Rust–Lua boundary

**Proposed · 2026-12-27** · [Architecture](../design/architecture.md) · [Extension host](../design/extension-host.md) · [Lua API](../../types/mote.lua)

The audit covered 16 first-party plugins, bundled Lua and their Rust bindings at `b0af240`. It found no production dispatch by first-party plugin owner. The strongest coupling comes from names that change host behaviour and policy a replacement plugin can't change. This was a source review. Checked items are done on `feat/extension-boundary`.

## Handoff

Start with **1**. Take one numbered item per change. The numbers give a suggested order, not a requirement to land everything together. Arrows below are prerequisites. Items 3, 4, 8, 9, 10, 12, 13 and 14 can start independently. Coordinate edits to `src/extensions/host.rs` and `types/mote.lua` even for independent work.

```mermaid
flowchart LR
    A[1 Exports] --> B[2 Registration lifetime] --> C[11 Provider discovery]
    D[5 Runtime timers] --> F[7 History writes]
    E[6 Typed errors] --> F
    G[Agreed API changes] --> H[15 Namespace pass]
```

- Use a separate worktree and branch from the intended integration base. Check what's already landed against the symbols below. Coordinate queue changes with the [interrupt and queue plan](interrupt-and-queue.md).
- Names and signatures below are proposals. Ask Kaleb before changing accepted behaviour, especially the gates in **3**, **14** and **15**. Keep Rust responsible for execution, cancellation, terminal measurement and native fallbacks. Bundled Lua gets the same API as every plugin.
- For each item, add the failing case first. Change the binding, `types/mote.lua`, all Lua callers, fixtures and the relevant [design doc](../README.md) together. Leave no compatibility aliases. Check the box only after verification and record the commit and checks beside it.

## Host contracts

### 1. Public exports and internal callbacks

**Done** in `0e1518f`, with the offline suite passing. Tests: `an_export_never_shadows_or_reveals_a_host_callback`, `extensions_exports_lists_public_values_only`.

- [x] **Separate storage and dispatch.** In [`host.rs`](../../src/extensions/host.rs), trace `register_export` → `PluginCtx::add_export` → `PendingRegs` → `Shared::apply_pending`. Give explicit exports their own pending and committed maps, keyed by owner and name. Keep table fields and dotted member lookup public. Route tool, store, prompt, context, listener and UI callbacks to the internal map. Publish neither map on failed setup.

Make `extensions.get` and `extensions.exports` read only public values. Give host invocations an unambiguous target: `CallbackKind::Export` currently also invokes internal commands, prompt builders, UI callbacks and tool checks. Audit those call sites before changing lookup. Don't fall back from one map to the other. Replace the `exports_of` probe for `store.latest` in [`open_vm`](../../src/headless.rs) with a check of the selected store's registered methods.

**Verify:** host unit tests plus `agent` → `extensions_storage`. Register a tool `foo` and export `tool.foo` under the same owner in both orders. Call each and get different results. Check listener keys stay private, failed setup leaks nothing and a store with or without `latest` still works.

### 2. Registration lifetime

**Done** in `af2cdd1`, with the offline suite passing. Tests: `registrations_that_come_too_late_are_refused_whole`, `live_registrations_from_a_callback_take_effect`. Commands are setup-only, unlike the table below: the frontend copies the command list once, so a late one was silently lost.

- [x] **Reject registrations that cannot take effect.** Compare each `PluginCtx::add_*` path with its reader in `Loaded`. Document the result beside the Lua binding. Guard setup-only calls before any mutation, especially before `register_tool` records display hints, handlers or role candidates.

| Reader | Proposed rule |
| --- | --- |
| Load-time role selection, tool definitions, checks, tool/reply filters, prompt contributions | Setup only. Raise an error naming the registration after commit. |
| Live command, listener, export, view and action lists | Keep live registration. Test a callback that registers another callback. |
| Editor, ranker, themes and autocomplete | Check both the host reader and frontend cache. If selection is frozen, reject late changes rather than updating only the candidate list. |

Keep look capture separate: only the presentation registrations allowed by [0090](../decisions/0090-runtime-looks-and-plugin-settings.md) can enter a swap. **Verify:** a late filter fails at registration, listing and execution still agree, a late listener receives the next event, and a failed look leaves its predecessor intact. Run host tests and `ui` → `looks`.

### 3. View data and native replacements

**Done** in `b778d61`, with the offline suite passing. Tests: `ui` → `widgets_plugin`: `a_layout_moves_hides_and_limits_the_queue_like_any_view`, `the_wait_before_a_retry_is_a_view_too`, `views_get_the_data_they_ask_for_whatever_they_are_called`, `a_plugin_suggests_what_to_hide_and_the_layout_decides`, `a_look_hides_a_view_only_while_it_is_on`, `a_view_that_fails_shows_why_until_it_draws_again`, `a_running_turn_redraws_only_views_whose_data_changed`. Kaleb chose one widget model over `replaces` on 2026-12-27. [0113](../decisions/0113-one-widget-model.md) has the decision and waits for acceptance; the proposal below is what it replaced.

- [x] **Stop dispatching on `queue` and `spinner`.** Add typed data subscriptions and a separate optional replacement to [`ViewRegistration`](../../src/contracts.rs). Carry both through registration parsing, pending views and look swaps. Example using the current registration name:

```lua
mote.register_view({
    id = "pending-messages",
    data = { "queue", "turn", "composer" },
    replaces = "queue",
    render = render,
})
```

In [`frontend/ui.rs`](../../src/frontend/ui.rs), build `ctx.data` only from the requested facts, retaining the distinction between the session on screen and the open session. Keep composer replacement's draft semantics. Migrate [queue](../../plugins/queue/init.lua) and spinner fixtures. Let [activity](../../plugins/activity/init.lua) read the host retry countdown rather than reconstructing the deadline. Keep its turn summary in Lua.

**Decide with Kaleb:** does hiding a replacement in the layout intentionally hide the native row? [0025](../decisions/0025-working-and-queue-widgets.md) allows hiding the queue. Recommend explicit replacement independent of placement, with native fallback on render failure. Specify competing claims before implementing. **Verify:** `ui` → `queue_plugin`, `activity_plugin`, `widgets_plugin`; test an unrelated `queue`, a renamed replacement, a data-only subscriber, hidden/error cases and a look swap. A spinner tick must not redraw unrelated views.

### 4. Project guidance

**Done** in `02babca`, with the offline suite passing. Tests: `ui` → `readme_turn`, context unit tests.

- [x] **Move file choice and precedence into the two Lua contributors** ([0061](../decisions/0061-project-guidance.md), [0062](../decisions/0062-guidance-defaults.md)). In [`context.rs`](../../src/context.rs), keep `project_dirs`, bounded reads and metadata parsing. Make `list_skills(dir)` scan exactly `dir`. Let `fs.read_text` accept a lower byte limit within the host cap.

Use `env.home()` and `project_dirs(directory)` in [project guidance](../../bundled/context/project-guidance.lua). Read home first, then project root to working directory, deduplicate paths and preserve the 32-file and 64 KiB per-file limits. In [skill guidance](../../bundled/context/skill-guidance.lua), choose `.agents/skills` roots, let nearer names win and sort the catalog. Preserve the 128 KiB skill read bound, session cache and reload. Retire `discovery.discover` and its Rust policy helpers after moving callers and tests.

**Verify:** context unit tests and `agent` → `memory_guidance`. Cover a `.git` file, no repository, duplicate names, oversized files, reload and a replacement that reads a shared skill directory without changing instructions.

## Work outside the terminal

### 5. Runtime timers

**Done** in `326c640`, with the offline suite passing. Tests: `runtime_timers_fire_by_owner_and_key_without_a_frontend`, `runtime_timers_end_with_their_generation`, `runtime_timers_run_headless_during_a_turn_and_end_with_the_session`.

- [x] **Schedule non-UI callbacks for the lifetime of the loaded VM.** Add `mote.timers.after(key, delay_ms, callback)` alongside frontend-clock `ui.after`. Reuse owner/key replacement, request IDs, limits and generation checks from `PluginCtx::after` and `Loaded::run_after`. Keep the two clocks' keys separate. Drive deadlines from the runtime, never by draining the frontend queue.

On expiry, dispatch once through the host with fresh session services. Drop superseded and retired callbacks. A pending timer must not keep a headless run alive. Move `watch_silence` in [subagents](../../plugins/subagents/init.lua) to this clock. Leave Vim key timeouts and redraws on the frontend clock.

**Verify:** use controlled time in `agent` → `subagents_plugin` and `extensions_storage`. Replace the test that manually drains UI requests for silence. Cover a live headless turn, same-key replacement, two owners, reload and shutdown without real sleeps.

### 6. Stable Lua failures and web search

**Done** in `05b198d`, with the offline suite passing. Tests: `a_caught_failure_keeps_its_category_and_code`, `another_failure_is_passed_on_as_it_is`. Read with `mote.errors.of(err)`, since Lua cannot index the error value itself.

- [x] **Preserve error identity at the Lua boundary.** `model.request` and `history.record_extension` currently format `Fault` with Rust debug output. Keep the throwing contract and readable `tostring(err)`. Expose a typed failure to `pcall` with a category and optional code. For `Fault::Model`, take the code from `ModelError.code`. Ensure the Lua binding preserves it through async callback error wrapping.

Change [web search](../../plugins/web-search/init.lua) to check category `model` and code `web_search_unsupported`. Propagate other errors unchanged. Keep provider request construction in Rust and search instructions in Lua. **Verify:** `ui` → `web_search_plugin` with a scripted refusal, a different failure containing the same text, a missing code and a successful reply with sources. Check existing compaction callers still catch and report errors.

### 7. Busy history and failed writes

**Done** in `568addf`, with the offline suite passing. Tests: `ui` → `plugin_saves`.

- [x] **Retry only a busy session, using 5 and 6.** [`idle_appender`](../../src/headless.rs) also returns `Fault::Busy` for a stale session epoch. Distinguish that case before exposing a retryable busy code. Keep turn-bound appends on their existing path. Never wait for idle inside a callback the turn is waiting for.

In [todo](../../plugins/todo/init.lua) and [stash](../../plugins/stash/init.lua), keep the newest unsaved revision, coalesce retries under one owner-local timer key and retry promptly on `turn_ended`. A successful older write must not clear a newer edit. Stop on permanent failure, report it once and never replay into a different session. Check [subagent run saves](../../plugins/subagents/init.lua) for the same distinction. A queued retry is not a confirmed save.

**Verify:** `ui` → `todo_plugin`, `stash_plugin` and `agent` → `extensions_storage`. Hold a turn, edit twice, release and reopen. Check the latest state, a failing store without a retry loop, and switching sessions before the timer fires.

## Rendering and plugin cooperation

### 8. Shared tool headers

**Done** in `391d4a7`, with the offline suite passing. Tests: `one_call_has_the_same_facts_alone_and_in_a_group`. Two fixtures were corrected in `515eb87`.

- [x] **Resolve display facts once.** Add `kind` and bounded MCP `server` to `ToolHeaderContext` in [`header_context_with`](../../src/frontend/tool_presentation.rs), after applying valid display hints. Reuse the fields in [group context](../../src/frontend/tool_presentation/group_context.rs) and share their Lua type. Remove the five-name `KINDS` lookup from [tools](../../plugins/tools/init.lua). Keep raw arguments and results out of single headers.

**Verify:** `ui` → `tool_display`, `tools_in_looks`. Compare one call alone and grouped for a custom read tool, an invalid hint and an MCP tool. Check labels and server names as well as kind.

### 9. Preview styling

**Done** in `515eb87`, with the offline suite passing. Tests: `ui` → `quiet_tools`: `previews_say_what_they_leave_out_and_close_on_the_last_row`, `previews_fit_at_every_width`. `mote.ui.preview` is gone rather than split, since only the tools plugin used it and the measuring helpers were public already.

- [x] **Split measurement from presentation.** In [`ui_helpers.rs`](../../src/frontend/ui_helpers.rs), expose bounded rows and omission facts for text, code and diffs. Keep ANSI handling, tab expansion, Unicode clipping and diff measurement in Rust. Move marker wording, token choice, head/tail placement and final-gutter rules to [preview composition](../../plugins/tools/summary/previews.lua) and [summary rows](../../plugins/tools/summary/rows.lua). Account for gutter width before clipping. Remove the policy-bearing helper once all callers use the new contract.

**Verify:** helper unit tests and `ui` → `tools_in_looks`, `quiet_tools`. Compare two looks on the same input, including a narrow terminal, wide characters, multiline shell commands and output already truncated by a tool. Distinguish omitted lines from omitted bytes.

### 10. Autocomplete refresh

**Done** in `62433fc`, with the offline suite passing. Tests: `a_late_answer_fills_the_menu_unless_the_user_moved_on`, unit tests in `host/suggestions.rs`, `ui` → `file_mentions`.

- [x] **Tie refresh to a suggestion request.** Give a contributor an opaque refresh token scoped to owner, generation and request. Let Lua invalidate that token when results change. Allow [`fs.search`](../../src/extensions/host/files.rs) to watch index progress for an explicitly supplied token. Pass it from [mentions](../../bundled/mentions/init.lua). An ordinary file search must not mark the menu stale.

Replace the global stale bit with coalesced invalidations for active requests. In [`refresh_late_suggestions`](../../src/frontend/composer/menu.rs), preserve the draft/cursor guard, dismissal and selection. Drop watches on completion, supersession or reload. **Verify:** `ui` → `file_mentions` plus composer tests for no initial matches, unrelated searches, a non-file contributor and a delayed response after dismissal or typing.

### 11. Provider discovery, presets and margins

**Done** in `2c954a4`, with the offline suite passing. Tests: `providers_are_the_published_functions_of_a_name_by_owner`, `any_plugin_takes_options_and_margins_from_any_look`, `a_look_restyles_somebody_elses_plugin_until_the_next_switch`.

- [x] **After 1 and 2, implement [0030](../decisions/0030-host-managed-provider-discovery.md) over public exports.** The audit counted 20 full export scans across 11 plugin files. Start with `mote.extensions.providers(name)` returning only matching public functions and owners in deterministic order. Reuse registration commit and rollback. Avoid a second registration API unless a capability needs more than a named export.
- [x] **Move the protocols to Lua.** Replace the [preset](../../plugins/presets/init.lua) consumer list and `*_options` functions with one `ui.options(owner)` provider reading the active look. Let third parties use full owner IDs. Map existing look keys in Lua and preserve user overrides. Migrate `line_items`, `dock_rows` and `activity_label` discovery too.
- [x] **Centralise margin precedence.** Seven files special-case `mote.widgets`. Have providers declare priority in Lua so a view's own margin wins, then widget settings, then look defaults. Share the resolver through a public Lua module or export that standalone plugins can use without requiring a preset. Keep names and merge rules out of Rust.

**Verify:** `ui` → `ui_presets`, `widgets_plugin`, `line_plugin`, `looks`. Load a third-party view before and after its provider, switch presets, omit widgets, fail provider setup and reload. Check deterministic precedence, independent left/right overrides and no stale rows.

## Contract cleanup

### 12. Tool result event

**Done** in `b7ea94b`, with the offline suite passing. Tests: `an_accepted_result_reaches_every_listener_before_the_turn_goes_on`.

- [x] **Choose one tool name field.** In [`headless.rs`](../../src/headless.rs) keep `name`, `outcome`, `status` and `pos`. Remove `tool` and `tool_name`. Add `MoteToolResultAccepted` using `MoteOutcomeData` and `MoteOutcomeStatus` plus a `mote.on` overload. Update examples, listeners and fixtures. Keep dispatch awaited after acceptance rather than moving it into the queued event hook.

**Verify:** `agent` → `extensions_storage` and `ui` → `activity_plugin`. Check the history position is readable inside the listener, a listener error does not skip the next one and the turn waits for both.

### 13. View activation

**Done** in `8a48d05`, with the offline suite passing. Tests: `a_row_runs_only_what_its_action_field_names`.

- [x] **Use `action` on `MoteViewNode`.** Queue, dock and ask already emit it. Change the node parser in [`views.rs`](../../src/frontend/views.rs), the Lua declaration and fixtures including `tests/terminal_appearance/fixtures/pointer_scene.json` together. Remove `activate`, `on_activate` and `onActivate` from this node contract. Leave action registration and selection keys alone.

**Verify:** view unit tests and `ui` → `terminal_appearance`, `queue_plugin`, `ask_plugin`. Activate the same target by keyboard and pointer, including after a reorder.

### 14. Store-specific model migration

**Done** in `674d69a`, with the offline suite passing. Kaleb chose removal on 2026-12-27 ([0112](../decisions/0112-no-model-choice-migration.md)). Test: `a_session_opens_with_the_first_model_choice_there_is_and_writes_none`.

- [x] **Blocked on Kaleb's decision.** [0084](../decisions/0084-host-owned-model-selection.md) explicitly requires the migration that [open work](../open-work.md#known-defects) flags under the no-compatibility rule. Ask whether to supersede that clause. Removing it means a choice stored only in old preferences will no longer be restored.

If approved, remove `legacy_jsonl` from `OpenedSession`, its constructors, the Lua type and [JSONL store](../../bundled/store/jsonl.lua). Remove migration-only lookup, append and cleanup from `restore_session_route`, the provider action trait, [`launcher/runtime.rs`](../../src/launcher/runtime.rs) and [catalog preferences](../../src/providers/catalog/management.rs). Keep JSONL itself and confirmed model switches. Update the design and close the existing open-work item.

**Verify:** replace migration-specific fixtures with precedence checks in `ui` → `terminal_controls` and catalog unit tests. For both stores, opening chooses CLI override, saved selection, global default, then unconfigured, without writing a selection. A failed explicit switch retains the prior route.

### 15. Namespace and binding layout

**Done** in `025e5e3`, `4907448`, `c85cda9`, `386ebdb`, `3e7cee1`, `f7c7efd`, `82adbc9`, `3e1c493`, with the offline suite passing. Tests: `set_look_accepts_ui_registrations_only` and `registrations_that_come_too_late_are_refused_whole` (now over every table, with each function they let through named), `lua_api_uses_canonical_locations_only` (nothing named `register*` is left at the root), `tool_detail_defaults_are_transactional_and_ranked_without_tool_owner`, `failed_plugin_setup_discards_its_ui_hooks_and_reports_owner`. Kaleb approved the map on 2026-12-27. `register_hidden_view`, new in item 3, is `ui.register_hidden_view`. Listeners stay at the root with `on`.

- [x] **Agree the public names with Kaleb after the contract changes.** The audit counted 33 root `register_*` functions. The current locations are intentional and tested. Decide whether tool-owned defaults and look overrides should be distinguished by namespace. Proposed map, omitting the `mote.` prefix:

| Today | Proposed |
| --- | --- |
| `register_export` | `extensions.export` alongside `get`, `exports`, `owners`, `use`, `providers` |
| `register_tool`, `register_tool_check`, `register_tool_filter` | `tools.register`, `tools.register_check`, `tools.register_filter` |
| `register_tool_detail` (default), `register_ui_tool_detail` (override), `register_tool_display` (override) | `tools.register_detail`, `ui.register_tool_detail`, `ui.register_tool_display` |
| `register_context`, `register_store`, `register_command` | `context.register`, `store.register`, `commands.register` |
| `register_check`, `register_reply_filter` | `agent.register_check`, `agent.register_reply_filter` |
| `register_prompt_builder`, `register_prompt_contributor` | `prompt.register_builder`, `prompt.register_contributor` |
| `register_autocomplete_*` | `autocomplete.register_*` |
| `register_view`, `register_ui_views` | `ui.register_view`, `ui.register_layout` |
| `register_theme`, `register_action`, `register_editor`, remaining `register_ui_*` | `ui.register_theme`, `ui.register_action`, `ui.register_editor`, `ui.register_*` |

- [x] **If approved, move one domain at a time.** Extract its bindings from `make_mote_table` following [`host/sessions.rs`](../../src/extensions/host/sessions.rs). Keep `on`, `emit` and `promise` at the root. Update `NOT_IN_A_LOOK` and the guard test that currently scans only root `register_*` names. Namespace alone does not determine whether a registration is legal inside a look. Update bundled Lua, plugins, examples, type declarations, embedded test scripts and `lua_api_uses_canonical_locations_only` in the same change as each domain.

**Verify:** exercise both allowed and refused registrations inside `ui.set_look`. Check setup rollback, tool-owner defaults versus look overrides, and that no caller uses a retired name. Run the full offline suite before merging.

## Running the checks

Use the suite and module names above as filters, one at a time. Confirm that the intended tests ran. These are example commands, not results:

```sh
cargo test --locked --lib extensions::host::
cargo test --locked --test agent extensions_storage::
cargo test --locked --test ui queue_plugin::
cargo test --locked
```

Use only scripted replies or fixture transports ([0080](../decisions/0080-offline-model-tests.md)). Check local Markdown links and run `git diff --check` after documentation edits. Once the work ships, move lasting contracts into the design docs and remove this plan and its index links.
