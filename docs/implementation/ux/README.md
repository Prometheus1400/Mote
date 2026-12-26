# UX gap plans

**Proposed · 2026-12-26** · Composer editing keys are partly done ([status](composer-editing-keys.md#status)); external editor is done ([0087](../../decisions/0087-composer-editor-and-newline.md)) · [Evidence and ranking](../../research/ux-gaps.md) · [Implementation plan](../../implementation-plan.md) · [Frontend design](../../design/frontend.md)

Ten plans close the serious gaps. Two small foundations come first because several plans need them. Work then runs in four waves, limited mainly by who owns `src/frontend/core.rs`.

## Order

| Wave | Plan | Needs | Main files |
| --- | --- | --- | --- |
| 0 | [F1 · Action conditions and results](#f1-action-conditions-and-results) | — | `contracts.rs`, `extensions/host.rs`, `frontend/ui.rs`, `frontend/composer.rs` |
| 0 | [F2 · List picker](#f2-list-picker) | — | new `frontend/list_picker.rs`, `frontend/core.rs` |
| 1 | [Interrupt and queue](interrupt-and-queue.md) | F1 | `session.rs`, `contracts.rs`, `frontend/core.rs` |
| 1 | [Composer editing keys](composer-editing-keys.md) (partly done) | — | `frontend/composer.rs` |
| 1 | [First run](first-run.md) | F2 | `main.rs`, `launcher/runtime.rs`, `frontend/core.rs` |
| 2 | [Sessions](sessions.md) | F2 | `main.rs`, `headless.rs`, `bundled/store/sqlite.lua` |
| 2 | [Errors and retry](errors-and-retry.md) | Interrupt and queue | `agent_loop.rs`, `session.rs`, `providers/**` |
| 2 | [Prompt history](prompt-history.md) | F1, F2, editing keys | new `frontend/history.rs`, `frontend/composer.rs` |
| 3 | [File mentions](file-mentions.md) | — | new `file_index.rs`, `extensions/host.rs` |
| 3 | [Context usage](context-usage.md) | — | `frontend/core.rs`, `frontend/ui.rs` |
| 3 | [Rewind](rewind.md) | F1, F2, sessions | `headless.rs`, `store.rs` |
| 4 | [Attachments](attachments.md) | Editing keys, prompt history | `contracts.rs`, `prepare.rs`, `providers/**` |

If only one thing ships, ship interrupt and queue: it is the only plan here that stops Mote discarding text a user typed.

## Shared-file conflicts

One writer per file at a time, as the [implementation plan](../../implementation-plan.md) requires.

| File | Plans that change it | How to sequence |
| --- | --- | --- |
| `src/frontend/core.rs` | All except editing keys and file mentions | One integration owner. Feature workers put logic in new modules and hand over a small patch. |
| `src/frontend/loop.rs` | F2, first run, sessions, prompt history, rewind | Same owner as `core.rs` |
| `src/frontend/composer.rs` | F1, editing keys, prompt history, attachments, file mentions | In that order |
| `src/frontend/ui.rs` | F1, file mentions, context usage | F1 first; the other two touch separate functions |
| `src/session.rs` | Interrupt and queue, errors and retry | In that order: retry builds on the paused-queue state |
| `src/contracts.rs` | F1, interrupt and queue, errors and retry, sessions, attachments | Freeze each plan's types before its workers start |
| `src/headless.rs` | Sessions, first run, errors and retry, rewind | Sessions before rewind |
| `types/mote.lua`, `src/extensions/host.rs` | F1, prompt history, file mentions | Append new API sections; avoid reordering |

The preset, effort, external-editor and in-place expansion work now in progress also edits `core.rs`, `loop.rs`, `ui.rs` and `extensions/assets.rs`. Land that first, then re-check every line number in these plans.

## F1: Action conditions and results

**Problem.** A global Lua action can bind a key, but it runs in every state and can do almost nothing. Only the effort owner's (`mote.keys.effort`) result reaches the status line (`src/frontend/ui.rs:1308` `after_action_with_result`). A plugin therefore cannot say "Esc interrupts only while a turn runs" or change the draft.

**Change.** Actions gain conditions, a fuller context and a result table. The effort action's string result keeps working and becomes available to every owner.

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
---@field status? string               -- one line, sanitised
---@field draft? string                -- replaces the draft as one undo step
---@field cursor? integer              -- defaults to the end of the new draft
---@field edit? string                 -- a named composer edit
---@field command? string              -- "/name args", run as if submitted

---@alias MoteActionHandler fun(ctx: MoteActionContext): MoteActionResult|string|nil
```

Rust side:

- `ActionCondition` and `when: Vec<ActionCondition>` on `ViewActionRegistration` (`src/contracts.rs:1969`), with serde default empty. Unknown names fail registration with a clear diagnostic.
- `ActionState { turn_active, draft_empty, queue_present }` in `RouteContext`. `resolve_global_shortcut` (`src/frontend/composer.rs:1232`) drops registrations whose conditions fail **before** it checks for ties, so two actions can share Esc without a warning.
- `ActionResult::from_json` in `src/frontend/ui.rs`. Apply fields in this order: `draft`, `edit`, `status`, `command`. If the draft changed while the handler ran, drop `draft` and `edit` and say so in the status.
- A key whose conditions all fail falls through to Mote's default behaviour.
- `edit` accepts the names defined in [editing keys](composer-editing-keys.md#named-edits). Until that lands, reject it as unknown.

**Tests** in `tests/ui_hooks.rs`: `conditions_filter_before_shortcut_ties`, `action_result_replaces_draft_as_one_undo_step`, `stale_action_result_never_overwrites_newer_typing`, `string_result_sets_status_for_any_owner`, `unknown_condition_is_a_load_diagnostic`.

## F2: List picker

**Problem.** The model picker (`src/frontend/picker.rs:43` `ModelPicker`) is tied to model entries. Sessions, rewind, login and history search all need the same filter-and-choose list.

**Change.** Add `src/frontend/list_picker.rs`:

```rust
pub struct ListRow {
    pub id: String,                 // opaque to the picker
    pub title: String,
    pub detail: Option<String>,     // muted text on the right
    pub search: String,             // lowercased text the filter matches
    pub disabled: Option<String>,   // reason shown when chosen
}
pub enum ListPurpose { Sessions, Rewind, Login, History }
pub struct ListPicker { /* purpose, title, hint, rows, query, visible, selected, loading */ }
impl ListPicker {
    pub fn open(purpose: ListPurpose, title: &str, hint: &str) -> Self; // starts loading
    pub fn set_rows(&mut self, rows: Vec<ListRow>);  // keeps query and highlighted id
    pub fn styled_frame(&self, width: usize, height: usize, theme: &Theme) -> Vec<StyledLine>;
}
```

- `TerminalCore` gets `list_picker: Option<ListPicker>`, handled beside `picker` in `on_input` (`src/frontend/core.rs:2103`), and `provider_modal_active` (`:793`) includes it.
- Choosing emits `Effect::ListChosen { purpose, id }`. Esc and Ctrl+C close it and keep the draft.
- Filtering matches every space-separated term, case-insensitively, in stable row order. Keys match the model picker: arrows, PageUp/PageDown, Home/End, Enter, Esc.
- Reuse `PickerPresentation` (`picker.rs:395`) for markers, tokens and row limits. Pass `kind = "list"` and `purpose` to the existing `register_ui_picker` hook so presets can restyle it. Leave `ModelPicker` alone.
- It draws in the live area and never enters the alternate screen.

**Tests** in `src/frontend/list_picker.rs`: `filter_matches_all_terms`, `late_rows_keep_highlighted_id`, `disabled_row_explains_and_stays_open`, `escape_keeps_draft`, `narrow_terminal_never_overflows`.

## Rules for every plan

- [AGENTS.md](../../../AGENTS.md) sets the worker model and one-writer rule. Integration tests use scripted models only, as [Decision 0080](../../decisions/0080-offline-model-tests.md) requires.
- Line numbers were read on 2026-12-26 from a tree under active edit. Trust the function name.
- Tests and checks named in these plans are **unrun** until someone records a result.
- "Open decisions" need Kaleb's answer where they change accepted behaviour. Each states a recommendation so work can be prepared.
- Codex links are pinned to `f8cc658`. Pi paths refer to the 1.10.0 npm package. Claude Code pages were read on 2026-12-26.
