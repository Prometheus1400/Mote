# 0109. Run `!` commands for the user and save them as extension entries

Status: Accepted (2026-12-27)
Date: 2026-12-27
Decision maker: Kaleb

## Context

The user could not run a command without leaving Mote, or show the model its output without pasting it. [The UX research](https://github.com/Prometheus1400/Mote/blob/e07de41c02fdb6c4d1ea53a26a414d8a9599284b/docs/research/ux-gaps.md) ranked this low. Kaleb asked for it and agreed the behaviour: `!command` runs in the session directory and its output goes to the model with the next prompt, without starting a turn. `!!command` never reaches the model. Both are refused while a turn runs.

Codex records the run as a user message in history. Pi saves its own message type and, for `!!`, saves it and leaves it out of requests. Claude Code adds the run to context and by default answers it at once.

## Decision

- A `!` run is an extension entry owned by `mote.shell`. Rust turns it into a user message wherever a record is sent to a model, and the bundled managers treat it as conversation. A user-message record was rejected: it would count as an unanswered prompt for fork, and a plugin or a paste could not be told apart from it. A new entry kind was rejected as a large contract change for one more kind of saved data. A tool call was rejected because the model did not make it.
- A `!!` run is not saved. Saving it and filtering it at every reader, as Pi does, leaves each context manager, store and search to get it right. The cost is that its block is gone after Mote quits or in a resumed or forked session.
- The command uses the shell tool's runner, output bounds and process cleanup, with no time limit. Tool checks, filters and replacements do not apply.
- Every command, the model's too, now starts a session of its own, so it has no controlling terminal. Before, a password prompt could write over Mote and stop the process for good.
- Only the terminal reads `!`. Plugins can observe runs through `mote.history` and cannot run or replace them.

## Consequences

A session can hold only commands; it is listed by the first one and cannot be forked until a prompt is answered. A replacement context manager that drops all extension entries also drops these runs. A command that relied on reaching the terminal now fails. No store format changes.

Checks: `tests/terminal_controls/shell.rs` and the tests in `src/user_shell.rs`, `src/tools/shell.rs` and `src/frontend/shell_view.rs`.
