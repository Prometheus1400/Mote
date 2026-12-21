# Codex interrupted tool batches

**Source review · 2026-12-20** · Inspected implementation and tests in Codex commit `16dc7ef1e1e334790a685683969d64c4190d66e7`; no upstream code was run. See the [Mote interrupted-batches question](../interrupted-batches.md).

## Observed behavior

Codex records each completed function-call item as it arrives and then dispatches it, rather than recording one assistant envelope for the whole batch [stream_events_utils.rs](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/stream_events_utils.rs#L366-L425). It later drains the tool futures and records their outputs in call order [turn.rs](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/session/turn.rs#L4409-L4426).

Cancellation preserves an outcome already established and aborts unfinished dispatches [parallel.rs](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/tools/parallel.rs#L439-L488). The placeholder depends on where cancellation occurs: `aborted before dispatch`, `aborted by user after …`, or `tool call cancelled` [parallel.rs](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/tools/parallel.rs#L542-L558) [function_tool.rs](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/function_tool.rs#L8-L23).

The interruption also records a model-visible `<turn_aborted>` item whose default guidance warns that tools may have partially executed [tasks/mod.rs](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/tasks/mod.rs#L1269-L1287) [turn_aborted.rs](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/context/turn_aborted.rs#L10-L14). The abort tests expect the real call/output pair and marker in the following request [abort_tasks.rs](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/tests/suite/abort_tasks.rs#L656-L818).

If a recorded call has no output, prompt normalization inserts an ordinary output containing `aborted`. That repair is model-input projection, not another persisted rollout entry [normalize.rs](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/context_manager/normalize.rs#L93-L172).

## Resume, fork and workspace state

Resume reconstructs the saved response items and interruption marker. Fork can copy them and close an unfinished source turn with the same interruption marker [thread_manager.rs](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/thread_manager.rs#L3662-L3689) [thread_rollout_truncation.rs](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/thread_rollout_truncation.rs#L96-L113).

Tool calls are non-parallel by default; a tool opts into shared execution [tool_executor.rs](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tools/src/tool_executor.rs#L135-L137). Cancellation output comes from execution state, not a file check. Local writes use `spawn_blocking`, whose work can continue after the awaiting task is dropped [local_file_system.rs](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/exec-server/src/local_file_system.rs#L454-L471). Therefore the history records intent and reported outcomes, not a reliable workspace diff.

For Mote, the useful part is preserving completed outputs and pairing unfinished calls with cancellation outputs. The separate interruption marker and prompt-only repair are optional. Mote already [waits for a complete assistant response](../../decisions/0036-whole-response-before-dispatch.md), so it need not copy Codex’s per-item streaming persistence.
