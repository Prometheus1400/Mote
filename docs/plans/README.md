# Terminal feature plans

**Proposed · 2026-12-26** · [Interrupt and queue](interrupt-and-queue.md) and [composer editing keys](composer-editing-keys.md#status) are partly built · [Evidence and ranking](../research/ux-gaps.md) · [Frontend design](../design/frontend.md)

The [plugin manager and first-party plugins](plugins.md) have a plan of their own, with its own stages.

These plans close the serious gaps that remain. A small foundation, F1, comes first because several plans need it. Work then runs in four waves, limited mainly by who owns `src/frontend/core.rs`.

## Next round

[Large pastes](large-pastes.md) are what is left of this round. Built: errors and retry ([retrying](../design/session-runtime-and-agent-loop.md#retrying)), [context use](../design/frontend.md#context-use), [file mentions](../design/frontend.md#file-mentions) and [images](../design/tool-system.md#images). The plan does not need F1, prompt history or the rest of the editing keys.

## Order

All open plans. The [next round](#next-round) decides what is built first.

| Wave | Plan | Needs | Main files |
| --- | --- | --- | --- |
| 0 | [F1 · Action conditions and results](#f1-action-conditions-and-results) | — | `contracts.rs`, `extensions/host.rs`, `frontend/ui.rs`, `frontend/composer.rs` |
| 1 | [Interrupt and queue](interrupt-and-queue.md) (partly done) | F1 | `session.rs`, `contracts.rs`, `frontend/core.rs` |
| 1 | [Composer editing keys](composer-editing-keys.md) (partly done) | — | `frontend/composer.rs` |
| 2 | [Prompt history](prompt-history.md) | F1, editing keys | new `frontend/history.rs`, `frontend/composer.rs` |
| 4 | [Large pastes](large-pastes.md) (built on `feat/attachments`, not merged) | — | new `frontend/composer_elements.rs`, `frontend/composer.rs` |

When a plan ships, move what lasts into the [design docs](../README.md) and delete the plan.

## Shared-file conflicts

Several plans change the same files. Have one person or agent change a file at a time.

| File | Plans that change it | How to sequence |
| --- | --- | --- |
| `src/frontend/core.rs` | All except editing keys | Put feature logic in new modules and keep the change here small. |
| `src/frontend/loop.rs` | Prompt history | Same owner as `core.rs` |
| `src/frontend/composer.rs` | F1, editing keys, prompt history, large pastes | In that order |
| `src/contracts.rs` | F1, interrupt and queue | Settle each plan's types first |
| `types/mote.lua`, `src/extensions/host.rs` | F1, prompt history | Append new API sections; avoid reordering |

## F1: Action conditions and results

**Problem.** A global Lua action can bind a key, but it runs in every state and its result can only move the focus (`src/frontend/ui.rs` `after_action`). A plugin therefore cannot say "Esc interrupts only while a turn runs" or change the draft.

**Done:** `when` conditions, and `focus` in the result ([frontend](../design/frontend.md#who-gets-a-key-press)). The rest below is open.

**Change.** Actions gain conditions, a fuller context and a result table. A plain string result is posted as a notice.

```lua
---@alias MoteActionCondition "turn_active"|"idle"|"draft_empty"|"draft_present"|"queue_present"
---@class MoteActionOptions            -- existing class, one new field
---@field when? MoteActionCondition[]  -- all must hold

---@class MoteActionContext            -- existing class, new fields
---@field draft string
---@field cursor integer               -- Unicode scalar offset
---@field turn_active boolean
---@field queued integer
---@field since_last_ms integer|nil    -- time since this action last ran

---@class MoteActionResult
---@field notice? string               -- one line, sanitised
---@field draft? string                -- replaces the draft as one undo step
---@field cursor? integer              -- defaults to the end of the new draft
---@field edit? string                 -- a named composer edit
---@field command? string              -- "/name args", run as if submitted

---@alias MoteActionHandler fun(ctx: MoteActionContext): MoteActionResult|string|nil
```

Rust side:

- `ActionCondition` and `when: Vec<ActionCondition>` on `ViewActionRegistration` (`src/contracts.rs:1969`), with serde default empty. Unknown names fail registration with a clear diagnostic.
- `ActionState { turn_active, draft_empty, queue_present }` in `RouteContext`. `resolve_global_shortcut` (`src/frontend/composer.rs:1232`) drops registrations whose conditions fail **before** it checks for ties, so two actions can share Esc without a warning.
- `ActionResult::from_json` in `src/frontend/ui.rs`. Apply fields in this order: `draft`, `edit`, `notice`, `command`. If the draft changed while the handler ran, drop `draft` and `edit` and post a notice saying so.
- A key whose conditions all fail falls through to Mote's default behaviour.
- `edit` accepts the names defined in [editing keys](composer-editing-keys.md#named-edits). Until that lands, reject it as unknown.

**Tests** in `tests/ui_hooks.rs`: `conditions_filter_before_shortcut_ties`, `action_result_replaces_draft_as_one_undo_step`, `stale_action_result_never_overwrites_newer_typing`, `string_result_posts_a_notice`, `unknown_condition_is_a_load_diagnostic`.

## List picker

Built with sessions: [`src/frontend/list_picker.rs`](../../src/frontend/list_picker.rs). Whoever opens a `ListPicker` keeps it in its own field, handles its keys and acts on the chosen row's `id`. [`core/sessions.rs`](../../src/frontend/core/sessions.rs) is the example. A look restyles it through the model picker's presentation, so there is no separate hook.

## Rules for every plan

- Tests use scripted models only ([0080](../decisions/0080-offline-model-tests.md)).
- Line numbers were read on 2026-12-26 and have moved since. Trust the function name.
- Tests and checks named in these plans are **unrun** until someone records a result.
- "Open decisions" need Kaleb's answer where they change accepted behaviour. Each states a recommendation so work can be prepared.
- Codex links are pinned to `f8cc658`. Pi paths refer to the 1.10.0 npm package. Claude Code pages were read on 2026-12-26.
