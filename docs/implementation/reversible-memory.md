# Phase 10 · Reversible working memory

**Implemented · coverage in progress · 2026-12-24** · [Implementation plan](../implementation-plan.md) · [Bili restore reference](../research/references/context-reuse.md#bili--restore-details-from-a-summarized-range) · [Probe and measured results](../../experiments/06-session-resume/memory.md)

`bundled.memory` is an opt-in Lua 5.4 context manager. It compresses completed history ranges into reversible summaries, searches retained/folded history, and recalls evidence. Original session records remain intact. The default context manager is unchanged unless this plugin is selected.

The initial acceptance scenario is a scripted investigation in positions 2–80 followed by unrelated active work. The plugin folds only the finished investigation, keeps the active request and recent work verbatim, and later finds an exact `refresh_token` string omitted from the summary. After restart, recall returns the original evidence as a tool result without rewriting the earlier request prefix. A fork before the fold sees original records; a fork after it sees the summary and can recall within its inherited history.

The contract keeps Rust responsible for storage, call-boundary tracking, token estimates, and final request-budget enforcement. Lua selects retained messages, records validated checkpoints through public APIs, and provides memory tools. Provider adapters must preserve historical summaries as assistant conversation items in place, not elevate them to instructions. A malformed or interrupted checkpoint must not authorize skipping original history.

```mermaid
flowchart LR
    H[Bounded session history] --> L[Lua memory context manager]
    L --> R[Rust budget check and provider encoding]
    R --> M[Model]
    M --> T[Lua memory tools]
    T -->|Append validated checkpoint| H
    H -->|Read originals for search and recall| T
```

Enable it in `init.lua` (the preserve window defaults to 2048 tokens):

```lua
return {{name='bundled.memory',opts={preserve_recent_tokens=2048}}}
```

`preserve_recent_tokens` must be a non-negative integer. It protects recent work from compression. The manager registers four model tools:

- `compress({ranges={{first,last,topic,summary,block_id?},...}})` folds completed, eligible ranges into reversible memory blocks. Ranges must be valid, disjoint, and not split protected work or a call group. Topics are limited to 256 bytes and summaries to 32 KiB.
- `decompress({block_id,full?,first?,last?,offset?,page_size?})` recalls evidence in bounded pages. The default returns the requested block plus immediate child summaries; `full=true` returns original parent evidence once. Narrow `first`/`last` ranges avoid oversized output; continue pages with the returned offset.
- `search_context({query,limit?,first?})` searches summaries and folded originals, returning bounded excerpts. `limit` is clamped to 1–20 (default 5); reads are capped at 2,000 records, in pages of 50, and at 1,000,000 text bytes. If capped, continue with the returned `first` position; continuation scans folded originals only and skips summaries. Results can be incomplete when a cap is reached.
- `acp_status({})` reports blocks, eligible ranges, estimated budget, and provider usage when available.

The `/memory` command displays status; `/memory recall <id> [first] [last] [offset]` recalls a block. A search hit is not evidence of complete indexing: there is no full-text/content index. The early-hit benchmark stops at a match in the first archived record. Its timings do not establish full-history or absent-query search performance. See the [probe’s methodology, results, and limitations](../../experiments/06-session-resume/memory.md).

## Coverage and remaining work

Offline coverage currently includes:

- `memory_invariants`: 6 passing tests for protected/boundary ranges, nested tiers and revisions, malformed checkpoints, failed checkpoint writes, paging, continuation, and oversized recall.
- `memory_wire`: 1 passing test verifying historical assistant-summary placement for all three adapters: OpenAI, OpenCode Go, and the shared Anthropic adapter.
- `reversible_memory`: 4 passing tests for opt-in registration, manual `/compact`, and fold/search/recall/reload/fork behavior with both SQLite and JSONL.

The scripted emergency-summary failure acceptance regression passes: older evidence is preserved and the budget fault is surfaced. Broader fallback and failure-path validation remains a follow-up.

The [probe](../../experiments/06-session-resume/memory.md) separately verifies resume, context projection, tool outcomes, and SQLite checkpoint-key indexing. Its search is an early hit in the first archived record, not a full-history or absent-query search. There is no full-text/content index. The measured 10/100/1,000 MiB results do not establish cold-cache performance, prompt-readiness latency, or the phase target for indexed search.

Remaining targets: test more interrupted-save and reload failure cases; validate emergency summarization and its failure paths; measure full scans/absent queries and cold-cache behavior before proposing a content index; record prompt readiness separately from first-request preparation; measure checkpoint growth and warm/cold costs; and extend the interactive probe. Hierarchical summary revision and the `/memory` UI also need explicit acceptance coverage.
