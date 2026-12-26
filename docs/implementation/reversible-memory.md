# Phase 10 · Reversible working memory

**In progress · Core and memory policy implemented · 2026-12-26** · [Implementation plan](../implementation-plan.md) · [Bili restore reference](../research/references/context-reuse.md#bili--restore-details-from-a-summarized-range) · [Probe and measured results](../../experiments/06-session-resume/memory.md)

`bundled.memory` is an opt-in Lua 5.4 context manager. It compresses completed history ranges into reversible summaries, searches retained/folded history, and recalls evidence. Original session records remain intact. The default context manager is unchanged unless this plugin is selected.

**Behavioral parity is implemented within the accepted scope:** [work orders and checks](memory-parity.md), [contracts](memory-parity-contracts.md), and [verification record](memory-parity-runbook.md#completion-record).

The initial acceptance scenario is a scripted investigation in positions 2–80 followed by unrelated active work. The plugin folds only the finished investigation, keeps the active request and recent work verbatim, and later finds an exact `refresh_token` string omitted from the summary. After restart, recall returns the original evidence as a tool result without rewriting the earlier request prefix. A fork before the fold sees original records; a fork after it sees the summary and can recall within its inherited history.

The contract keeps Rust responsible for storage, call-boundary tracking, token estimates, and final request-budget enforcement. Lua selects retained messages, records validated checkpoints through public APIs, and provides memory tools. Historical summaries are user-role items in place, marked as history: an assistant role would read as the model's own words, and adapters move instructions out of the conversation. A malformed or interrupted checkpoint must not authorize skipping original history.

```mermaid
flowchart LR
    H[Bounded session history] --> L[Lua memory context manager]
    L --> R[Rust budget check and provider encoding]
    R --> M[Model]
    M --> T[Lua memory tools]
    T -->|Append validated checkpoint| H
    H -->|Read originals for search and recall| T
```

Enable it in `init.lua`. The options below show the defaults, which match upstream; all are non-negative integers:

```lua
return {{name='bundled.memory',opts={
  preserve_recent_messages=3, preserve_recent_tokens=5000, -- never folded
  min_range_chars=5000,                                    -- per call, original messages only
  min_summary_chars=50, max_summary_chars=20000,
}}}
```

The manager registers five model tools:

- `memory_compress({ranges={{first,last,topic,summary,block_id?},...}})` folds completed, eligible ranges into reversible memory blocks. Ranges must be valid, disjoint, and not split protected work or a call group. A range that starts at a tool result also takes in its untagged call. Topics are limited to 256 bytes.
- `memory_recall({block_id,full?,first?,last?,offset?,page_size?})` recalls evidence in bounded pages. The default returns the requested block plus immediate child summaries; `full=true` returns original parent evidence once. Narrow `first`/`last` ranges avoid oversized output; continue pages with the returned offset.
- `memory_search({query,limit?,first?})` searches summaries and folded originals, returning bounded excerpts. `limit` is clamped to 1–20 (default 5); reads are capped at 2,000 records, in pages of 50, and at 1,000,000 text bytes. If capped, continue with the returned `first` position; continuation scans folded originals only and skips summaries. Results can be incomplete when a cap is reached.
- `memory_status({scope?,view?,first?,limit?})` reports bounded ranges or message references, current candidates and the last fitting preparation's decision with its bound. `scope` selects `uncompressed` or `compressed`; `view` selects `ranges` or `messages`.
- `memory_cache({detail?,first?,limit?})` reports cached-inclusive main-request usage, cache attribution and per-fold economics. `detail` is `summary` or `full`; full-detail rows are paged (default/max 80) with continuation. Missing evidence stays unknown. The economics use stated relative-cost assumptions, not a dollar estimate.

The `/memory` command displays status; `/memory recall <id> [first] [last] [offset]` recalls a block. `/memory cache [summary|full] [first] [limit]` uses the cache tool's formatter. A search hit is not evidence of complete indexing: there is no full-text/content index. The early-hit benchmark stops at a match in the first archived record. Its timings do not establish full-history or absent-query search performance. See the [probe’s methodology, results, and limitations](../../experiments/06-session-resume/memory.md).

## Model-facing policy

The [projection](../../bundled/memory/projection.lua) puts a tag such as `<mem tokens="2.1K" type="tool:bash">175</mem>` before each message and tool result that has text, and tags summaries with their span and depth. Call-only replies stay untagged. The guidance tells the model never to write tags, and the [echo filter](../../bundled/memory/echo.lua) removes copies, including broken ones, before a reply is shown or saved. Once a fold succeeds, its call keeps only the first 200 bytes of each summary. Candidate construction protects current/recent work and closed call groups, and distinguishes originals (T1), adjacent leaf summaries (T2), and adjacent second-tier summaries (T3).

The pure [policy](../../bundled/memory/policy.lua) arbitrates growth, pressure, tier selection, estimate holds, ignored nudges and compression failures. The [manager](../../bundled/memory/manager.lua) adds a fitting reminder as a request-only trailing user item after completed tool groups. Standing guidance remains stable. Bookkeeping counts a fitting preparation, not confirmed provider receipt; transport retries reuse the prepared request. A quiet preparation omits the reminder.

The manager posts a saved [notice](../decisions/0089-minimal-native-look-and-notices.md) when it sends a reminder, pauses reminders or shortens messages: at most one per request, and only when something changed. Successful folds already show as tool calls. Notices never reach the model. A `mote.register_ui_notice` hook can restyle or hide them by owner.

At 95% of the window, when a request does not fit, or after a [provider overflow](../decisions/0092-overflow-retry.md), the manager shortens old messages of 1,000 tokens or more: the largest tool results first, then the largest texts. Each keeps 2,000 bytes at both ends. No model is called, history keeps the full text, and the choice is saved so later requests repeat the same bytes. The last three messages and the active request are spared; if the request still cannot fit, recent messages other than the active request are shortened too. `/compact` remains a model-written summary and includes earlier memory summaries.

Inspection reads the last-preparation trace separately from fresh current candidates. Cache reports label partial evidence and do not treat unexplained misses as proof of TTL expiry.

## Coverage and remaining work

Offline coverage currently includes:

- `memory_invariants` (15 tests) and `memory_status` (6): protected closed groups, default limits, tier candidates and revisions, malformed/failed checkpoints, copy-only refs, bounded paging and inspection.
- `memory_policy` (5), `memory_ledger` (9), and `memory_guidance` (2): deterministic policy vectors, cache formulas and static guidance.
- `memory_echo` (3): copied, broken and look-alike tags under every two-cut split.
- `memory_host` (1) and `memory_wire` (8): host limits/clock/JSON roundtrip, request-only reminders, unchanged protocol groups and system prefix, retry identity, omitted nonfitting reminders, recovery without a model call, post-fold usage, route provenance and metadata-less completed rounds. Wire checks cover OpenAI, OpenCode Go and the shared Anthropic adapter.
- `reversible_memory` (9): opt-in registration, `/compact` after earlier folds, exact fold/search/recall/reload/fork behavior, restored accounting and failure-counter replay with both stores, shortened evidence, overflow retry and hidden tags.
- `release_contracts` (8): fixture transports and embedded sources.

The [probe](../../experiments/06-session-resume/memory.md) separately verifies resume, context projection, tool outcomes, and SQLite checkpoint-key indexing. Its search is an early hit in the first archived record, not a full-history or absent-query search. There is no full-text/content index. The measured 10/100/1,000 MiB results do not establish cold-cache performance, prompt-readiness latency, or the phase target for indexed search.

Remaining targets: test more interrupted-save and reload failure cases; measure full scans/absent queries and cold-cache behavior before proposing a content index; record prompt readiness separately from first-request preparation; measure checkpoint growth and warm/cold costs; and extend the interactive probe to hierarchical revisions and `/memory` output. No live side-by-side run against upstream exists. Offline fixtures do not establish live provider compatibility or cache performance.
