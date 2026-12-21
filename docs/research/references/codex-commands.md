# Codex command routing

**Source review · 2026-12-20** · [Mote design options](../command-routing.md)

Read the Rust source and tests at `openai/codex` revision `16dc7ef1e1e334790a685683969d64c4190d66e7`. Checked downloaded files against the pinned Git tree. No runtime tests.

## From the composer to an action

The TUI [defines built-ins in display order](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/slash_command.rs#L7-L42). The composer [recognizes command names and separates arguments](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/chat_composer/slash_input.rs#L90-L128). The chat widget then decides what to do.

- [`/fork`](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/chatwidget/slash_dispatch.rs#L395-L397) opens a checkout picker in fork mode. A picker is one way for a user to supply a choice.
- [`/compact`](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/chatwidget/slash_dispatch.rs#L415-L433) checks whether direct input is allowed, updates the status display and sends a compaction event.
- [`/init`](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/chatwidget/slash_dispatch.rs#L411-L414) explicitly submits a prepared prompt. Commands can therefore have different effects on conversation input.

## What a client can ask for

The TUI’s app-server client [builds fork parameters](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/app_server_session.rs#L1838-L1852) and sends [a typed fork request](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/app_server_session.rs#L1965-L1973). Its [compaction request](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/app_server_session.rs#L2734-L2747) needs a thread ID. The app-server tests exercise [fork](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/app-server/tests/suite/v2/compaction.rs#L138-L152) and [compaction](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/app-server/tests/suite/v2/compaction.rs#L328-L336) without a composer.

Mote can borrow the separation between collecting input and performing a session operation. The inspected built-in dispatch paths do not establish a plugin override policy.
