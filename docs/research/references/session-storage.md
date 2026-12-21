# How three coding agents reopen and fork sessions

**Source review · 2026-12-18** · [Storage comparison](../session-storage.md)

We traced the file readers, index construction, history queries and fork paths at the revisions linked below. This is static evidence. We did not run the agents or compare latency.

## Pi keeps a lookup table while the file is open

In earendil-works/pi at `01ff087bc6b8`, the coding agent’s session manager [reads the JSONL file in chunks](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/session-manager.ts#L630-L675) when [entries aren't already loaded](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/session-manager.ts#L1051-L1055). It retains the parsed entries and [builds maps in memory](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/session-manager.ts#L1122-L1141). Once it has persisted the initial conversation, it [appends new entries](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/session-manager.ts#L1202-L1249).

For a fork the manager [selects a path through the tree](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/session-manager.ts#L1682-L1695) and [writes a new session with the selected history](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/session-manager.ts#L1762-L1774). Mote’s linear history simplifies that selection to a prefix. We can borrow the lifetime of Pi’s index while retaining just file positions for older entries.

## Codex can read recent context backwards

In openai/codex at `16dc7ef1e1e3`, the [local thread store](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/thread-store/README.md#L15-L30) uses JSONL for history and SQLite for queryable metadata when available. The [model context loader](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/thread-store/src/local/model_context.rs#L58-L93) distinguishes full and paginated history. The latter can [read file chunks backwards](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/rollout/src/reverse_jsonl_scanner.rs#L34-L112). The [scan stops at a complete compaction](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/rollout/src/model_context.rs#L26-L65) with replacement history and a window number. An incomplete compaction can require the entire log.

The [paginated fork path](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/thread-store/src/local/paginated_fork.rs#L64-L110) also materializes history in SQLite. It [limits the lineage before reconstructing model context](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/thread-store/src/local/model_context.rs#L142-L169). The reverse reader is worth studying separately from that larger storage system.

## OpenCode queries indexed rows

In anomalyco/opencode at `a448ad5c1c12`, SQLite [indexes messages by session and sequence, optionally including type](https://github.com/anomalyco/opencode/blob/a448ad5c1c124f63b3395a2099a9f19269282247/packages/core/src/session/sql.ts#L89-L108). The [page reader](https://github.com/anomalyco/opencode/blob/a448ad5c1c124f63b3395a2099a9f19269282247/packages/core/src/session/store.ts#L127-L161) resolves a cursor to a sequence number. Context reconstruction [starts from a usable compaction](https://github.com/anomalyco/opencode/blob/a448ad5c1c124f63b3395a2099a9f19269282247/packages/core/src/session/history.ts#L249-L278) and can [fetch retained text from earlier rows](https://github.com/anomalyco/opencode/blob/a448ad5c1c124f63b3395a2099a9f19269282247/packages/core/src/session/history.ts#L295-L329).

A fork still [selects and copies eligible messages in batches](https://github.com/anomalyco/opencode/blob/a448ad5c1c124f63b3395a2099a9f19269282247/packages/core/src/session/projector.ts#L220-L284). Indexed lookup helps find the boundary. The cost of copying depends on how much history the child inherits.
