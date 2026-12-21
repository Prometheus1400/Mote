# How do the reference agents restore state?

**Source walkthrough · 2026-12-16** · [Mote design options](../event-sourcing.md)

We traced resume, fork and interrupted tool handling in [earendil-works/pi 01ff087](https://github.com/earendil-works/pi/commit/01ff087bc6b839e10ddb984d2d59cb1ded8a0245) and [openai/codex 16dc7ef](https://github.com/openai/codex/commit/16dc7ef1e1e334790a685683969d64c4190d66e7). We read the implementations and selected tests without running them.

## Pi CLI — save a complete value in history

The [todo example](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/examples/extensions/todo.ts#L105-L133) scans tool results on the selected path. Each matching result with details replaces the entire in-memory list and next ID. The last such result wins. The extension can restore an earlier list without interpreting individual add, remove or complete actions. Pi also supports [extension entries](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/session-manager.ts#L118-L130) that stay out of the default model context.

[Model selection on resume](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/sdk.ts#L219-L277) illustrates a different concern. An explicit choice takes precedence. Restoring a recorded model depends on current availability and configured authentication. Pi also limits the thinking level to what the selected model supports. A record of the last request alone cannot determine how to make the next one.

## Pi Durable — choose what a fork inherits

The experimental harness [selects documents](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/durable/src/session/forks.ts#L25-L58) using either the commit containing the fork entry or the parent’s current state. The [fork test](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/durable/test/session-forks.test.ts#L77-L112) changes both values after the fork point, then creates a child. It expects the earlier value for one document, the latest for another and no copied value for a third.

[Tool execution](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/durable/src/harness/tool.ts#L405-L423) records intent in a task checkpoint. [Recovery](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/durable/src/harness/tool.ts#L273-L305) permits a rerun only when the saved and current policies both mark it safe. The [interrupted charge test](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/durable/test/codemode-park-restart.test.ts#L254-L279) cuts off the terminal write, reopens the store and expects an interruption with a single external effect. Restoring conversation history and choosing whether to retry unfinished work are separate responsibilities.

## Codex — restore model input independently

[Reconstruction](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/session/rollout_reconstruction.rs#L563-L618) can start with the replacement history stored by compaction and apply newer records. [Older compactions](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/session/rollout_reconstruction.rs#L621-L640) can require rebuilding from earlier history and the saved summary. Keeping old records readable carries a maintenance cost.

The [fork test](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/thread-store/src/local/model_context_tests.rs#L258-L280) loads conversation data through a fixed position and reads newer settings separately. The [session list](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/thread-store/src/local/list_threads.rs#L123-L132) also applies resolved thread names independently. These are distinct reads even when a backend stores the data together.

## Background

Microsoft’s [Event Sourcing pattern](https://learn.microsoft.com/en-us/azure/architecture/patterns/event-sourcing) describes events as the source of truth and snapshots as an optimization. Martin Fowler’s [Event Sourcing](https://martinfowler.com/eaaDev/EventSourcing.html) discusses the risks of repeating external effects during replay. Both accessed 2026-12-16.
