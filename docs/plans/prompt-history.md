# Prompt history

**Proposed · 2026-12-26** · [Ranking](../research/ux-gaps.md) · [Order and foundations](README.md) · Builds on [Decision 0026](../decisions/0026-composer-editing-behavior.md)

> The picker now belongs to the [plugin plan](plugins.md#stash-queue-and-history), which follows Kaleb's Pi setup.

**Goal:** Up brings back what you typed before, in this session or an earlier one, and recalling an old prompt never costs you the draft you were writing.

## Today

- With a UI host, Up on the first row calls `move_vertical`, which returns `false` and does nothing (`src/frontend/composer.rs:716`). Without a host, `on_input` ignores Up and Down (`src/frontend/core.rs:2103`).
- Submitted prompts are saved in session history but cannot be recalled.
- A cleared draft is lost ([interrupt and queue](interrupt-and-queue.md) makes it undoable).
- A plugin cannot add recall well. An action bound to Up would replace cursor movement everywhere.

## Behaviour

| Key | Result |
| --- | --- |
| Up, cursor on the first visual row | Previous prompt. The current draft is kept aside. |
| Down, cursor on the last visual row, while browsing | Next prompt, then the draft you started with |
| Ctrl+R | Search prompts in a picker |
| Any edit | Keeps the text and ends browsing |

- The suggestion menu takes Up and Down first, as now.
- A recalled prompt puts the cursor at the end of its **first** row when moving up and at the end of the draft when moving down. Repeated presses then keep moving through history, even for multi-line prompts.
- At the oldest entry, Up does nothing.
- Recall is a draft change and forms one undo step.

**Search** uses the [list picker](README.md#f2-list-picker). Enter puts the prompt in the composer without sending it. Esc restores the draft. Ctrl+A switches between this directory and all directories.

```text
Prompt history · this directory
> fix the retry countdown so Esc cancels it     2 hours ago
  add a migration test for version 1            yesterday
Enter use · Ctrl+A all directories · Esc close
```

**What is remembered**

| Text | Remembered |
| --- | --- |
| Prompts, steering, follow-ups | Yes, saved |
| Slash commands | Yes, saved, except `/login` and `/logout` |
| Drafts cleared with Esc or Ctrl+C | Yes, for this process only |
| Text starting with a space | No, as in many shells |
| Masked input such as API keys | Never. It does not pass through the draft. |
| The same text twice in a row | Once |
| Entries over 64 KiB | This process only |

**Order.** Up walks prompts from this process first, then saved prompts for the current directory, newest first. A resumed session adds its own earlier prompts if the saved file lacks them, which covers sessions created before this feature.

## Upstream

- **Codex** keeps [`history.jsonl`](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/message-history/src/lib.rs#L1) for all sessions, appends each record with one write, and trims to 80% of a size cap. It recalls on Up only when [the draft is empty or still matches the recalled entry](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/bottom_pane/chat_composer_history.rs#L414). Ctrl+R [searches backwards](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/bottom_pane/chat_composer_history.rs#L601).
- **Pi** keeps 100 entries, saves the draft on entry, and fills history from the session's messages (`pi-tui/dist/components/editor.js:244`, `interactive-mode.js:3407`).
- **Claude Code** recalls from [the first visual row](https://code.claude.com/docs/en/interactive-mode#general-controls) and keeps [ten cleared drafts](https://code.claude.com/docs/en/interactive-mode#bring-back-a-cleared-draft).

Mote follows Claude Code's first-row rule. It is easier to predict than Codex's text match, and it is safe because the draft is kept.

## Design

```rust
// src/frontend/history.rs
pub struct PromptEntry { pub text: String, pub directory: PathBuf, pub at_ms: i64 }

pub struct PromptHistory { /* entries newest last, browse: Option<Browse>, file: Option<HistoryFile> */ }
struct Browse { index: usize, saved: DraftSnapshot }

impl PromptHistory {
    pub fn load(file: Option<HistoryFile>, directory: &Path) -> Self; // called off the UI task
    pub fn record(&mut self, text: &str, persist: bool);
    pub fn previous(&mut self, current: DraftSnapshot) -> Option<String>;
    pub fn next(&mut self) -> Option<Recalled>;  // Entry(String) or Original(DraftSnapshot)
    pub fn rows(&self, all_directories: bool) -> Vec<ListRow>;
}
```

- `Composer` returns a new `DefaultAction::HistoryPrevious` or `HistoryNext` when `move_vertical` cannot move. `UiBridge::route_input` (`src/frontend/ui.rs:1170`) and `TerminalCore::on_input` both pass these to `TerminalCore::recall`.
- `TerminalCore` owns `PromptHistory`. Record in `submit_draft` and `submit_command` when the control reply is accepted, not when Enter is pressed, so a rejected submission is not duplicated.
- Named edits `history_previous` and `history_next` join the [editing names](composer-editing-keys.md#named-edits), so a plugin can bind them to other keys.
- Loading happens on a blocking task after the first frame. Until it finishes, Up uses the entries already in memory. Startup must not wait for it.

**File.** `<data>/prompt-history.jsonl`, using `AppPaths.data` (`src/paths.rs:15`):

```json
{"v":1,"at_ms":1798265268000,"dir":"/home/me/app","text":"fix the retry countdown"}
```

- Create it with mode `0600`. Write each line in one append call so two Mote processes do not mix lines.
- Skip lines that fail to parse, and lines with a newer `v`.
- When the file passes 1 MiB, rewrite the newest 80% to a temporary file and rename it. Take a lock around the rewrite, and skip the rewrite if another process holds it.
- If the file cannot be written, keep working from memory and show one warning.

**Lua.** Users can turn saving off or change the scope in `init.lua`:

```lua
mote.prompt_history.configure({ persist = false, scope = "directory" })  -- or "all"
```

Ctrl+R ships as an action in `plugins/keys/init.lua` that returns `{ command = "/history" }`. `/history` is a built-in frontend command, so it can be replaced.

This file is separate from the session store. Recall works across stores, and a replacement store need not know about it.

## Work orders

| Order | Work | Owns | Needs |
| --- | --- | --- | --- |
| A | `PromptHistory`, file format, trimming | `frontend/history.rs` | — |
| B | Up and Down, recording, undo | `composer.rs`, `core.rs`, `ui.rs` | A, editing keys |
| C | `/history` picker, Ctrl+R | `core.rs`, `loop.rs`, `commands.rs`, `plugins/keys/init.lua` | B, F1, F2 |
| D | `configure`, types, docs | `extensions/host.rs`, `types/mote.lua` | A |

## Tests

| Test | File | Asserts |
| --- | --- | --- |
| `up_then_down_restores_draft_and_cursor` | `history.rs` | Exact text and cursor |
| `up_moves_cursor_before_recalling` | `composer.rs` | A wrapped or multi-line draft uses its rows first |
| `repeated_up_passes_multiline_entries` | `composer.rs` | Three presses reach three entries |
| `editing_ends_browsing` | `composer.rs` | Next Up starts from the newest entry |
| `menu_keeps_up_and_down` | `tests/ui_hooks.rs` | An open menu moves, history does not |
| `rejected_submission_is_not_recorded` | `core.rs` | Only the restored draft remains |
| `login_leading_space_and_masked_text_are_not_saved` | `history.rs` | File content |
| `two_writers_keep_whole_lines` | `history.rs` | Concurrent appends all parse |
| `trim_keeps_newest_and_survives_bad_lines` | `history.rs` | Size, order, no panic |
| `history_file_is_private` | `history.rs` | Mode `0600` on Unix |
| `recall_works_after_restart_in_same_directory` | `tests/terminal_controls.rs` | A second instance recalls; another directory does not |

Tests use temporary directories and an injected clock, never the user's data directory.

## Acceptance

1. Send two prompts, exit, start a new session in the same directory, and press Up twice.
2. Type a half-finished draft, press Up, then Down. The draft and cursor are unchanged.
3. Startup time in the [existing measurement](../performance.md) does not get worse with a 1 MiB history file. Record the result.

## Risks and open decisions

| Question | Recommendation |
| --- | --- |
| Prompts can contain secrets. | The session store already saves the same text. Use a private file, document the leading-space rule and offer `persist = false`. |
| Directory or global scope by default? | Directory. Prompts from other projects are mostly noise. |
| Should Up take back queued messages first, as Claude Code does? | No. Alt+Up does that, and one meaning per key is easier to learn. |
| Large collapsed pastes in history | Save the full text. [Attachments](attachments.md) collapses it again on recall. |
