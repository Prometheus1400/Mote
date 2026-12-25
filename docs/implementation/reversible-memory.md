# Phase 10 · Reversible working memory

**Proposed · 2026-12-24 · Not implemented or benchmarked** · [Implementation plan](../implementation-plan.md) · [Billion Context reference](../research/references/context-reuse.md#bili--restore-details-from-a-summarized-range)

Can a Lua plugin let the model summarize a finished investigation, keep unrelated work verbatim and recover the exact evidence later? Prove it with an opt-in `bundled.memory` context manager. Keep [the default manager](../decisions/0044-bundled-compaction.md) for users who want automatic prefix summaries without memory tools.

## The first acceptance scenario

A scripted model investigates an authentication failure in positions 2–80, then moves on to a separate task. The exact error mentions `refresh_token`, but the summary omits it.

```text
Before:  1 user request | 2–80 investigation | 81 onward, active work
After:   1 user request | b1 summary         | 81 onward, active work
```

1. `acp_status` reports the available budget and eligible ranges. `compress` accepts the model's summary of 2–80 and returns a short receipt for `b1`. The next request contains the summary once. The terminal still shows the original investigation.
2. Restart Mote. `search_context("refresh_token")` finds the folded tool result and returns its position, block ID and a bounded excerpt.
3. `decompress("b1")` returns the original evidence **as a tool result**. Leave `b1` in place so recall doesn't rewrite the earlier request prefix. If the block won't fit, offer narrower ranges rather than silently cutting the result.
4. Fork at a valid boundary before the fold was recorded. The child sees the original records through that boundary, not `b1`. A fork after the fold can recall `b1` without reading later parent records.

Tool names and call shapes are illustrative. The model writes the summary in the ordinary tool call. No separate model request is needed for that path.

## 10A · Prove the public extension contracts

```mermaid
flowchart LR
    H[Bounded session history] --> L[Lua context selection]
    L --> R[Rust budget check and provider encoding]
    R --> M[Model]
    M --> T[Lua memory tools]
    T -->|Append checkpoint| H
    H -->|Read originals| T
```

Use the same [public APIs](../../types/mote.lua) as a user extension. No transport proxy, second transcript, private store access or memory-specific agent-loop branch. Rust owns storage, call-boundary tracking, token estimates and the final request budget. Lua decides what to retain, summarize and recall.

| File owner | Work and handoff |
| --- | --- |
| Plugin setup and guidance · `bundled/memory/init.lua`, `guidance.lua`, `presentation.lua` | Register one replacement manager, its tools and prompt contribution only when selected. Explain references, protect active requests and recent work, and show compact receipts. Wire disk and embedded assets through `src/extensions/assets.rs`. |
| Selection and persistence · `bundled/memory/manager.lua`, `blocks.lua` | Define the checkpoint and range validator first. Use session positions as stable references. Project summaries and uncovered records in order. Preserve workflow feedback and exclude private extension data. |
| Tool handlers · `bundled/memory/tools.lua`, `search.lua` | Use the same validator for status and compression. Accept multiple disjoint ranges in one batch. Search summaries and folded originals with paged `mote.history.read` calls. Bound results and indicate incomplete searches. |
| Integration · `tests/reversible_memory.rs` | Drive the scenario through real plugin selection and scripted requests. Inspect stored records, selected input and provider payloads separately. |

**Checkpoint contract.** Append one versioned, owner-stamped record with `mote.record_extension` per accepted batch. Include a stable top-level lookup key and active blocks with IDs, inclusive bounds, topics and summaries. Never copy original ranges into the checkpoint. On resume, use `mote.history.latest` within the selected view, validate the checkpoint and load only uncovered ranges. On warm steps, fetch new records only. A malformed checkpoint must never authorize skipping history.

**Reject the entire batch** if a range is stale, overlaps another block, touches protected work or splits an assistant call group. Check both edges with `mote.history.boundaries` starting from a known complete boundary. Reject empty or oversized summaries and verify net savings with `mote.estimate_message`. Keep successful compression arguments from duplicating the summary in later requests, without dropping sibling calls or orphaning results.

**Check placement on the wire.** [OpenAI](../../src/providers/openai.rs), [OpenCode Go](../../src/providers/opencode_go.rs) and the [shared adapter](../../src/providers/shared_crate.rs) collect instructions at the front of the request. A historical summary there would change the cache prefix and give model-written text instruction authority. Test a labelled conversation item in place. If the public message types can't preserve position and authorship, bring back a failing fixture and propose a general message type before changing Rust.

**When space runs out**, support `/compact` and a bounded emergency summary via `mote.model.request`. If summarization fails, retain the originals and surface a budget error rather than losing protected work. Disabling the plugin restores ordinary context selection without a migration.

**Exit check:** once the target exists, run `cargo test --locked --offline --test reversible_memory`. Cover invalid batches, interrupted saves, reload, forks, oversized recall and fallback failure. Repeat against SQLite and explicit JSONL. Verify the default manager exposes no memory tools. Use [offline fixtures only](../decisions/0080-offline-model-tests.md).

## 10B · Keep long sessions usable

After 10A, let the model combine summaries into higher tiers, recall one level or all originals, and revise a recalled block. Test that every original remains reachable. Suggest eligible ranges as context grows, batch folds to limit cache misses and reserve stronger prompts for imminent overflow.

Extend the [storage](../../experiments/06-session-resume/README.md) and [interactive](../../experiments/06-session-resume/interactive/README.md) probes. Hold the visible working set fixed at 10, 100 and 1,000 MiB of total history. Measure prompt readiness separately from preparation of the first model request. Record bytes read, checkpoint growth and warm versus cold timings.

**Targets, not results:** no measurable startup regression when disabled, no scan of folded history on indexed resume, under 50 ms to recall a small block and under 250 ms for indexed search at 1,000 MiB. Measure Lua search first. If scans dominate, evaluate an optional public history search operation with a portable fallback. If checkpoint writes dominate, compare periodic checkpoints plus incremental records.

## 10C · Make memory decisions inspectable

Add `/memory` for inspecting blocks, recalling evidence and seeing protected versus foldable token counts. Report estimated savings separately from provider-reported cache usage. Don't attribute a cache miss to a particular fold without request-level evidence.
