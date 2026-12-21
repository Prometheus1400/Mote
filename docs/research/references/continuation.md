# How extensions keep an agent working

**Source walkthrough and local checks · 2026-12-18** · [Mote design question](../continuation.md)

We read the linked sources and official documentation on 2026-12-18. We ran four offline Pi tests from the local dotfiles checkout. We did not run Codex or Claude Code.

## Pi and the local goal extension

The standard coding agent in earendil-works/pi at `01ff087` has two useful moments. [`turn_end`](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L982-L1011) happens around a model step. [`agent_before_settle`](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L2061-L2081) can continue an apparently finished run before `agent_settled` fires.

[Handlers run in sequence](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/runner.ts#L1055-L1098). Each sees the preceding entries and continuation flag and can replace either. The [session commits the drafts](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L2181-L2203), checks for cancellation and queued input, then [checks whether the resulting context supports another request](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L1115-L1139). A bare request to continue after a final assistant answer can fail that check. Valid input alone does not guarantee progress.

In the local dotfiles checkout at `bb4747e71d1082b91a309bd5cd9b698f41627407`, `.pi/agent/extensions/goal/index.ts` lines 131–161 register a reminder before settling. An active goal can add a hidden message with the goal and remaining tasks. The handler preserves earlier entries and skips the reminder if work is running, input is pending or another handler already requested continuation. A flag limits reminders until the agent settles.

The [effect on composition](../continuation.md#two-extensions-one-more-step) is subtle. A reminder can yield to an earlier check, but it cannot see what a later check will decide.

### Local check

On macOS arm64 with Node v26.11.1 and Pi coding-agent 1.10.0, we ran the existing tests in `agent/extensions/goal/test/session.test.ts` lines 159–225. They use an in-memory session and a scripted model.

```sh
cd ~/dotfiles/.pi
node --test --test-name-pattern='idle response|automatic reminder|idle reminders|queued extension notification' agent/extensions/goal/test/session.test.ts
```

All four passed. The reminder reached the second request, an unanswered question got at most one reminder per turn, an earlier handler’s entry survived, and a queued notification suppressed the reminder. These cases exercise the Pi extension. They do not verify Mote’s proposed rules.

## Codex

In openai/codex at `16dc7ef`, the [ordinary turn path](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/session/turn.rs#L962-L1018) consults Stop when no follow-up is needed. The [aggregator](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/hooks/src/events/stop.rs#L410-L443) collects feedback from all handlers that block completion. An explicit stop wins over those requests. Otherwise the loop records one prompt built from their fragments, marks `stop_hook_active` and continues. A block without usable prompt content produces a warning.

[Codex’s Stop reference](https://learn.chatgpt.com/docs/hooks#stop) explains the terminology. Blocking completion asks for another pass. Returning `continue: false` ends the turn. The [active flag](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/hook_runtime.rs#L500-L517) tells a handler about earlier continuation. It does not itself impose a retry limit.

## Claude Code

[Stop](https://code.claude.com/docs/en/hooks#stop) runs on a normal response. User interrupts and API failures have separate events. A hook can [supply a reason or additional context](https://code.claude.com/docs/en/hooks#stop-decision-control) for another pass. The [hooks reference](https://code.claude.com/docs/en/hooks) describes parallel execution of matching hooks. We found no guarantee about the order of multiple Stop reasons.

The [documented safeguard](https://code.claude.com/docs/en/hooks#stop-input) exposes `stop_hook_active` and allows eight consecutive hook continuations by default. A tool call resets the count. This bounds repeated answers without tool calls, but a loop that reruns the same failing test each time can keep resetting it.
