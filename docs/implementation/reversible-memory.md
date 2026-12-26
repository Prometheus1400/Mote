# Phase 10 · Reversible working memory

**In progress · Core and memory policy implemented · 2026-12-25** · [Implementation plan](../implementation-plan.md) · [Bili restore reference](../research/references/context-reuse.md#bili--restore-details-from-a-summarized-range) · [Probe and measured results](../../experiments/06-session-resume/memory.md)

`bundled.memory` is an opt-in Lua 5.4 context manager. It compresses completed history ranges into reversible summaries, searches retained/folded history, and recalls evidence. Original session records remain intact. The default context manager is unchanged unless this plugin is selected.

**Behavioral parity is implemented within the accepted scope:** [work orders and checks](memory-parity.md), [contracts](memory-parity-contracts.md), and [verification record](memory-parity-runbook.md#completion-record). Automatic terminal nudge echoes and forwarding provider-reported overflow remain open under the approved narrow host scope.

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

`preserve_recent_tokens` must be a non-negative integer. It protects recent work from compression. The manager registers five model tools:

- `compress({ranges={{first,last,topic,summary,block_id?},...}})` folds completed, eligible ranges into reversible memory blocks. Ranges must be valid, disjoint, and not split protected work or a call group. Topics are limited to 256 bytes and summaries to 32 KiB.
- `decompress({block_id,full?,first?,last?,offset?,page_size?})` recalls evidence in bounded pages. The default returns the requested block plus immediate child summaries; `full=true` returns original parent evidence once. Narrow `first`/`last` ranges avoid oversized output; continue pages with the returned offset.
- `search_context({query,limit?,first?})` searches summaries and folded originals, returning bounded excerpts. `limit` is clamped to 1–20 (default 5); reads are capped at 2,000 records, in pages of 50, and at 1,000,000 text bytes. If capped, continue with the returned `first` position; continuation scans folded originals only and skips summaries. Results can be incomplete when a cap is reached.
- `acp_status({scope?,view?,first?,limit?})` reports bounded ranges or message references, current candidates and the last fitting preparation's decision with its bound. `scope` selects `uncompressed` or `compressed`; `view` selects `ranges` or `messages`.
- `acp_cache({detail?,first?,limit?})` reports cached-inclusive main-request usage, cache attribution and per-fold economics. `detail` is `summary` or `full`; full-detail rows are paged (default/max 80) with continuation. Missing evidence stays unknown. The economics use stated relative-cost assumptions, not a dollar estimate.

The `/memory` command displays status; `/memory recall <id> [first] [last] [offset]` recalls a block. `/memory cache [summary|full] [first] [limit]` uses the cache tool's formatter. A search hit is not evidence of complete indexing: there is no full-text/content index. The early-hit benchmark stops at a match in the first archived record. Its timings do not establish full-history or absent-query search performance. See the [probe’s methodology, results, and limitations](../../experiments/06-session-resume/memory.md).

## Model-facing policy

The [projection](../../bundled/memory/projection.lua) adds stable numeric history references to safe text copies and labels summaries with their span and depth. Structured tool evidence is not rewritten; status exposes its references. Candidate construction protects current/recent work and closed call groups, and distinguishes originals (T1), adjacent leaf summaries (T2), and adjacent second-tier summaries (T3).

The pure [policy](../../bundled/memory/policy.lua) arbitrates growth, pressure, tier selection, estimate holds, ignored nudges and compression failures. The [manager](../../bundled/memory/manager.lua) adds a fitting reminder as a request-only trailing user item after completed tool groups. Standing guidance remains stable. Bookkeeping counts a fitting preparation, not confirmed provider receipt; transport retries reuse the prepared request. A quiet preparation omits the reminder. Nonfitting requests use bounded recovery independently of advisory suppression.

Inspection reads the last-preparation trace separately from fresh current candidates. Cache reports label partial evidence and do not treat unexplained misses as proof of TTL expiry.

## Coverage and remaining work

Offline coverage currently includes:

- `memory_invariants` (14 tests) and `memory_status` (6): protected closed groups, tier candidates and revisions, malformed/failed checkpoints, copy-only refs, bounded paging and inspection.
- `memory_policy` (5), `memory_ledger` (9), and `memory_guidance` (2): deterministic policy vectors, cache formulas and static guidance.
- `memory_host` (1) and `memory_wire` (7): host limits/clock/JSON roundtrip, request-only reminders, unchanged protocol groups and system prefix, retry identity, omitted nonfitting reminders, bounded recovery, post-fold usage, route provenance and metadata-less completed rounds. Wire checks cover OpenAI, OpenCode Go and the shared Anthropic adapter.
- `reversible_memory` (5): opt-in registration, manual `/compact`, exact fold/search/recall/reload/fork behavior, restored accounting and failure-counter replay with both SQLite and JSONL.
- `release_contracts` (8): fixture transports and embedded sources; the release-profile source-presence probe also passes. See the [verification record](memory-parity-runbook.md#completion-record) for commands and adaptations.

The scripted emergency-summary failure acceptance regression passes: older evidence is preserved and the budget fault is surfaced. Broader fallback and failure-path validation remains a follow-up.

The [probe](../../experiments/06-session-resume/memory.md) separately verifies resume, context projection, tool outcomes, and SQLite checkpoint-key indexing. Its search is an early hit in the first archived record, not a full-history or absent-query search. There is no full-text/content index. The measured 10/100/1,000 MiB results do not establish cold-cache performance, prompt-readiness latency, or the phase target for indexed search.

Remaining targets: test more interrupted-save and reload failure cases; extend emergency-summary failure coverage; measure full scans/absent queries and cold-cache behavior before proposing a content index; record prompt readiness separately from first-request preparation; measure checkpoint growth and warm/cold costs; and extend the interactive probe to hierarchical revisions and `/memory` output. Automatic terminal reminder echoes and typed provider-overflow forwarding remain open. Offline fixtures do not establish live provider compatibility or cache performance.
