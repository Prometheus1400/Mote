# Interrupt and queued input

**Partly built · 2026-12-26.** Built: Esc stops the turn and keeps the draft, undelivered steering returns to the composer ([0097](../decisions/0097-undelivered-input.md)), follow-ups pause after a stop, and `/steer` and `/followup` keep new lines. Not built: Alt+Up and `/edit-queue`, Enter to resume, undoable clearing, the second Ctrl+C to quit, and the labelled queue sections · [Ranking](../research/ux-gaps.md) · [Order and foundations](README.md) · Builds on decisions [0005](../decisions/0005-queued-follow-ups.md), [0006](../decisions/0006-steering-after-tool-batches.md), [0051](../decisions/0051-interrupt-shortcut.md) and [0075](../decisions/0075-turn-boundaries.md)

> Managing the queue now belongs to the [plugin plan](plugins.md#stash-queue-and-history), which follows Kaleb's Pi setup.

**Goal:** Esc stops the turn, and text the user typed is never discarded without a way back.

## Today

Read from source, not reproduced:

- Esc with text clears the draft, and `load_draft` also wipes the undo history (`src/frontend/core.rs:2103` `on_input`, `:880` `clear_draft`, `src/frontend/composer.rs:363`).
- Steering waiting for the next step is returned with the ending: `LiveEvent::Interrupted` and `LiveEvent::Failed` carry `undelivered`, in send order, and the queue is published without it. Nothing is sent by itself.
- After an interrupt or a failure, follow-ups pause and say so in the queue (`PendingInput.held`, the `paused` row). A follow-up joining an empty queue while idle still starts at once.
- `/remove-followup N` numbers follow-ups only, as the queue shows them. The command sends the text shown at that number, and the session refuses when that text has moved.
- `/steer` and `/followup` keep the text as typed after the command word.
- One Ctrl+C on an empty idle composer quits.

## Behaviour

| Key | State | Result |
| --- | --- | --- |
| Esc | Menu, picker or focused view open | Closes or is handled there, as now |
| Esc | Turn running, including a retry wait | Interrupts. The draft stays. |
| Esc | Idle, draft has text | Clears the draft as one undoable edit |
| Esc | Idle, draft empty | Nothing here; a double press [opens `/rewind`](../design/frontend.md#changing-session) |
| Ctrl+C | Turn running | Interrupts, as now |
| Ctrl+C | Idle, draft has text | Clears the draft as one undoable edit |
| Ctrl+C | Idle, draft empty | "Press Ctrl+C again to exit". A second press within 1 second exits. |
| Alt+Up | Anything queued | Moves all queued text into the composer |
| Enter | Idle, draft empty, queue paused | Runs the paused queue |

`/edit-queue` does the same as Alt+Up, for terminals that do not send Option as Meta.

**Taking text back.** Queued messages go into the composer in delivery order, separated by a blank line, above any existing draft. The cursor lands at the end. The edit is one undo step. If nothing is queued, the status says so.

**After an interrupt or failure.** Undelivered steering goes back into the composer, in send order, one message per line group, ahead of any draft. The draft's cursor keeps its place. Queued follow-ups pause. Nothing is sent until the user acts, and the queue shows how to run it:

```text
interrupted
  paused · /resume-followups runs the queue
  ↳ 1. then update the changelog
```

**While running**, the two kinds look different, because they arrive at different times:

```text
  next step: use the existing helper instead
  after this turn: 1. then update the changelog
  Alt+Up to edit
```

Each entry shows at most three lines. Numbers appear only on follow-ups and match `/remove-followup`.

**Edge cases**

- Steering delivered in the same instant as Alt+Up: the session handles one command at a time, so text is either delivered or returned, never both.
- A refused submission (steering, follow-up or command) goes back in front of whatever was typed since, with the cursor kept in that text. Nothing typed is replaced.
- Queued text still disappears when the process exits (Decision 0005). Quitting with a non-empty queue uses the same two-press warning, worded "2 queued messages will be lost".
- `/steer` and `/followup` keep newlines: take the raw text after the command name rather than rejoining split arguments (`core.rs:2814` `submit_command`).

## Upstream

- **Pi** aborts on Esc and moves all queued text into the editor in one action; Alt+Up does it without aborting. Text joins with blank lines ahead of the draft (`pi-coding-agent/dist/modes/interactive/interactive-mode.js:2599`, `:4137`). Ctrl+C clears, then exits on a second press within 500 ms (`:3671`).
- **Codex** shows steering and queued messages [in separate sections, three lines each](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/bottom_pane/pending_input_preview.rs#L25), and [restores queued input](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/chatwidget/input_restore.rs#L489) after an interrupt.
- **Claude Code** [sends queued messages right after Esc](https://code.claude.com/docs/en/interactive-mode#when-claude-code-sends-what-you-queued) and lets Up take them back.

Mote keeps the queue paused rather than following Claude Code, because Decision 0005 already requires an explicit resume.

## Design

**Rust mechanism**

```rust
// src/contracts.rs (implemented)
pub enum PendingKind { Steering, FollowUp }
pub struct PendingInput { pub id: QueueId, pub kind: PendingKind, pub text: String, pub held: bool }
// Snapshot.pending_input and LiveEvent::PendingInput carry Vec<PendingInput>.
// LiveEvent::Interrupted and LiveEvent::Failed carry `undelivered: Option<Undelivered>`; Snapshot.ended_undelivered has the same type.
// `Undelivered { id, texts }`: `id` is unique in the process.
```

- `InboxState::take_undelivered(&mut self)` in `src/session.rs` drains the steering that was never delivered, in order, and publishes the queue without it. `finish_interrupted`, `finish_failed` and `handle_save_fault` call it before `clear_finished_turn`. Each of them sends the list in its terminal event.
- `finish_failed` pauses follow-ups as `finish_interrupted` does. A resume that arrives while cancelling leaves the queue unpaused (`resume_requested`).
- A follow-up joining an empty queue clears the pause, so only older held work is held.
- The frontend puts the returned text in the composer (`TerminalCore::restore_undelivered`, `restore_before_draft`). Accepted control replies no longer clear the draft.
- A save fault ends the session, so the unsent steering is not put in the composer. `TerminalCore::unsent_block` writes it to the transcript, labelled "Not sent", with its line breaks kept (the event loop draws pending commits before the exit).
- Overflow: the session keeps the last ended turn's undelivered steering in `Snapshot.ended_undelivered` until the next turn starts. Each batch is an `Undelivered { id, texts }` whose `id` is unique in the process (turn numbers are not, because a reopened session counts from 1 again). The live event and the snapshot carry the same type, and `TerminalCore::restore_batch` restores each id once, so a reattach, a reload, a late live event or a session switch never adds a second copy, and a new batch with the same turn number is still restored.
- `begin_turn` (`src/session.rs:1292`) also clears steering. Steering must already be empty there; add a debug assertion.
- `Command::TakePending { reply }` and `Session::take_pending() -> ResultOf<PendingInput>` drain both queues, clear the pause and publish.
- `SessionPort::take_pending()` (`src/frontend/session_port.rs`), implemented in `src/headless.rs`. `change_queue(QueueChange::Take { ids })` now removes any messages by id, so this may need no method of its own.
- `Effect::TakePending` and `TerminalCore::on_pending_taken(reply)`.
- `Composer::clear_undoable()` replaces the whole draft through `apply_edit_ops`. `TerminalCore::clear_draft` uses it for Esc and Ctrl+C. Accepted submissions keep using `load_draft`.
- `quit_armed: Option<Instant>` in `TerminalCore`, using the injected clock in `src/frontend/clock.rs`.

**Lua defaults**

New plugin `plugins/keys/init.lua`, owner `mote.keys.default`, registered as `Load::Default` in `src/extensions/assets.rs`:

```lua
mote.register_action("interrupt", function() end,
  { scope = "global", shortcut = "escape", when = { "turn_active" } })
mote.register_action("edit-queue", function() return { command = "/edit-queue" } end,
  { scope = "global", shortcut = "alt+up", when = { "queue_present" } })
```

`after_action` (`src/frontend/ui.rs:1323`) already treats a global action named `interrupt` as an interrupt. Vim-style editors still see Esc first.

Queue views (`render_queue` in `plugins/presets/activity.lua`, and the claude-code and codex presets) receive `pending_input` as rows of `{ id, kind, text, number, held }`. `number` is set on follow-ups only and `held` marks a paused queue. Steering has no `number` key, so a plugin never shows one for it. Mote is pre-release, so the old flat array is gone.

## Files

| File | Change |
| --- | --- |
| `src/contracts.rs` | `PendingInput`, snapshot and event types |
| `src/session.rs` | `hold_undelivered`, `TakePending`, fixed endings |
| `src/headless.rs`, `src/frontend/session_port.rs` | Port method |
| `src/frontend/core.rs`, `src/frontend/loop.rs` | Key handling, new effect, quit confirmation, raw command text |
| `src/frontend/composer.rs` | `clear_undoable` |
| `src/frontend/ui.rs:906` | Queue view data |
| `src/commands.rs:337` | `/edit-queue` definition, frontend target |
| `plugins/presets/activity.lua` (queue rows in the presets), `src/frontend/native.rs` (queue rows with no preset) | Defaults |

No saved format changes. The queue stays in memory.

## Work orders

| Order | Work | Owns | Needs |
| --- | --- | --- | --- |
| A | Types, `hold_undelivered`, `take_pending`, session tests | `contracts.rs`, `session.rs` | — |
| B | Port, effects, key handling, quit confirmation | `core.rs`, `loop.rs`, `session_port.rs`, `headless.rs` | A |
| C | Undoable clear | `composer.rs` | — |
| D | Lua actions, queue widget, help text | `plugins/**`, `assets.rs`, `commands.rs` | F1, B |

## Tests

All use scripted models.

| Test | File | Asserts |
| --- | --- | --- |
| `interrupt_returns_undelivered_steering_in_send_order` | `src/session.rs` | Undelivered steering comes back in order; follow-ups stay held |
| `failed_turn_returns_steering_and_holds_older_followups` | `src/session.rs` | Same after `StepEnd::Failed`, including after a retry |
| `resume_during_cancel_leaves_queue_running` | `src/session.rs` | Existing resume rule survives |
| `take_pending_is_atomic_with_step_boundary` | `src/session.rs` | Each message is delivered or returned exactly once |
| `escape_interrupts_active_turn_and_keeps_draft` | `tests/terminal_controls.rs` | One cancel, draft unchanged |
| `escape_clear_can_be_undone` | `src/frontend/core.rs` | Undo restores text and cursor |
| `idle_ctrl_c_needs_two_presses` | `src/frontend/core.rs` | One press never quits; expiry resets it |
| `remove_followup_numbers_follow_ups_only_and_names_the_message` | `src/frontend/core.rs` | The numbered row is the one removed |
| `edit_queue_joins_before_existing_draft` | `src/frontend/core.rs` | Order, blank lines, single undo step |
| `vim_editor_sees_escape_before_interrupt` | `tests/ui_hooks.rs` | Editor handling prevents the cancel |

The existing test at `src/frontend/core.rs:4576` expects one press to quit and Esc never to interrupt. Update it on purpose, and keep `cancel_between_edits_interrupted_after_save_confirm_pauses_followups` (`src/session.rs:4577`) passing.

## Acceptance

1. During a scripted tool batch, press Enter with a correction, then Esc. The correction stays visible as paused, and Enter runs it.
2. Repeat with Alt+Up. The text is in the composer, the queue is empty, and history has no copy of it.
3. `cargo test --locked --test ui terminal_controls::` and the `session` unit tests pass.

## Risks and open decisions

| Question | Recommendation |
| --- | --- |
| Should failure pause follow-ups? Decision 0075 only covers cancellation. | Yes, and implemented. Running queued work after a failure is surprising. Record it as an amendment. |
| Should Enter on an empty composer resume a paused queue? | Yes, because the hint is on screen. `/resume-followups` remains. |
| Should Esc return queued text to the composer, as Pi does? | No. Keep it paused and visible; Alt+Up is one key away. |
| Decision 0051 says Mote provides no fallback binding, yet Ctrl+C works without a plugin host. | Keep Ctrl+C. Esc ships as an ordinary replaceable action. |
| Some terminals delay a lone Esc to detect Alt sequences. | Check in tmux and over SSH during acceptance. |
