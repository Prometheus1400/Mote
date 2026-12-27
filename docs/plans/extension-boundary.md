# Extension API and the Rust–Lua boundary

**Proposed · 2026-12-27** · [Extension host](../design/extension-host.md) · [Lua API](../../types/mote.lua)

The audit covered the 16 first-party plugins, bundled Lua and their Rust bindings at `b0af240`. It found no production dispatch by first-party plugin owner. The strongest coupling comes from names that change host behaviour and policy that a replacement plugin can't change. This was a source review. The checks below have not been run.

Keep execution, cancellation, terminal measurement and native fallbacks in Rust. A replacement plugin should be able to choose different behaviour through the same public API. Start with the contracts that can silently change what runs. Settle names last.

## First fixes

- [ ] **Separate public exports from host callbacks.** In the [host](../../src/extensions/host.rs), `apply_pending` puts listeners, tool handlers and explicit exports in the same map. `mote.extensions.get` and `exports` expose it. Check that another plugin sees only deliberate exports and that exporting `tool.foo` cannot replace the same owner's handler for `foo`.
- [ ] **Separate view identity, data and replacement.** The [frontend](../../src/frontend/ui.rs) gives views named `queue` or `spinner` special data and suppresses native rows before placement. Let a view request data independently of taking over a native surface. Check that an unrelated `queue` view leaves the native queue visible and that renaming a [replacement](../../plugins/queue/init.lua) changes nothing.
- [ ] **Move guidance rules into Lua.** [Rust discovery](../../src/context.rs) picks `AGENTS.md` files, appends `.agents/skills` even in `list_skills`, and resolves duplicate skill names. Keep bounded reads, traversal and metadata parsing in Rust. Check that the [skills contributor](../../bundled/context/skill-guidance.lua) can use a shared directory and change which duplicate wins without changing [project instructions](../../bundled/context/project-guidance.lua) or Rust ([0061](../decisions/0061-project-guidance.md)).

## Registration and headless runs

- [ ] **Specify when registrations take effect.** The host accepts late tool filters, but [tool construction](../../src/headless.rs) reads a load-time snapshot. Commands and listeners use live registrations. Classify each registration as setup-only or live. Check that a filter registered from a callback either affects listing and dispatch or raises a clear error at registration.
- [ ] **Separate timers from redraws.** [Subagent silence notifications](../../plugins/subagents/init.lua) use `mote.ui.after`, which never fires headless. Check that a non-UI timer fires during a headless run and that reload cancels it. Leave redraws on the frontend clock.
- [ ] **Distinguish busy history from a failed write.** [Todo](../../plugins/todo/init.lua) and [stash](../../plugins/stash/init.lua) retry every append error on a UI timer. Check that a change made while history is busy persists once writing is allowed, and a permanent error reaches the user instead of scheduling another retry.

## Rendering and plugin cooperation

- [ ] **Share tool header fields.** [Single calls](../../src/frontend/tool_presentation.rs) omit the resolved `kind` and MCP `server` that [groups](../../src/frontend/tool_presentation/group_context.rs) receive. [The tools plugin](../../plugins/tools/init.lua) guesses the kind from five names. Check a custom read tool and an MCP call both alone and in a group, without adding raw inputs or results to the header.
- [ ] **Let Lua style previews.** [The preview helper](../../src/frontend/ui_helpers.rs) chooses omission text, dim styling and when a command's gutter closes. Check that two looks can choose different wording and gutters while sharing Rust's width and clipping code.
- [ ] **Scope autocomplete refresh.** [File indexing](../../src/extensions/host/files.rs) marks suggestions stale globally. Check that an unrelated file search leaves an open menu alone and that a contributor other than [file mentions](../../bundled/mentions/init.lua) can refresh its own results.
- [ ] **Discover providers by capability** ([0030](../decisions/0030-host-managed-provider-discovery.md)). The audit found 20 calls to `mote.extensions.exports()` in 11 plugin files. [Presets](../../plugins/presets/init.lua) lists its consumers, and seven files give `mote.widgets` special precedence for margins. Keep option merging and margin precedence in Lua. Check that a third-party view can take options from a look without editing the preset plugin, in either load order and without `mote.widgets` installed.

## Public API review

- [ ] Give [web search](../../plugins/web-search/init.lua) a stable way to detect `web_search_unsupported` without matching Rust debug text. Check with a scripted provider failure.
- [ ] Type the awaited `tool_result_accepted` event. Pick one of `name`, `tool` and `tool_name` in [the payload](../../src/headless.rs), and one spelling for activation in `MoteViewNode`. Check the bindings, types and all callers agree.
- [ ] Decide whether to group registrations with the operations they configure. The current convention puts 33 `register_*` functions at the root. The examples below are proposals, not accepted API names.

| Today | Possible grouping |
| --- | --- |
| `register_export`, `extensions.get` | `extensions.export`, `extensions.get` |
| `register_tool`, `register_tool_filter`, `register_tool_check` | `tools.register`, `tools.register_filter`, `tools.register_check` |
| `register_tool_detail` (default), `register_ui_tool_detail` (override) | `tools.register_detail`, `ui.register_tool_detail` |
| `register_view`, `register_ui_views` | `ui.register_view`, `ui.register_layout` |
| `register_prompt_contributor`, `register_autocomplete_ranker` | `prompt.register_contributor`, `autocomplete.register_ranker` |
| `register_store`, `register_context` | `store.register`, `context.register` |

If the grouping changes, update `make_mote_table`, its canonical-location test, Lua types, callers and docs together. Keep one spelling per operation. Consider splitting the bindings by namespace as in [the session bindings](../../src/extensions/host/sessions.rs).

The store contract's `legacy_jsonl` flag and migration already have a [removal item](../open-work.md#known-defects). Track that work there.
