# Interrupt and queued input

**Proposed · 2026-12-26** · [Ranking](../../research/ux-gaps.md) · [Order and foundations](README.md) · Builds on decisions [0005](../../decisions/0005-queued-follow-ups.md), [0006](../../decisions/0006-steering-after-tool-batches.md), [0051](../../decisions/0051-interrupt-shortcut.md) and [0075](../../decisions/0075-turn-boundaries.md)

**Goal:** Esc stops the turn, and text the user typed is never discarded without a way back.

## Today

Read from source, not reproduced:

- Esc with text clears the draft, and `load_draft` also wipes the undo history (`src/frontend/core.rs:2103` `on_input`, `:880` `clear_draft`, `src/frontend/composer.rs:363`).
- Steering waiting for the next step is cleared when a turn is interrupted or fails (`src/session.rs:1315` `clear_finished_turn`). No event is published, so the queue widget may still show it.
- After an interrupt, follow-ups pause (`:1681` `finish_interrupted`) but nothing on screen says so. After a failure they stop without being marked paused (`:1696` `finish_failed`, `src/headless.rs:1657` `drive_loop`).
- `/remove-followup N` counts displayed rows, which list steering first (`session.rs:1216`), then indexes follow-ups only (`:2175`).
- One Ctrl+C on an empty idle composer quits.

## Behaviour

| Key | State | Result |
| --- | --- | --- |
| Esc | Menu, picker or focused view open | Closes or is handled there, as now |
| Esc | Turn running, including a retry wait | Interrupts. The draft stays. |
| Esc | Idle, draft has text | Clears the draft as one undoable edit |
| Esc | Idle, draft empty | Nothing here; [rewind](rewind.md) uses a double press |
| Ctrl+C | Turn running | Interrupts, as now |
| Ctrl+C | Idle, draft has text | Clears the draft as one undoable edit |
| Ctrl+C | Idle, draft empty | "Press Ctrl+C again to exit". A second press within 1 second exits. |
| Alt+Up | Anything queued | Moves all queued text into the composer |
| Enter | Idle, draft empty, queue paused | Runs the paused queue |

`/edit-queue` does the same as Alt+Up, for terminals that do not send Option as Meta.

**Taking text back.** Queued messages go into the composer in delivery order, separated by a blank line, above any existing draft. The cursor lands at the end. The edit is one undo step. If nothing is queued, the status says so.

**After an interrupt or failure.** Undelivered steering moves to the front of the follow-up queue, and the queue pauses. Nothing runs until the user acts:

```text
interrupted
  paused: 2 queued
  1. use the existing helper instead
  2. then update the changelog
  Enter to run · Alt+Up to edit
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
- Steering sent after final saving begins is still rejected and restored to the draft, as now.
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
// src/contracts.rs
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PendingInput {
    pub steering: Vec<String>,
    pub follow_ups: Vec<String>,
    pub paused: bool,
}
// Snapshot.pending_input and LiveEvent::PendingInput carry PendingInput
// instead of Vec<String> (contracts.rs:1364, :1424).
```

- `InboxState::hold_undelivered(&mut self)` in `src/session.rs`: push remaining steering onto the front of `follow_ups` in order, set `follow_ups_paused` when any follow-up exists, then `publish_pending`. Call it from `finish_interrupted` and `finish_failed` before `clear_finished_turn`.
- Keep the `resume_requested` rule: a resume that arrives while cancelling leaves the queue unpaused.
- `begin_turn` (`src/session.rs:1292`) also clears steering. Steering must already be empty there; add a debug assertion.
- `Command::TakePending { reply }` and `Session::take_pending() -> ResultOf<PendingInput>` drain both queues, clear the pause and publish.
- `SessionPort::take_pending()` (`src/frontend/session_port.rs`), implemented in `src/headless.rs` beside `remove_followup` (`:2830`).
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

The queue widget (`plugins/presets/activity.lua` `render_queue`) receives `steering`, `follow_ups` and `paused`. Keep the flat `pending_input` array in its data for one release so existing user widgets work.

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
| `interrupt_keeps_undelivered_steering_paused` | `src/session.rs` | Text becomes the first follow-up, `paused` is true, one event is published |
| `failure_pauses_followups_and_keeps_steering` | `src/session.rs` | Same after `StepEnd::Failed` |
| `resume_during_cancel_leaves_queue_running` | `src/session.rs` | Existing resume rule survives |
| `take_pending_is_atomic_with_step_boundary` | `src/session.rs` | Each message is delivered or returned exactly once |
| `escape_interrupts_active_turn_and_keeps_draft` | `tests/terminal_controls.rs` | One cancel, draft unchanged |
| `escape_clear_can_be_undone` | `src/frontend/core.rs` | Undo restores text and cursor |
| `idle_ctrl_c_needs_two_presses` | `src/frontend/core.rs` | One press never quits; expiry resets it |
| `remove_followup_ignores_steering_rows` | `src/frontend/core.rs` | The numbered row is the one removed |
| `edit_queue_joins_before_existing_draft` | `src/frontend/core.rs` | Order, blank lines, single undo step |
| `vim_editor_sees_escape_before_interrupt` | `tests/ui_hooks.rs` | Editor handling prevents the cancel |

The existing test at `src/frontend/core.rs:4576` expects one press to quit and Esc never to interrupt. Update it on purpose, and keep `cancel_between_edits_interrupted_after_save_confirm_pauses_followups` (`src/session.rs:4577`) passing.

## Acceptance

1. During a scripted tool batch, press Enter with a correction, then Esc. The correction stays visible as paused, and Enter runs it.
2. Repeat with Alt+Up. The text is in the composer, the queue is empty, and history has no copy of it.
3. `cargo test --locked --test terminal_controls` and the `session` unit tests pass.

## Risks and open decisions

| Question | Recommendation |
| --- | --- |
| Should failure pause follow-ups? Decision 0075 only covers cancellation. | Yes. Running queued work after a failure is surprising. Record it as an amendment. |
| Should Enter on an empty composer resume a paused queue? | Yes, because the hint is on screen. `/resume-followups` remains. |
| Should Esc return queued text to the composer, as Pi does? | No. Keep it paused and visible; Alt+Up is one key away. |
| Decision 0051 says Mote provides no fallback binding, yet Ctrl+C works without a plugin host. | Keep Ctrl+C. Esc ships as an ordinary replaceable action. |
| Some terminals delay a lone Esc to detect Alt sequences. | Check in tmux and over SSH during acceptance. |
