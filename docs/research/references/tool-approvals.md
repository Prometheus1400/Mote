# How Pi, Codex and Claude Code handle tool approvals

**Source and documentation review · 2026-12-20** · [Mote options](../tool-approvals.md)

Consider a shell request to run `git push`. Assume the active policy requires confirmation for that call. The question is who waits and what happens if nobody can answer. The three products have different defaults.

I traced Pi at `01ff087` and Codex at `16dc7ef` and read the linked official documentation on 2026-12-20. This is a source comparison. I did not run the agents or a push.

## Pi

The [session](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L773-L796) gives extensions the tool name, arguments and call identity. Its [runner](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/runner.ts#L1262-L1279) awaits each handler and stops at the first block. A handler can ask a question before returning its decision.

Pi’s [example permission gate](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/examples/extensions/permission-gate.ts#L10-L32) checks a few shell patterns, asks the user to choose and blocks without an affirmative answer. It illustrates an optional extension. Its sample patterns do not cover `git push`.

The [mode table](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/docs/extensions.md#L3303-L3312) explains why `hasUI` matters. The terminal and RPC client can answer dialogs. Print and JSON output cannot. [RPC](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/rpc/rpc-mode.ts#L134-L150) sends a request and associates the response with a pending dialog. The example extension decides to block when no dialog is available.

## Codex

Rust [determines whether a command needs review](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/tools/orchestrator.rs#L155-L184). It [rejects forbidden requests or obtains any required approval before the first execution attempt](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/tools/orchestrator.rs#L186-L219). The [approval and sandbox guide](https://developers.openai.com/codex/agent-approvals-security/) distinguishes reviewer choice from restrictions on the running process.

The terminal receives a [command, reason and available decisions](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/approval_overlay.rs#L82-L93) and [answers by request ID](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/approval_overlay.rs#L375-L389). Local [`codex exec` rejects command and file approval requests it receives](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/exec/src/lib.rs#L2735-L2758). This applies when the run reaches a human approval request. Earlier policy decisions or [automatic review](https://developers.openai.com/codex/noninteractive/) can resolve a call before then.

## Claude Code

[Permission rules](https://code.claude.com/docs/en/permissions) use deny, ask and allow categories, in that order. The selected mode also affects whether a user must answer. An interactive user can approve a single command or decline it.

In [Manual mode with `claude -p`](https://code.claude.com/docs/en/headless), a call requiring permission can still be authorized through a hook or a permission handler. An unresolved request is denied. An unattended run can also explicitly disable prompts. This leaves calls that need no approval available.

## What carries over to Mote?

Pi demonstrates that a plugin can own the rule. Codex demonstrates how the host can own the pending request independently of the terminal. Claude Code illustrates the distinction between a rule that blocks an action and a rule that asks for an answer. Mote can use those ideas without committing to a built-in rule language.
