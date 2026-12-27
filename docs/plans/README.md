# Terminal feature plans

**Proposed · 2026-12-26** · [Interrupt and queue](interrupt-and-queue.md) and [composer editing keys](composer-editing-keys.md#status) are partly built · [Evidence and ranking](../research/ux-gaps.md) · [Frontend design](../design/frontend.md)

The [plugin manager and first-party plugins](plugins.md) have a plan of their own, with its own stages.

Nine plans close the serious gaps that remain. A small foundation, F1, comes first because several plans need it. Work then runs in four waves, limited mainly by who owns `src/frontend/core.rs`.

## Next round

Four plans: [errors and retry](errors-and-retry.md), [file mentions](file-mentions.md), [context usage](context-usage.md) and [images and large pastes](attachments.md). Checked against `main` at `96ed416` on 2026-12-26. None needs F1, prompt history or the rest of the editing keys.

| Step | Work | Main files | Needs |
| --- | --- | --- | --- |
| 1a | Retry policy, wait loop, `Retry-After` (errors A, B) | `agent_loop.rs`, `contracts.rs`, `session.rs`, `providers/**` | — |
| 1b | Context usage (A to C) | new `frontend/usage.rs`, `frontend/core.rs`, `frontend/ui.rs` | — |
| 1c | File index and its Lua functions (mentions A, B) | new `file_index.rs`, `context.rs`, `extensions/host.rs` | — |
| 2b | Mentions in the composer (C, D) | `frontend/composer.rs`, `frontend/ui.rs`, new `plugins/mentions/` | 1c |
| 3a | `/retry`, countdown and error report (errors C, D) | `session.rs`, `headless.rs`, `frontend/core.rs`, `frontend/render.rs` | 1a |
| 3b | Collapsed pastes (attachments A) | new `frontend/composer_elements.rs`, `frontend/composer.rs` | 2b |
| 4 | Images (attachments B to E) | `contracts.rs`, `session.rs`, `prepare.rs`, `providers/**` | 3a, 3b |

Work in one step can run at the same time in separate worktrees. `frontend/core.rs` has one owner per step: 1b, 3a. In step 3, 3b's submit and restore change in `core.rs` lands after 3a. Each row ships on its own, with its design doc change and the full test run.

**Answers needed from Kaleb**

| Question | Blocks | Recommendation |
| --- | --- | --- |
| The native look has no footer or activity row ([0089](../decisions/0089-minimal-native-look-and-notices.md)), so a retry countdown and context use would be invisible by default. May the native look show them? | 1b, 3a | Yes, narrowly: one live row while waiting to retry, and one notice when the context passes 70%. Record it as an amendment to 0089 |
| Should a user entry hold images itself, rather than a separate extension entry before it? | 4 | Yes. See [images in history](attachments.md#images-in-history) |
| Five attempts over about 15 seconds? [0037](../decisions/0037-bounded-model-retries.md) allows one retry | 1a | Yes, with a record that replaces 0037 |

## Order

All nine plans. The [next round](#next-round) decides what is built first.

| Wave | Plan | Needs | Main files |
| --- | --- | --- | --- |
| 0 | [F1 · Action conditions and results](#f1-action-conditions-and-results) | — | `contracts.rs`, `extensions/host.rs`, `frontend/ui.rs`, `frontend/composer.rs` |
| 1 | [Interrupt and queue](interrupt-and-queue.md) (partly done) | F1 | `session.rs`, `contracts.rs`, `frontend/core.rs` |
| 1 | [Composer editing keys](composer-editing-keys.md) (partly done) | — | `frontend/composer.rs` |
| 1 | [First run](first-run.md) | — | `main.rs`, `launcher/runtime.rs`, `frontend/core.rs` |
| 2 | [Errors and retry](errors-and-retry.md) | — (the part of interrupt and queue it needs is built) | `agent_loop.rs`, `session.rs`, `providers/**` |
| 2 | [Prompt history](prompt-history.md) | F1, editing keys | new `frontend/history.rs`, `frontend/composer.rs` |
| 3 | [File mentions](file-mentions.md) | — | new `file_index.rs`, `extensions/host.rs` |
| 3 | [Context usage](context-usage.md) | — | `frontend/core.rs`, `frontend/ui.rs` |
| 3 | [Rewind](rewind.md) | F1 | `headless.rs`, `store.rs` |
| 4 | [Attachments](attachments.md) | — | `contracts.rs`, `prepare.rs`, `providers/**` |

When a plan ships, move what lasts into the [design docs](../README.md) and delete the plan.

## Shared-file conflicts

Several plans change the same files. Have one person or agent change a file at a time.

| File | Plans that change it | How to sequence |
| --- | --- | --- |
| `src/frontend/core.rs` | All except editing keys and file mentions | Put feature logic in new modules and keep the change here small. |
| `src/frontend/loop.rs` | First run, prompt history, rewind | Same owner as `core.rs` |
| `src/frontend/composer.rs` | F1, editing keys, prompt history, attachments, file mentions | In that order |
| `src/frontend/ui.rs` | F1, file mentions, context usage | F1 first; the other two touch separate functions |
| `src/session.rs` | Interrupt and queue, errors and retry | In that order: retry builds on the paused-queue state |
| `src/contracts.rs` | F1, interrupt and queue, errors and retry, attachments | Settle each plan's types first |
| `src/headless.rs` | First run, errors and retry, rewind | In that order |
| `types/mote.lua`, `src/extensions/host.rs` | F1, prompt history, file mentions | Append new API sections; avoid reordering |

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
