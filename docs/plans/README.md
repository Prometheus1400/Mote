# Terminal feature plans

**Proposed · 2026-12-26** · [Interrupt and queue](interrupt-and-queue.md) and [composer editing keys](composer-editing-keys.md#status) are partly built · [Evidence and ranking](../research/ux-gaps.md) · [Frontend design](../design/frontend.md)

These plans close the serious gaps that remain. A small foundation, F1, comes first because several plans need it. Work then runs in waves, limited mainly by who owns `src/frontend/core.rs`.

## Order

Open terminal plans.

| Wave | Plan | Needs | Main files |
| --- | --- | --- | --- |
| 0 | [F1 · Action conditions and results](#f1-action-conditions-and-results) | — | `contracts.rs`, `extensions/host.rs`, `frontend/ui.rs`, `frontend/composer.rs` |
| 1 | [Interrupt and queue](interrupt-and-queue.md) (partly done) | F1 | `session.rs`, `contracts.rs`, `frontend/core.rs` |
| 1 | [Naming composer edits from Lua](composer-editing-keys.md) (the keys are built) | F1 | `frontend/composer.rs` |

When a plan ships, move what lasts into the [design docs](../README.md) and delete the plan.

## Shared-file conflicts

Several plans change the same files. Have one person or agent change a file at a time.

| File | Plans that change it | How to sequence |
| --- | --- | --- |
| `src/frontend/core.rs` | All except editing keys | Put feature logic in new modules and keep the change here small. |
| `src/frontend/composer.rs` | F1, editing keys | In that order |
| `src/contracts.rs` | F1, interrupt and queue | Settle each plan's types first |
| `types/mote.lua`, `src/extensions/host.rs` | F1 | Append new API sections; avoid reordering |

## F1: Action conditions and results

**Done:** `when` conditions, `draft`, `focus` and `submit` in the result ([frontend](../design/frontend.md#who-gets-a-key-press)), tested in [`action_conditions.rs`](../../tests/action_conditions.rs). Still open: a plain string result posted as a notice, `cursor`, `edit` and `command` in the result, and a fuller action context (`cursor`, `turn_active`, `queued`, `since_last_ms`).

## List picker

Built with sessions: [`src/frontend/list_picker.rs`](../../src/frontend/list_picker.rs). Whoever opens a `ListPicker` keeps it in its own field, handles its keys and acts on the chosen row's `id`. [`core/sessions.rs`](../../src/frontend/core/sessions.rs) is the example. A look restyles it through the model picker's presentation, so there is no separate hook.

## Rules for every plan

- Tests use scripted models only ([0080](../decisions/0080-offline-model-tests.md)).
- Line numbers were read on 2026-12-26 and have moved since. Trust the function name.
- Tests and checks named in these plans are **unrun** until someone records a result; the ones listed under F1 that shipped are in [`action_conditions.rs`](../../tests/action_conditions.rs).
- "Open decisions" need Kaleb's answer where they change accepted behaviour. Each states a recommendation so work can be prepared.
- Codex links are pinned to `f8cc658`. Pi paths refer to the 1.10.0 npm package. Claude Code pages were read on 2026-12-26.
