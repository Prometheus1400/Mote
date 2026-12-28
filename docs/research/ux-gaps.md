# UX gaps against Pi, Codex and Claude Code

**Answered · 2026-12-26. A snapshot: some gaps have since closed, and line numbers have moved** · [Plans and ordering](../plans/README.md) · [Frontend design](../design/frontend.md)

**Question:** which missing behaviours most often block people, lose their work or leave them guessing in Mote, and which of those belong in this repository?

**Recommendation:** ten gaps clear the bar. Start with the three that lose work or strand the user: [interrupt and queue](../plans/interrupt-and-queue.md), sessions, and errors and retry.

## Status on 2026-12-26

Checked by reading `main` at `96ed416`. The evidence table below is the older snapshot. F1 now has `when`, `draft`, `focus` and `submit`; the rest of F1 and the named composer edits from Lua are still open.

| Gap | State |
| --- | --- |
| Interrupt and queue | Partly built: Esc stops the turn and keeps the draft, and unsent steering comes back ([0097](../decisions/0097-undelivered-input.md)) |
| Editing keys | Built: [default keys](../design/frontend.md#composer). [Naming edits from Lua](../plans/composer-editing-keys.md#remaining-work) is left |
| Errors and retry | [Built](../design/session-runtime-and-agent-loop.md#retrying) |
| First run | Built: [choosing a model](../design/providers.md#choosing-a-model) |
| Sessions | Built: [changing session](../design/frontend.md#changing-session) |
| Context usage | Built: [context use](../design/frontend.md#context-use) |
| Rewind | Built: [changing session](../design/frontend.md#changing-session) |
| File mentions | Built: [file mentions](../design/frontend.md#file-mentions) |
| Prompt history | Built: [earlier prompts](../design/frontend.md#earlier-prompts) |
| Large pastes, images | Built: [composer](../design/frontend.md#composer), [images](../design/tool-system.md#images) |

## Method and sources

| Product | Source | How it was read |
| --- | --- | --- |
| Mote | Working tree on `feat/reasoning-effort`, base commit `954c512` plus uncommitted work, 2026-12-26 | Source reading only. Nothing was built or run. |
| Pi | Installed npm package `@earendil-works/pi-coding-agent` 1.10.0 and its `pi-tui` dependency | Packaged docs and `dist/` JavaScript, cited by package path |
| Codex | [`openai/codex` at `f8cc658`](https://github.com/openai/codex/tree/f8cc658d4616a071489aa0d2d67a04b57cb20412) | Rust source, commit-pinned links |
| Claude Code | [Public documentation](https://code.claude.com/docs/en/interactive-mode), accessed 2026-12-26 | Documentation only; behaviour not observed |

Mote line numbers drift because others are editing the same files. The function name next to each one is the stable reference. opencode was not examined.

## Evidence

"No" for Mote means the named source was read and the behaviour is absent, not that documentation omits it.

| Gap | Mote | Pi 1.10.0 | Codex | Claude Code |
| --- | --- | --- | --- | --- |
| Interrupt and queued input | Esc clears the draft and never interrupts (`src/frontend/core.rs:2103` `on_input`). Undelivered steering is dropped when a turn is interrupted or fails (`src/session.rs:1315` `clear_finished_turn`). No way to edit queued text. | Esc aborts and returns queued text to the editor; Alt+Up takes it back (`dist/modes/interactive/interactive-mode.js:2599`, `:4137`) | Esc interrupts; a key [edits the queued message](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/chatwidget/input_restore.rs#L367) | [Esc interrupts and keeps the queue; Up takes it back](https://code.claude.com/docs/en/interactive-mode#take-back-what-you-queued) |
| Finding a session again | `--session ID` only. The interactive UI never prints the ID (`src/main.rs:932` `startup_lines`). No list, picker, names or `/new`. | `--continue`, `--resume`, `/resume`, `/new`, `/name`; prints a resume command on exit (`interactive-mode.js:3724`) | [Resume picker](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/resume_picker.rs#L146), [exit hint](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/app/exit_summary.rs#L251) | [`--continue`, `--resume`, picker, names](https://code.claude.com/docs/en/sessions) |
| Errors and retries | One immediate retry with no wait (`src/agent_loop.rs:388` `attempt`). `Retry-After` is discarded (`src/providers/transport.rs:600`). The error message is never shown (`src/frontend/render.rs:848` `fault_label`), and often only a transient status remains. | 3 retries, 2 s base, countdown, durable error (`interactive-mode.js:3229`, `docs/settings.md`) | [Backoff, server delay and "Reconnecting… n/max"](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/core/src/responses_retry.rs#L204); [error in history](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/history_cell/notices.rs#L368) | [Up to 10 retries with a countdown and reason](https://code.claude.com/docs/en/errors#automatic-retries) |
| First run without a provider | Prompts get "(scripted)" echoes (`src/main.rs:402`). The banner explaining this is headless-only (`:932`). `/login` alone prints a usage line (`src/launcher/runtime.rs:1218`). | Login guidance in `docs/quickstart.md` | [Onboarding screens](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/onboarding/onboarding_screen.rs) | Not checked |
| Prompt history | Up on the first row does nothing (`src/frontend/composer.rs:716` `move_vertical`). Cleared drafts are gone. | Up/Down, 100 entries, keeps the draft (`pi-tui/dist/components/editor.js:244`) | [Persistent history](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/message-history/src/lib.rs#L1) and [Ctrl+R](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/bottom_pane/chat_composer_history.rs#L601) | [Up/Down, Ctrl+R, recoverable cleared drafts](https://code.claude.com/docs/en/interactive-mode#command-history) |
| Editing keys | Shell line, word and kill keys, Ctrl+Y and undo work (`composer.rs` `apply_default_key`). Still missing: Ctrl+B and Ctrl+F, Ctrl+Home and Ctrl+End, Ctrl+D, redo, and whitespace Ctrl+W. The kill ring conflicts with [0087](../decisions/0087-composer-editor-and-newline.md). | Word motion, kill, yank, undo (`docs/keybindings.md`) | [Same set](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/keymap.rs#L2195) | [Same set](https://code.claude.com/docs/en/interactive-mode#text-editing) |
| File mentions | No contributor ships, and Lua has only `mote.fs.read_text` (`types/mote.lua:1051`) | `@` fuzzy search using `fd` (`pi-tui/dist/autocomplete.js:121`) | [`@` search with an ignore-aware index](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/file-search/src/lib.rs#L121) | [`@` file mentions](https://code.claude.com/docs/en/interactive-mode#quick-commands) |
| Context visibility | `context_used` is hard-coded to `None` (`src/headless.rs:2669`), so the footer shows only the window size | Percentage, tokens and cost, coloured at 70% and 90% (`dist/modes/interactive/components/footer.js`) | [Used and remaining percentages](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/chatwidget/status_surfaces.rs#L908) | [`/context`](https://code.claude.com/docs/en/sessions#manage-context-within-a-session) |
| Images and large pastes | User entries are text only (`src/contracts.rs:408` `Entry`). `read` rejects non-UTF-8. Pastes go in whole (`composer.rs:563`). | Paste or drag images; collapses over 10 lines or 1,000 characters (`editor.js:1069`) | [Image attachments](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/clipboard_paste.rs#L383), [collapse over 1,000 characters](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/bottom_pane/chat_composer.rs#L523) | [Image chips](https://code.claude.com/docs/en/interactive-mode#general-controls), [collapsed pastes](https://code.claude.com/docs/en/terminal-config#paste-large-content) |
| Going back to an earlier prompt | `/fork` requires a numeric position the UI never shows (`src/commands.rs:337`) | `/tree`, `/fork`, double Esc (`interactive-mode.js:2614`) | [Esc Esc backtrack](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/app_backtrack.rs#L155) | [Esc Esc or `/rewind`](https://code.claude.com/docs/en/checkpointing#rewind-and-summarize) |

## Ranking

Each gap scores 1–3 for how often people meet it, how badly it blocks or loses work, and how little they can do about it. The product orders the list. These are judgements from source reading, not usage data.

**The bar is 12**, and the fix must need core mechanism or a bundled default. Something a user's plugin can already do well stays out even if it is popular.

| Rank | Gap | Often × Harm × No workaround | Why it belongs here |
| --- | --- | --- | --- |
| 1 | [Interrupt and queue](../plans/interrupt-and-queue.md) | 3 × 3 × 2 = 18 | Rust owns the queue and drops text from it |
| 2 | Sessions (built) | 3 × 3 × 2 = 18 | Rust owns switching; the bundled store lacks times and titles |
| 3 | Errors and retry (built) | 2 × 3 × 3 = 18 | Retry timing lives in the agent loop |
| 4 | First run (built) | 2 × 3 × 2 = 12 | It is every new user's first minute |
| 5 | [Prompt history](../design/frontend.md#earlier-prompts), built | 3 × 2 × 2 = 12 | Rust owns the draft; no plugin API can replace it on a key |
| 6 | [Editing keys](../plans/composer-editing-keys.md) | 3 × 2 × 2 = 12 | Rust owns default editing |
| 7 | [File mentions](../design/frontend.md#file-mentions) | 3 × 2 × 2 = 12 | Needs a non-blocking file index; the menu already exists |
| 8 | Context usage (built) | 2 × 2 × 3 = 12 | The data is already saved and simply not shown |
| 9 | [Large pastes](../design/frontend.md#composer) and [images](../design/tool-system.md#images) (built) | 2 × 2 × 3 = 12 | Images cross the store and provider contracts |
| 10 | [Rewind](../design/frontend.md#changing-session) | 2 × 2 × 3 = 12 | Fork exists but nobody can aim it |

## Below the bar

| Gap | Score | Why it is out |
| --- | --- | --- |
| Completion bell, notification or terminal title | 3 × 1 × 3 = 9 | **Next in line.** Loses no work, but Lua cannot write these escapes today, so it needs a small `mote.ui.notify` mechanism. |
| Thinking display | 2 × 1 × 3 = 6 | Useful for trust, not for progress. Reasoning previews are discarded at `src/providers/shared_crate.rs:606`. |
| File checkpoints and undo | 1 × 3 × 2 = 6 | Git covers most cases, and an extension can snapshot around tool calls. Rewind says clearly that files are unchanged. |
| MCP configuration and status | 1 × 3 × 2 = 6 | Affects MCP users only. The abort-on-failure defect below should be fixed separately. |
| Screen reader support | 1 × 3 × 2 = 6 | Hypothesis only. It needs a test with a real screen reader before anyone plans it. |
| `!` shell escape | 2 × 2 × 1 = 4 | Built anyway, at Kaleb's request: [shell mode](../design/frontend.md#shell-mode). |
| Web search | 2 × 2 × 1 = 4 | An MCP server or Lua tool can supply it. |
| Plans, todos, subagents | 2 × 1 × 2 = 4 | Extensions under the brief. Pi ships examples rather than core features. |
| Key remapping file | 1 × 2 × 2 = 4 | Global Lua actions already bind keys. The shared [action conditions](../plans/README.md#f1-action-conditions-and-results) close most of the rest. |
| Copy last answer, Ctrl+Z, `/diff`, OSC 8 links, export, settings screen, update command | ≤ 2 | Native selection, a second pane, git, or a file edit is a good workaround. |
| Approvals and permission modes | — | [Decision 0063](../decisions/0063-full-tool-access.md) settles full access by default, with checks as extensions. |
| Shortcut overlay | — | `/help` already lists shortcuts for the focused surface (`src/commands.rs:699`). |

## Built since

Not planned here: Shift+Enter and backslash newline, Ctrl+G external editor, in-place expansion with Ctrl+O, default rendering for unknown tools, spacing consistency, UI presets under `plugins/`, and reasoning effort.

## Defects found while reading

These come from code reading and have not been reproduced.

1. **Steering is lost.** `clear_finished_turn` clears undelivered steering without publishing the change, so the text disappears from the session while the UI may keep showing it. Fixed ([0097](../decisions/0097-undelivered-input.md)).
2. **`/remove-followup N` can remove the wrong message.** The displayed list puts steering first (`src/session.rs:1216`), but the index is applied to follow-ups alone (`:2175`). Fixed, same record.
3. **Follow-ups stall after a failed turn.** `drive_loop` returns early (`src/headless.rs:1657`) with nothing marked paused. Fixed, same record.
4. **`/steer` and `/followup` flatten newlines**, because arguments are split on whitespace and rejoined (`src/frontend/core.rs:2814`). Fixed, same record.
5. **One failing MCP server aborted launch** (`src/main.rs` `discover_mcp_servers`). Fixed: failed servers are left out with a `mote: skipped:` line.

## Not verified

- No behaviour was observed in a running terminal for any of the four products.
- Codex and Pi defaults come from source. A user's configuration may change them.
- Claude Code's first-run flow was not checked.
