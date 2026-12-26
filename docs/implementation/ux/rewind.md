# Rewind to an earlier prompt

**Proposed · 2026-12-26** · [Ranking](../../research/ux-gaps.md) · [Order and foundations](README.md) · Builds on decisions [0003](../../decisions/0003-linear-history-and-forks.md), [0072](../../decisions/0072-session-extension-lifetime.md) and [0076](../../decisions/0076-implementation-defaults.md)

**Goal:** when a conversation goes wrong, pick an earlier prompt, change it and try again. The original conversation stays available.

## Today

- `/fork <position>` exists and works (`src/headless.rs:1163`). It needs a history position, and the interface never shows one (`src/commands.rs:337`).
- A fork copies history into a new session and switches to it. Decision 0003 chose this over a tree inside one session.
- Forking needs a finished boundary: no open tool calls, and not directly after an unanswered prompt (`src/store.rs:223` `validate_fork_entries`). Position 0 is rejected.

## Behaviour

Press Esc twice with an empty composer while idle, or run `/rewind`:

```text
Rewind to before a prompt · files are not changed
> now update the changelog                      3 minutes ago
  use the existing helper instead               12 minutes ago
  fix the retry countdown so Esc cancels it     20 minutes ago
Enter rewind · Esc close
```

Choosing a prompt:

1. Forks the session just before that prompt.
2. Switches to the fork and prints the usual session boundary.
3. Puts the chosen prompt in the composer, ready to edit.
4. Shows `rewound · original kept as "<name>" in /resume`.

Nothing is sent until the user presses Enter.

**`/fork` without arguments** copies the whole conversation at the latest finished boundary and switches to it, leaving the composer alone. `/fork <position> [directory]` keeps working.

**Edge cases**

| Case | Result |
| --- | --- |
| First Esc | Status: "Esc again to rewind". It lapses after 500 ms. |
| Turn running | Esc interrupts instead ([interrupt and queue](interrupt-and-queue.md)). `/rewind` says to interrupt first. |
| Queue not empty | Refuse, as `/resume` does |
| The very first prompt | Starts an empty session in the same directory with the prompt in the composer |
| Steering sent mid-turn | Listed like any prompt. The fork ends after the tool results before it. |
| The prompt before it was never answered | Forks before that unanswered prompt too. The row says "also drops the unanswered prompt before it". |
| Prompt had attachments | They return with the draft, once [attachments](attachments.md) exists |
| Prompt covered by a compaction summary | Still listed. Full history is kept, so the fork has the original messages. |
| No prompts yet | Status: "nothing to rewind" |
| Fork fails | Stay in the current session with the draft unchanged |

**Files on disk do not change**, and the picker title says so every time. Someone who expects Claude Code's code restore must not believe their edits were reverted.

## Upstream

- **Codex** uses Esc to start and [Esc again to step back through prompts](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/app_backtrack.rs#L155), then reopens the chosen prompt for editing.
- **Pi** opens its session tree or a list of user messages on a double Esc within 500 ms, by setting (`interactive-mode.js:2614`). `/fork` starts from a chosen prompt (`docs/sessions.md`).
- **Claude Code** opens [a menu on Esc Esc or `/rewind`](https://code.claude.com/docs/en/checkpointing#rewind-and-summarize). It can also restore files it edited, using snapshots taken before each edit.

Mote takes Pi's fork-from-a-prompt model, because it matches Decision 0003 and needs no history format change.

## Design

**Finding targets**, in `src/store.rs` beside `CallTracker`:

```rust
pub struct RewindTarget {
    pub prompt: Pos,             // the user record
    pub text: String,
    pub fork_at: Option<Pos>,    // newest valid boundary before it; None means a new session
    pub skipped_prompts: usize,  // unanswered prompts dropped as well
}
pub fn rewind_targets(records: &[Record]) -> Vec<RewindTarget>;
```

- One forward pass with the existing `CallTracker` records the latest valid boundary before each user entry. It uses the same rule as `validate_fork_entries`, so the picker never offers a fork the store would refuse.
- Host control records such as effort and names do not affect boundaries (`observe_meta` ignores extension entries).

**Headless**, in `src/headless.rs`:

```rust
pub async fn rewind_targets(&self) -> ResultOf<Vec<RewindTarget>>;   // reads confirmed history in pages
pub async fn rewind(&self, prompt: Pos) -> ResultOf<RewindResult>;   // forks or creates, then enters
pub struct RewindResult { pub descriptor: SessionDescriptor, pub draft: String }
```

- `rewind` recomputes the target from history instead of trusting a boundary sent by the frontend.
- It takes the operation guard once and uses the internal parts of `fork` and `create`, so nothing else can run in between.
- **Model and effort carry over.** A fork at an old position would otherwise return to the model and effort recorded back then. Carry the current choices, as `reload` does with `effort_carry` (`src/headless.rs:1193`), and record them in the new session.

**Frontend**

- Port methods `rewind_targets` and `rewind`, with "not available" defaults.
- Effects `RewindOpen` and `Rewind { prompt }`. On success, emit `Attach` and load the draft once the new session is attached, so the switch cannot clear it.
- Picker rows use [F2](README.md#f2-list-picker) with `ListPurpose::Rewind`, newest first, showing the first line of each prompt.
- Ages come from the session's saved times only if records gain timestamps. They have none today, so **omit ages in the first version** and show the prompt number instead. The mock-up above shows the later form.

**Lua default** in `plugins/keys/init.lua`, using [F1](README.md#f1-action-conditions-and-results):

```lua
mote.register_action("rewind", function(ctx)
  if ctx.since_last_ms and ctx.since_last_ms <= 500 then return { command = "/rewind" } end
  return { status = "Esc again to rewind" }
end, { scope = "global", shortcut = "escape", when = { "idle", "draft_empty" } })
```

It shares Esc with the interrupt action. Their conditions never hold together, and F1 filters by condition before it checks for ties.

## Files

| File | Change |
| --- | --- |
| `src/store.rs` | `rewind_targets` |
| `src/headless.rs` | Targets, rewind, carried settings, `/fork` with no position |
| `src/commands.rs` | `/rewind`; `/fork` needs 0 arguments instead of 1 |
| `src/frontend/session_port.rs`, `core.rs`, `loop.rs` | Port, effects, draft after attach |
| `plugins/keys/init.lua`, `types/mote.lua` | Double Esc |

No saved format changes. Forks use the existing `fork` store operation, so custom stores work unchanged.

## Work orders

| Order | Work | Needs |
| --- | --- | --- |
| A | `rewind_targets` and its unit tests | — |
| B | Headless rewind, carried settings, `/fork` default | A, sessions |
| C | Picker, effects, draft, Lua action | B, F1, F2 |

## Tests

| Test | File | Asserts |
| --- | --- | --- |
| `targets_match_fork_validation` | `src/store.rs` | Every offered boundary passes `validate_fork_entries` for histories with tools, steering, interrupts and extension records |
| `unanswered_prompt_walks_back_further` | `src/store.rs` | Boundary and `skipped_prompts` |
| `first_prompt_has_no_boundary` | `src/store.rs` | `fork_at` is `None` |
| `rewind_restores_prompt_and_keeps_original` | `tests/extensions_storage.rs` | Child history ends before the prompt; the parent is unchanged |
| `rewind_first_prompt_creates_empty_session` | `tests/extensions_storage.rs` | Same directory, no records |
| `rewind_carries_current_model_and_effort` | `tests/reasoning_effort.rs` | The next scripted request uses the current choices |
| `rewound_request_excludes_later_history` | `tests/extensions_storage.rs` | The scripted model sees nothing after the boundary |
| `double_escape_opens_rewind_only_when_idle_and_empty` | `tests/terminal_controls.rs` | Timing with a fake clock; running and draft cases |
| `failed_rewind_keeps_session_and_draft` | `tests/terminal_controls.rs` | Same ID, draft and status |
| `fork_without_position_uses_latest_boundary` | `tests/terminal_controls.rs` | Correct position |

## Acceptance

1. Hold a three-prompt scripted conversation with one file edit. Rewind to the second prompt, change it and send it. The request contains only the first exchange and the new prompt, and the edited file is untouched.
2. `/resume` lists the original, which opens with all three prompts.
3. `/fork 4` still behaves as before.

## Risks and open decisions

| Question | Recommendation |
| --- | --- |
| Each rewind adds a session, so the list can fill with near copies. | Accept it. The picker marks forks. Consider hiding untouched forks if it becomes a problem. |
| Should files be restored too? | Not here. An extension can save snapshots from tool events and offer its own action. |
| Can the draft hold the old prompt when the user has typed something? | The double press requires an empty draft. For `/rewind`, the command itself was the draft. |
