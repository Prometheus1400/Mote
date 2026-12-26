# Open work

**Updated 2026-12-26.** What is left to do or check. Remove an item when it is done.

## Next: terminal features

[Ten plans](plans/README.md) close the main gaps against Pi, Codex and Claude Code. The [comparison](research/ux-gaps.md) explains the ranking. Interrupt and queue, and composer editing keys, are partly built. The others have not started.

## Unverified against real services

- No live request has been made through any provider adapter: OpenAI, ChatGPT, Anthropic or OpenCode Go. Tests use recorded formats.
- OpenCode Go: whether the gateway accepts `thinking` and `reasoning_content`, and `deepseek-v4.1-flash` over a long session. See [routing and billing](research/opencode-go.md).

## Known defects

- **A shell command cancelled while running is recorded as cancelled** (found by reading, not reproduced). [Decision 0032](decisions/0032-cancellation-grace-period.md) says work that may have had effects should be recorded as unknown.
- **Attaching while a tool runs can split its row.** The call and its result are drawn as two native rows, the result labelled `tool`, and stay that way. Seen once in 4,084 runs that started a terminal and a turn together under load (2026-12-26, `06e07c6`). Likely cause, not confirmed: the first history replay draws the call, and its buffered result is then committed on its own. Start at the `ReplayKind::Initial` handover in `src/frontend/loop.rs` and `adopt_replayed_transcript` in `src/frontend/core.rs`. The look switch test in `tests/looks.rs` attaches first to avoid it, so no test covers this yet.
- **`/help` is wrong about Escape.** It says Escape never interrupts (`src/commands.rs`). It does, while a turn runs.
- **Old-data readers remain, against the project rule.** Mote still migrates a model choice saved outside an old JSONL session (`legacy_jsonl` in `src/contracts.rs` and `src/headless.rs`, `clear_legacy_session_model` in `src/providers/catalog/management.rs`).
- `StepBuilder` in `src/prepare.rs` has no callers.

## Gaps

- Plugins are not told when the effort level changes.
- OpenAI returns reusable reasoning only when an effort is set explicitly.
- Terminal bell, notifications and window title: Lua cannot send these yet.
- MCP over HTTP, and showing MCP images. Only local servers and text work today.

## Memory

- Failures while saving a fold, or during a reload, are only partly tested.
- Check that a model keeps working on an unfinished task, with exact paths and IDs, after several folds. [Alma's postmortems](https://github.com/yetone/alma/tree/e54f42c267d4672a7503aa1df685b94606b93a99/postmortem) report this failing (357, 358), and also one oversized turn that compaction could not shrink (248).
- Search is a scan. Measure long histories, searches with no match and a cold cache before proposing an index.
- No comparison with a live `billion-context` session has been run.

## Performance

- Opening a 10,000-entry session misses the 50 ms target.
- Not measured: Ctrl+O with tool groups and Lua hooks, startup on Linux.

## Tests and platforms

- Windows has never been tried.
- The Vim plugin has not been checked in every common terminal, or with typing during a busy Lua tool.
- `startup_dashboard` still uses two real sleeps, around `/reload` and Escape.
- `reflow_source` accepts either of two strings for its preview check, so a break there can pass.

## Open questions

- Should opening a JSONL session that is already open elsewhere be refused? Today both can write, [one at a time](decisions/0096-jsonl-append-lock.md).
- Should plugins be able to open full-screen views?
