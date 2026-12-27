# Open work

**Updated 2026-12-26.** What is left to do or check. Remove an item when it is done.

## Next: terminal features

[The open plans](plans/README.md) close the remaining gaps against Pi, Codex and Claude Code. The [comparison](research/ux-gaps.md) explains the ranking. The [next round](plans/README.md#next-round) is images and large pastes. Interrupt and queue, and composer editing keys, are partly built. Prompt history has not started.

## Unverified against real services

- No live request has been made through any provider adapter: OpenAI, ChatGPT, Anthropic or OpenCode Go. Tests use recorded formats.
- [Configured endpoints](design/providers.md#configured-endpoints) have not been tried with a real server such as Ollama, vLLM or LiteLLM. The accepted format differences come from knowledge of those servers, not from recordings.
- OpenCode Go: whether the gateway accepts `thinking` and `reasoning_content`, and `deepseek-v4.1-flash` over a long session. See [routing and billing](research/opencode-go.md).

- Token counts: compare `/session` with the provider's own usage for one session on each connection. Only recorded shapes are tested.

## Known defects

- **A shell command cancelled while running is recorded as cancelled** (found by reading, not reproduced). [Decision 0032](decisions/0032-cancellation-grace-period.md) says work that may have had effects should be recorded as unknown.
- **Attaching while a tool runs can split its row.** The call and its result are drawn as two native rows, the result labelled `tool`, and stay that way. Seen once in 4,084 runs that started a terminal and a turn together under load (2026-12-26, `06e07c6`). Likely cause, not confirmed: the first history replay draws the call, and its buffered result is then committed on its own. Start at the `ReplayKind::Initial` handover in `src/frontend/loop.rs` and `adopt_replayed_transcript` in `src/frontend/core.rs`. The look switch test in `tests/looks.rs` attaches first to avoid it, so no test covers this yet.
- **Old-data readers remain, against the project rule.** Mote still migrates a model choice saved outside an old JSONL session (`legacy_jsonl` in `src/contracts.rs` and `src/headless.rs`, `clear_legacy_session_model` in `src/providers/catalog/management.rs`).
- `StepBuilder` in `src/prepare.rs` has no callers.

## Gaps

- **Use each model's real context size.** Models on the four known connections (ChatGPT, OpenAI API key, Anthropic API key and OpenCode Go) are all budgeted at 100,000 tokens (`PRODUCTION_LIMITS` in `src/launcher.rs`). Mote therefore compacts near 85,000 even when a model holds far more, and the [context percentage](design/providers.md#context-windows) is of that budget. Agreed with Kaleb on 2026-12-27, to start once the finished UX branches are merged:
  1. Ship a list of real sizes for those connections, taken from [models.dev](https://models.dev) and corrected by hand where needed.
  2. Let a user override the size of one model, as `context_window` does for a configured endpoint.
  3. Cap the default at 272,000 tokens, which an override can raise. Larger requests cost more, and OpenAI charges a higher rate above that size.
  4. Keep 100,000 for a model that is not listed.

  [Pi](https://github.com/earendil-works/pi) works this way (1.10.0, and source at `295ba95`), but caps only some OpenAI models. It lists ChatGPT sizes by hand, because models.dev does not have them. Still to settle: where the override is written, and how the list is kept up to date.
- Plugins are not told when the effort level changes.
- ChatGPT sign-in shows no link when a browser cannot be opened, for example over SSH: it waits until it times out (found by reading `login` in `src/providers/auth.rs`, not tried).
- API key connections list no models, so a model ID [has to be typed](design/providers.md#choosing-a-model).
- [File mentions](design/frontend.md#file-mentions): a bare `@` does not put files changed in Git first, Tab does not complete a path typed without `@`, and a linked directory cannot be browsed.
- A slow autocomplete contributor delays typing. Nothing limits it.
- [Configured endpoints](design/providers.md#configured-endpoints): no reasoning effort, no model list fetched from the server, and changes to `connections.json` need a restart.
- Going back to the first prompt with `/rewind` leaves out `!` commands run before it, because a session cannot be forked before its first answer. The original session keeps them.
- `/fork` still needs a history position that nothing shows. `/rewind` covers going back to a prompt, but no command copies the whole conversation.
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

Waiting for Kaleb, from the [next round](plans/README.md#next-round):

- May a user entry hold [images](plans/attachments.md#images-in-history) itself?

Others:

- Compaction and requests made by Lua do not retry transient failures.
- A TLS certificate failure looks like any other transport failure, so it is retried.
- Should opening a session that is already open elsewhere be refused? Today both can write, [one at a time](decisions/0096-jsonl-append-lock.md), and `--continue` makes it easier to do by accident.
- Should plugins be able to open full-screen views?

## Upgrading a session database

Mote refuses a session database made before sessions had times, and does not convert it (agreed with Kaleb, 2026-12-26). Remove this section once existing stores are upgraded or set aside.

To keep a store, quit Mote, copy the file, then run once per store:

```sh
sqlite3 .mote/store/sessions.sqlite3 "BEGIN;
ALTER TABLE sessions ADD COLUMN created_at INTEGER;
ALTER TABLE sessions ADD COLUMN updated_at INTEGER;
PRAGMA user_version=2; COMMIT;"
```

Tried on 2026-12-26 on a copy of a real store: all 14 sessions stayed and Mote listed them. Upgraded sessions have no time until they are next used, so they sort last and `--continue` cannot choose one.
