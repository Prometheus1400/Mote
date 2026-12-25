# What can a context manager reuse?

**Source comparison · 2026-12-24** · [Component draft](../../design/context-and-session-store.md) · [Earlier history trace](history-and-context.md)

We read the pinned sources below and traced how each implementation finds the history it needs. We did not run the agents, inspect private conversations or measure latency. These examples show different ways to avoid unnecessary work. They do not establish the cause of the earlier [long-session latency](../../brief.md#goals-and-constraints).

## Pi CLI — prepare the conversation first

At [earendil-works/pi 01ff087](https://github.com/earendil-works/pi/commit/01ff087bc6b839e10ddb984d2d59cb1ded8a0245), the CLI’s [request preparation](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L903-L928) builds a session projection before handing it to the next request callback. Its [context builder](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/session-manager.ts#L470-L515) walks the selected path and locates the latest compaction. The [compaction entry](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/session-manager.ts#L91-L105) records a summary and where retained messages start.

For Mote, a saved summary can identify the boundary between summarized work and verbatim messages. An extension that already maintains its own representation should get control before Mote builds a message list.

## Pi Durable — extend a known range

At the same Pi revision, the experimental harness [compares the requested bounds with a previous range](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/durable/src/harness/context.ts#L84-L129). When the start is unchanged and the end advances, it reads the additional entries. A changed start can require a new scan. It still copies arrays for the returned view.

For Mote, count both history fetched from storage and data copied into Luau or sent to the model. A small read can still produce a large request.

## Codex — stop at a usable checkpoint

At [openai/codex 16dc7ef](https://github.com/openai/codex/commit/16dc7ef1e1e334790a685683969d64c4190d66e7), the paginated path [reads history in reverse](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/thread-store/src/local/model_context.rs#L202-L232). The [scan](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/rollout/src/model_context.rs#L26-L65) can stop when a compaction carries the replacement history and window information. A newer incomplete compaction can force full replay. [Fork loading](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/thread-store/src/local/model_context.rs#L142-L169) limits the lineage before reconstructing the conversation.

For Mote, constrain reads to the requested session and position before looking for reusable state. A valid parent summary may be invalid in a child.

## Bili — restore details from a summarized range

**2026-12-24 follow-up.** Traced the installed Pi entry point and read the matching [v0.1.219 source](https://github.com/ranxianglei/billion-context/tree/9c4e7d4b4e6df7272387fee4f18ad6fac55d2c8b) without running a model. [Pi's native adapter](https://github.com/ranxianglei/billion-context/blob/9c4e7d4b4e6df7272387fee4f18ad6fac55d2c8b/src/agent/pi-native.ts#L73-L95) defaults to an inline engine when no override or attach target applies. A separate proxy process isn't essential to the behavior.

The [kernel](https://github.com/ranxianglei/billion-context/blob/9c4e7d4b4e6df7272387fee4f18ad6fac55d2c8b/kernel/src/config.ts#L8-L43) protects recent work and adjusts reminders as context fills. [Search](https://github.com/ranxianglei/billion-context/blob/9c4e7d4b4e6df7272387fee4f18ad6fac55d2c8b/kernel/src/search/SEARCH.md#L14-L30) can match folded originals even when the summary omits the query. [Recall](https://github.com/ranxianglei/billion-context/blob/9c4e7d4b4e6df7272387fee4f18ad6fac55d2c8b/kernel/src/decompress.ts#L154-L192) leaves the summary in place and returns one level of detail or all originals. [Phase 10](../../implementation/reversible-memory.md) proposes testing those behaviors with Mote's own history positions.

The local Pi settings select `billion-context@0.1.219`. We checked the installed package metadata for the `bili` executable and Pi entry point and used the [published version’s gitHead](https://registry.npmjs.org/billion-context/0.1.219) to inspect [ranxianglei/billion-context 9c4e7d4](https://github.com/ranxianglei/billion-context/commit/9c4e7d4b4e6df7272387fee4f18ad6fac55d2c8b). Package metadata and documentation accessed 2026-12-18. This identifies the reference version, not the version running during the earlier slowdown.

The proxy [lets the model summarize and restore ranges](https://github.com/ranxianglei/billion-context/blob/9c4e7d4b4e6df7272387fee4f18ad6fac55d2c8b/README.md#L85-L92). The [restore path](https://github.com/ranxianglei/billion-context/blob/9c4e7d4b4e6df7272387fee4f18ad6fac55d2c8b/src/decompress-shared.ts#L227-L235) can recover content for a block and [track that it was restored](https://github.com/ranxianglei/billion-context/blob/9c4e7d4b4e6df7272387fee4f18ad6fac55d2c8b/src/decompress-shared.ts#L276-L284). The [reconciliation code](https://github.com/ranxianglei/billion-context/blob/9c4e7d4b4e6df7272387fee4f18ad6fac55d2c8b/src/fold-reconcile.ts#L1-L25) describes how re-encoding messages can break content-based identity. The [agent-side fork path](https://github.com/ranxianglei/billion-context/blob/9c4e7d4b4e6df7272387fee4f18ad6fac55d2c8b/src/agent/fork-adopt.ts#L548-L585) can use host message IDs and an explicit boundary when supplied.

A Mote extension could associate a summary with stable entry references, retrieve one original range later and keep its own index. Mote need not implement the proxy protocol or expose compression tools by default.
