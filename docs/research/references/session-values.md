# What survives restart and fork in Pi and Codex?

**Source walkthrough · 2026-12-16** · [Mote storage question](../mutable-session-state.md)

We traced reads, writes and fork handling in [earendil-works/pi 01ff087](https://github.com/earendil-works/pi/commit/01ff087bc6b839e10ddb984d2d59cb1ded8a0245) and [openai/codex 16dc7ef](https://github.com/openai/codex/commit/16dc7ef1e1e334790a685683969d64c4190d66e7). We read selected tests without running them.

## Pi CLI examples

The [tool selector](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/examples/extensions/tools.ts#L26-L64) appends the enabled tool names under `tools-config`. It restores the latest selection on the active path, filtering out unavailable tools. An editable setting can live in append-only history.

The preset example [merges user and project definitions](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/examples/extensions/preset.ts#L67-L99). It [saves the selected name](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/examples/extensions/preset.ts#L397-L437) in a session entry and looks it up again on startup. Its restore code searches all entries, unlike the tool selector’s branch scan.

## Pi Durable

The experimental [inbox](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/durable/src/harness/inbox.ts#L36-L47) keeps the latest queue per conversation and starts empty on fork. The [reopen test](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/durable/test/harness-inbox.test.ts#L592-L610) queues a second prompt during a blocked request and expects it to finish after reopening SQLite. [Delivery](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/durable/src/harness/inbox.ts#L95-L138) records the chosen inputs in history and removes them from the queue within the same transaction.

[Usage counters](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/durable/src/harness/usage.ts#L7-L31) also start fresh. They include work such as cache refreshes with no corresponding message. [Provider identity](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/durable/src/harness/provider.ts#L6-L20) starts fresh too. The [document contract](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/durable/src/types.ts#L45-L56) also allows copying the latest value. Searching the harness and codemode sources for `fork: "current"` found no such declarations in those directories.

## Codex

In one [fork path](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/app-server/src/request_processors/thread_processor.rs#L6157-L6183), Codex flushes the parent’s goal progress and [copies the current goal](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/app-server/src/request_processors/thread_fork_goal.rs#L5-L28) into the child’s database record. A [restart test](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/app-server/tests/suite/v2/thread_fork.rs#L1308-L1359) expects automatic continuation to stay deferred until an explicit turn. Inheriting a goal and starting work on it are independent decisions.
