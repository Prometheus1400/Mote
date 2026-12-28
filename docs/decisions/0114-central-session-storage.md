# 0114. Share one default session store across working directories

Status: Proposed
Date: 2026-12-27

## Context

A session saved in the project can end up in a commit or disappear when you remove a worktree. We want to find conversations across projects without mixing them in the default session picker or [prompt recall](0102-prompt-history-from-sessions.md).

[Pi 1.10.0](https://github.com/earendil-works/pi/blob/23b38e60d3506a7fefc2b31db65e680f4d7a8350/packages/coding-agent/src/core/session-manager.ts#L1936-L1969) gives each working directory a folder under `~/.pi/agent/sessions` and can list sessions across those folders. [Codex 0.179.0](https://github.com/openai/codex/blob/def35dcf1e9d26e96d542cbe87d9db15d088cb6b/codex-rs/rollout/src/recorder.rs#L1687-L1702) groups files by date under `~/.codex/sessions` and [filters the resume picker](https://github.com/openai/codex/blob/def35dcf1e9d26e96d542cbe87d9db15d088cb6b/codex-rs/cli/src/main.rs#L367-L370) by working directory unless you pass `--all`.

## Decision

Use [one store](../design/context-and-session-store.md#the-store) at `$XDG_DATA_HOME/mote/sessions`, normally `~/.local/share/mote/sessions`. This changes the default location in [0083](0083-bundled-sqlite-session-store.md) and [0102](0102-prompt-history-from-sessions.md).

Mote already records each session's working directory. `--continue` and the pickers use it to filter results. Ctrl+A widens either picker to the whole store. Separate folders like Pi's would require [cross-store discovery](0074-session-storage.md) to offer that choice.

## Consequences

Session IDs must be unique across projects in the same store. Resuming a session by ID or name restores its saved directory, even if you launched Mote in another project. Removing a worktree leaves its sessions on disk. `--store DIR` keeps a separate set of sessions. Mote does not search other stores or move sessions between them.
