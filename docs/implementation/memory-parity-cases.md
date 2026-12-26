# Phase 10 · Offline acceptance vectors

**Proposed fixtures · 2026-12-25 · Unrun** · [Worker contracts](memory-parity-contracts.md) · [Dispatch and sign-off](memory-parity-runbook.md)

These are hand-derived expectations for the proposed Mote contract, not captured upstream runs. Use the case IDs in test names or assertion messages. A worker must test the production Lua module, not a Rust reimplementation of its rules. Script every model call, including direct summaries. Unexpected calls fail immediately. Do not use developer sessions, credentials or a local inference server.

## Policy vectors · D · `memory_policy`

Unless overridden: fresh usage, window 200,000, judging limit 180,000, allowance 178,000, valid projection, tools available, not compacting, no overflow, `now_ms=1000000`. Start each row with `policy.initial()`, `step=1` and one eligible span per nonzero tier. The policy fixtures inject valid spans and counts directly; test their construction separately in B02–B03. Values are tokens, not percentages. `base` is a prior reading, `shown` an actual delivery. A send must name only the indicated tier. Holds have no targets, no text and no rescue. Compare the whole input state before and after `decide`.

| ID | Used | T1 / T2 / T3 | Override | Expected action, reason and tier |
| --- | ---: | --- | --- | --- |
| P01 | 89,999 | 50000 / 0 / 0 | none | hold `cadence` |
| P02 | 90,000 | 50000 / 0 / 0 | none | send `growth` T1 on first sight |
| P03 | 80,000 | 50000 / 0 / 0 | base 57,501 then 57,500 in separate runs | hold `cadence`, then send `growth` T1 below 45% |
| P04 | 100,000 | 49999 / 0 / 0 | base 70,000 | hold `mass` |
| P05 | 130,000 | 30000 / 75000 / 0 | base 100,000 | send `growth` T2 |
| P06 | 130,000 | 10000 / 20000 / 75000 | base 100,000; then also T3 stamp 120,000 | send `growth` T3; then hold `cadence` (tier cadence blocked) |
| P07 | 130,000 | 0 / 60000 / 0 | base 100,000; T2 counts 999 then 1,000 | hold `mass`, then send `growth` T2. Repeat T3 alone at 1,999 and 2,000. |
| P08 | 139,999 | 0 / 25000 / 25000 | none | hold `cadence` |
| P09 | 140,000 | 0 / 25000 / 25000 | none | send `escalation` T3, urgent; both at 24,999 instead: hold `cadence` |
| P10 | 142,000 | 8000 / 26000 / 0 | none | send `escalation` T2. Commit; at 152,000 send `pressure` T2 despite only 10,000 growth. |
| P11 | 149,999 | 5000 / 0 / 0 | none | send `fallback` T1 |
| P12 | 150,000 | 5000 / 5000 / 0 | none | send `pressure` T1, urgent. With T1 4,999 and T2 0: hold `benefit`. |
| P13 | 189,999 then 190,000 | 8000 / 0 / 0 | window 200,000, judging 195,000, allowance 194,000 | send `pressure` then `emergency` T1. At 190,001 with no pending: hold `benefit`. |
| P14 | 800,000 | 9000 / 0 / 0 | window 1,000,000, judging 900,000, allowance 899,000 | send `pressure` T1; 8,999 pending: hold `benefit` |
| P15 | 130,000 | 80000 / 75000 / 0 | base 100,000, stalled true | send `stall` T2. Without stall choose `growth` T1. |
| P16 | 100,000 | 50000 / 0 / 0 | base 99,000, debt 21,500, aborts 1 then 2 | hold `cadence`, then send `growth` T1. With debt 1, aborts 2 and T1 100,000, drain backlog. |
| P17 | 150,000 | 8000 / 0 / 0 | disable tools, then separately set compacting | hold `unavailable` both times |
| P18 | 150,000 | 8000 / 0 / 0 | muted, armed and `fits=false`; separately `overflow=true` | recover `budget` in both cases; suppression never disables safety |

### Stateful sequences

Run each sequence from fresh state. Advance a fake clock, not real time. Give each independent preparation a new `step`; repeat the same ID to test replay. Committing means the fitting request was prepared, not that the provider acknowledged receipt.

- **P19 · Estimate hold.** P12 with estimate-only readings on three dispatched steps: `estimate_hold`, `estimate_hold`, `pressure`. A transport retry after the first leaves the count at one. A fresh reading resets it. Two prior quiet estimate-only steps also count. An estimate hold cannot fall through to the 70% reminder.
- **P20 · Fallback.** Commit P11, repeat unchanged at +599,999 ms → `cooldown`; at +600,000 → `fallback`. Starting from the original stamp, a fold revision also re-arms. For growth use window 2,000,000, judging 1,900,000, allowance 1,899,000, T1 20,000, used 1,400,000; +49,999 → `cooldown`, +50,000 → `fallback`. Test each alternative independently.
- **P21 · Ignored vs quiet.** Five P12 sends each followed by one ignored response → next pick held `ignored`. Quiet steps and duplicate response IDs add nothing. Repeat with intervening tool activity after the fourth: next ignored count is one. Activity, reduction or 600,000 ms releases suppression. Confirm `memory_status` rendering alone does not advance the clock or counters.
- **P22 · Breaker.** Two failures leave ordinary sends available. Third arms; P12 grants one rescue. A nonfitting selection does not consume it. Prepare once, then repeat → `breaker`. A 499-token fold cannot clear it; 500 clears. Independently check +600,000 ms still armed and +600,001 clear. Invalidated history disallows rescue. A later failure on the same armed streak cannot grant a second rescue.
- **P23 · Harvest and drops.** After a T1 offer of 80,000, a fold saving 39,999 sets `stalled`; 40,000 does not. A distillation clears it. Clear growth stamps after a fold, not on inspection. With shown and tier stamps 120,000, dispatch a quiet 80,000 step: lower both to 80,000. A meter switch to 130,000 re-anchors them; the scale change alone cannot buy growth.

## Meter and cache vectors · E · `memory_ledger`

- **L01.** Window 200,000, reserve 20,000, framing 500, definitions 1,500, allowance 178,000, projected cost 98,000 → estimate 100,000. Fresh prior input 80,000 paired with estimate 100,000 → used 80,000. Fresh input 110,000 instead → used 110,000. No limits → label fallback, use allowance as window and cost as estimate.
- **L02.** Prior reading 160,000, reclaimed 40,000, current estimate 105,000 → used 120,000, source `estimate`. Model switch discards that prior reading → 105,000. Missing/zero usage cannot train calibration. Invalid limits fail without division or dispatch.
- **L03.** Three comparable `(input,cached,output)` rows: `(10000,8000,100)`, `(12000,6000,200)`, `(12000,10800,300)`. Insert one fold with prefix 9,000 between rows 1 and 2. Expected `(new,repay,unknown)` per row: `(0,0,2000)`, `(2000,1000,3000)`, `(0,0,1200)`. Totals: input 34,000, cached 24,800, output 600, new 2,000, repayment 1,000, unknown 6,200. Verify the identity exactly before rounding hit rate.
- **L04.** Add a second fold at prefix 7,000 before row 2. Only that earlier divergence owns repayment 3,000. Row 3 retires both. Test first warm claim, 84.99% vs 85%, four cold claims then a fifth miss, unknown prefix, missing cached count, cached > input, route change and duplicate accepted positions. Report partial evidence instead of fabricated zeros.
- **L05.** Source 10,000, summary 1,000, repayment 1,000 → one-time 3,900 relative units, 900 saved per turn, break-even 4⅓ turns. Five later requests, next fold after three → paid back but cadence too short. Source ≤ summary → unavailable. Verify cached-inclusive totals for each adapter with synthetic usage, including absent write details.

## Projection, delivery and recovery

| ID · owner | Fixture and assertions |
| --- | --- |
| A01 · A | Verify existing `model.limits`, Lua OS clock and bounded extension records. Show a transport retry reuses its prepared request. Preparation bookkeeping does not claim provider receipt. Verify debug disk and release embedded module loading. |
| B01 · B | Two identical text records with distinct positions, hidden extension 41, active block 42–58, tool result 59 and later active user. Expect position 59, not visible ordinal; block shows 42–58. Compare source records before/after projection. Repeat projection with the same records, assert byte equality. Structured calls and unsafe payloads keep original bytes and status refs. |
| B02 · B | Test merged T1 boundaries 4,999/5,000 characters and 199/200 estimated tokens independently using a fixture estimator. Test multibyte text. One protected member excludes an entire tool group. Submit a batch with one partial child or unclosed group: no checkpoint. Submit a valid smaller manual fold: preserve existing behavior. |
| B03 · B | Four disjoint adjacent leaves → two T2 parents → one T3 root. No T4 suggestion. A gap containing raw work blocks grouping. Check positive savings, exact revision span, old checkpoint reload, malformed data and failed append. |
| C01 · C | Compare contributor bytes at 20% and 90% with identical configuration. Require numeric batch example, active-work exclusion, preservation of evidence and open objectives, historical-summary warning, tier guidance and search before recall. Disabled plugin contributes nothing. |
| F01 · F | Capture quiet, nudged, retried and quiet-again requests over identical history on OpenAI, OpenCode Go and Anthropic. Same system text and prior content; only a trailing user advisory differs (allow protocol-required merging of adjacent user text). Retry bytes identical. No synthetic history entry, split call pair or duplicate reminder. Test a tool-result tail. |
| F02 · F | Original fits exactly, tip does not → `no_room`, no direct call or consumed stamp. Original exceeds budget by one → one direct summary at most. Validate shorter fit before saving. Empty, oversized, larger, cancelled, interrupted, missing cutoff or failed save → no unsafe checkpoint or evidence loss. Explicit `/compact` never emits an advisory. |
| F03 · F | Test silent headless operation and last-preparation diagnostics without terminal echoes. Apply three accepted compression failures in one batch exactly once. A successful fold supplies its tier and net savings, clears the breaker at 500 saved tokens and discounts stale pre-fold usage until a later comparable main sample. Direct-summary usage stays outside the main ledger. Metadata-less accepted replies still complete ignored rounds exactly once without calibrating usage. Route changes reset cadence independently of history-event IDs. First-activation and restored reports use reply provenance or an established route marker; missing provenance stays unverified. Budget-triggered recovery is bounded to one summary per preparation, without same-step retry or tool replay. **Open by approved scope:** provider-overflow forwarding and automatic terminal echoes need public host hooks. Pure overflow facts do not prove host integration. |
| G01 · G | Compare `memory_status` with `/memory` on fresh, withheld, delivered and stale snapshots. Verify position lookup, structured-only references, tier targets, protected reasons, bounded output across every displayed collection, continuation and unavailable usage. Compare `acp_cache` with `/memory cache` in both detail modes. Repeated inspection leaves state unchanged. |
| H01 · H | Run the [original investigation](reversible-memory.md) on SQLite and JSONL. Read numeric boundaries from projected text/status, fold, revise and distill, search for omitted `refresh_token`, page exact evidence, then repeat after restart and forks before/after the fold. Check unchanged folded prefix and no subsequent parent counters or usage in the child. |
| H02 · H | Run with the plugin disabled and with a different context manager. No extra tools, debug rows, model calls or policy records. Exercise saved version-1 checkpoints, interrupted reload and the emergency failure regression. |

A passing synthetic test is evidence for its stated case only. It is not a live provider measurement, a latency benchmark or proof of equivalence for untested upstream configuration overrides.
