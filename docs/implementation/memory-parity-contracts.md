# Phase 10 · Worker contracts and decision rules

**Implemented contract · 2026-12-25 · Offline acceptance verified** · [Dispatch runbook](memory-parity-runbook.md) · [Acceptance vectors](memory-parity-cases.md) · [Source trace](../research/references/context-reuse.md#what-triggers-a-reminder-in-pi)

> The [2026-12-26 follow-up](memory-parity-runbook.md#follow-up--2026-12-26) supersedes this contract for tag format, tool-result tags, summary role, default limits, recovery and provider overflow.

Use these interfaces across workers. They are internal Lua 5.4 contracts, not new public APIs. A mismatch stops the affected batch; do not let two workers invent separate fixes. The upstream reference is `billion-context@0.1.219`, not the standalone Pi extension. Numeric history positions, the calibration rule below and bounded emergency summarization are proposed Mote adaptations, not claims about upstream code.

## Inputs and module boundaries

Use the existing [Lua types](../../types/mote.lua#L97-L155) and [select context](../../types/mote.lua#L254-L274). `ctx.model.limits` can be absent. The [host](../../src/prepare.rs#L472-L480) already subtracts reserve, framing and tool definitions from `remaining_tokens`. Reuse `blocks.view()`, `set_budget`, `summary_message`, `status` and `compress`. Preserve their current return values and `nil, error` failures. All positions are inclusive integers. Optional values below are `nil`, not 0. Arrays are dense, ordered from oldest to newest unless stated otherwise.

```text
View      = {records:MoteRecordData[], blocks:Block[], edges:map<pos,bool>}
Block     = {id:string, first:int, last:int, topic:string, summary:string, children:Block[]}
Span      = {first:int, last:int, tier:1|2|3, tokens:int, chars:int, ids:string[]}
Protected = {first:int, last:int, tokens:int, reason:active|recent|group|boundary|terminal}
Candidates= {spans:Span[], protected:Protected[], pending:int[3], counts:int[3]}
Ref       = {pos:int, kind:string, tokens:int, tagged:bool}
Sample    = {pos:int, route:string, input:int?, cached:int?, output:int?}
Fold      = {pos:int, route:string, first:int, prefix:int?, source:int, summary:int, saved:int}
Meter     = {used:int, estimate:int, reported:int?, source:usage|estimate,
             window:int, judging:int, allowance:int, fallback:bool}
Facts     = {session_id:string, step:int, through:int, turn:int, route:string, now_ms:int,
             meter:Meter, candidates:Candidates, tools_ready:bool, compacting:bool,
             overflow:bool, fits:bool}
Decision  = {action:hold|send|recover, reason:string, tier:int?, targets:Span[],
             urgent:bool, rescue:bool, meter:Meter, text:string?}
```

`step` is a monotonic preparation ID in the manager’s current session runtime, distinct from history position and VM generation. Persist policy snapshots with ordinary bounded extension records when needed; do not assume this transient ID survives VM recreation. `turn` is the latest real user position or 0. `route` identifies connection and model, not credentials. `Fold.pos` is the accepted checkpoint position; combine with `first` to distinguish spans in one batch. `prefix` counts tokens before the earliest changed item, not its history position. `fits` compares the original projection, including guidance, to the hard allowance. A silent policy decision never authorizes an oversized request.

| Writer | Required interface (dot calls, no implicit self) |
| --- | --- |
| B | `blocks.candidates(view) -> Candidates`; `projection.build(mote, blocks, view, guidance) -> MoteItemData[], Ref[], cost`; `projection.cost(mote, items) -> int`. Keep existing argument compaction in the measured projection. |
| C | `guidance.setup(mote, opts)` unchanged. Static contributor only. |
| E | `ledger.meter(ctx, cost, latest, paired_estimate, reclaimed, fresh) -> Meter`; `ledger.report(samples, folds) -> Report`. `latest` and `paired_estimate` may be absent. Both functions are pure. |
| D | `policy.initial() -> State`; `policy.observe(state, event) -> State`; `policy.decide(state, facts) -> Decision`; `policy.render(decision, candidates) -> string`; `policy.commit(state, facts, delivered) -> State`. Return new values, never mutate arguments. `delivered` is the decision included in the final fitting prepared request, not proof of receipt by the provider. |
| F | `manager.setup(mote, opts, blocks, runtime)`; `init.lua` creates one `runtime = {snapshot=nil, report=nil}` per setup, passes it to manager and tools. Manager publishes `runtime.snapshot = {facts, decision, refs, candidates}` (named keys) and `runtime.report(detail) -> Report` over accepted evidence. Session-private mutable state stays in manager closures. |
| G | `tools.setup(mote, opts, blocks, runtime)`; `presentation.status(snapshot, status, args) -> string`; `presentation.cache(report, detail) -> string`. Absent runtime or snapshot: use existing block status and report `decision unavailable`, never run selection. |

### Host boundary (A)

**Approved scope · 2026-12-25:** count a reminder when included in a successfully prepared fitting request, matching upstream preparation-time bookkeeping. Network retries reuse the prepared request. There is no dispatch-settlement API, delivery guarantee or separate policy store.

- Use Lua 5.4 `os.time() * 1000` for expiry, and explicit fake times in pure tests. The trusted VM loads `StdLib::ALL_SAFE`, including OS functions. Clamp negative elapsed time to zero.
- Inspect accepted assistant replies and tool outcomes through existing bounded history. Policy evidence uses ordinary extension records with real positions and normal fork bounds; never synthetic user turns. Payload discriminators are `policy_version=1` and `fold_version=1`; checkpoints retain `version=1`. Reconstruct state only through the current bound. Hydrate report caches once from at most the latest 512 visible records independently of the restored policy cursor; old report evidence must not reapply policy events or token savings. Accepted assistant replies complete nudged rounds even when usage or route metadata is missing; only comparable usage may calibrate the meter.
- **Approved narrow scope:** expose diagnostics through the status snapshot. Automatic terminal nudge echoes remain open; an unconsumed Lua event is not a UI notification.
- **Approved narrow scope:** implement budget-triggered recovery. Forwarding typed provider overflow into the next preparation remains open because there is no current public notification. Preserve `Stop::ContextOverflow`; never infer it from generic errors or start a same-step recovery loop.

## Projection and target construction (B)

1. Build the existing ordered projection. Prefix safe text copies with `[pos=59 kind=tool tokens≈120]` using the original message estimate. Use `entry.text`, `entry.reply.text` or `entry.outcome.content` only where text decoration is safe. Never change tool JSON, call IDs, empty structured call messages, opaque payloads or signed content. Record untagged positions in `refs`. Keep user text and original evidence byte-for-byte available to recall. Block labels carry `id`, `first` and `last` and remain historical assistant text. Skip nonprojected metadata. Do not mutate `view.records` even during argument compaction.
2. Start with the current validator’s active user, recent-token set and complete-call edges. Extend protection to the entire intersecting group. Unknown edges fail closed. Never bridge protected work or a hole to improve a recommendation. Build maximal contiguous closed runs of originals for T1. Measure source text before annotation, in characters, separately from estimated tokens. For recommendations require ≥5,000 source characters and ≥200 tokens per merged T1 run. Do not reject previously valid smaller manual calls on that basis.
3. Derive block depth recursively: leaf 1, otherwise 1 + maximum child depth. Group adjacent whole active depth-1 blocks into T2 spans, depth-2 into T3. Do not offer a depth ≥3 rewrite. Exclude partial intersections, gaps with intervening raw evidence, and singleton rewrites that cannot form a valid parent. Preserve exact-range `block_id` revision separately. Count each visible source once. `pending[t]` sums eligible span tokens, `counts[t]` counts contributing source blocks for T2/T3. The policy selects a tier, not a single range. Report every offered span in that tier in position order.
4. Before saving, recheck the bound, edges, protected set, disjointness, child containment and positive savings on the actual submitted summaries. One invalid member rejects the batch. Keep the version-1 checkpoint shape and the existing tool argument schema. Do not require a guessed new block ID. A recommendation cannot guarantee savings until the model supplies the summary.

## Meter and session ledger (E)

Use `allowance = ctx.remaining_tokens`. With model limits, `window = limits.window`, `judging = window - limits.reserve`, `overhead = judging - allowance`. Without limits use `window = judging = allowance`, `overhead = 0`, `fallback = true`. Reject inconsistent or nonpositive limits before division. `estimate = cost + overhead`; `cost` already includes guidance. Never apply calibration to the Rust budget check.

Proposed conservative calibration for Mote: pair the latest accepted input count `R` with the same route’s prior uncalibrated estimate `P`. For a fresh, comparable pair with both positive and no intervening fold, use `used = max(R, ceil(estimate × min(1, R/P)))`. Without `P`, use `max(R, estimate)` for fresh usage. After a fold or missing sample use `max(estimate, R - reclaimed, 0)` with the last comparable reading if available, mark `estimate` and do not learn from it. Discard incompatible samples on route change. `reclaimed` is net accepted savings since the reading, not the entire source size. A previously billed pre-fold peak must not masquerade as fresh pressure.

For `ledger.report`, use accepted records in position order, including history now hidden behind folds. Load in bounded pages on demand, not on every selection. Use [upstream decomposition](https://github.com/ranxianglei/billion-context/blob/9c4e7d4b4e6df7272387fee4f18ad6fac55d2c8b/kernel/src/cache-report.ts#L92-L126), [claim retirement](https://github.com/ranxianglei/billion-context/blob/9c4e7d4b4e6df7272387fee4f18ad6fac55d2c8b/kernel/src/cache-report.ts#L350-L389) and [economics](https://github.com/ranxianglei/billion-context/blob/9c4e7d4b4e6df7272387fee4f18ad6fac55d2c8b/kernel/src/cache-report.ts#L262-L284):

```text
miss = input - cached
new = min(miss, max(0, input - previous_input))   # first sample: new = 0
owner = open fold with smallest known prefix; tie: earliest checkpoint then first
repay = min(miss - new, max(0, input - owner.prefix - new))  # no owner: 0
unknown = miss - new - repay
```

Use cached-inclusive input exactly once. Verify provider semantics with fixtures. Do not treat a missing read count as zero, classify writes as reads, or calculate a hit rate for zero input. Missing or inconsistent counters mark totals partial; break attribution across missing samples or route switches. A fold can claim its first following sample even if warm, then only cold samples; retire all open claims on ≥85% hits or individually after four claims. Unknown prefix means unattributed, not proof of TTL expiry.

`Report = {partial, input, cached, output, hit_pct?, new, repay, unknown, rows, folds}`. Each row carries position, normalized counts and its split. For each fold use source `S`, summary `s`, attributed repayment `T`. Estimate break-even in relative cost units as `max(0, 0.9*T + 4*s - 0.1*S) / (0.1*(S-s))` for `S>s`; otherwise unavailable. Report `paid_back` against all subsequent comparable requests and `cadence_ok` against the interval to the next fold, or unknown if absent. Label these assumptions, not dollars. Keep raw fold facts distinct from inferred attribution.

## Policy transitions (D)

State is scoped to a session. Initialize counters to 0, flags false, maps empty and optional stamps absent. Use separate clocks for ignored reminders, the failure breaker and the host fallback. On reload replay only accepted events up to the bound. A new branch cannot borrow later parent events.

```text
State = {base?, shown?, by_tier:{[tier]:tokens}, offered_t1?, stalled:bool,
         estimates:int, ignored:int, muted_at?, failures:int, failed_at?, rescued:bool,
         invalidated:bool, fallback?:{at,used,revision}, revision:int,
         aborts:int, debt:int, last_event?, last_step?}
Event = {id, kind:fold|failure|activity|ignored|abort|scale, now_ms,
         used?, tier?, saved?, invalidated?}
```

Consume events in acceptance order exactly once using a monotonic cursor. Ignore `event.id <= last_event` and skip commits with `facts.step <= last_step` when those cursors exist. Record the new cursor on success. `activity` means memory-tool use in the response, **not** the code path serving an inspection. `ignored` means a delivered reminder got a completed response without memory activity or reduction. Never record both for one response. Cancellations before dispatch earn neither.

- `fold`: increment revision, clear ignored/muted, growth stamps, abort debt and per-tier stamps. Set `stalled` for an offered T1 fold saving less than half its offered tokens; clear on distillation or sufficient harvest. Consume `offered_t1`. Only `saved >= 500` clears the failure streak and rescue flag.
- `failure`: clear ignored/muted as activity, increment failures, stamp time and track invalidated history. Arm at three. A repeated failure does not mint another rescue. `activity` alone clears ignored/muted, not failures. `ignored` increments the streak; the fifth stamps `muted_at`.
- `abort`: bank positive growth since the current reference, increment aborts and re-anchor that reference to `used`. Only the second and subsequent aborts make the debt payable. `scale`: reset incompatible meter samples, debt and estimate streak; replace existing growth stamps with the new reading, preserving whether a reminder was outstanding. Do not create another first-sight bypass.
- Before deciding, expire suppression at elapsed ≥600,000 ms and failure state at elapsed >600,000 ms. Lower established growth stamps to `min(stamp, used)` on a drop. Apply these changes to a local copy; commit them when the fitting request is prepared. Expire an old streak before adding a new event too.

### Ordered decision algorithm

Use positive half-up rounding. `p1,p2,p3` and `c2,c3` are the pending masses and counts. Compare percentage boundaries using integer products. The default growth step `G=50000`, floor `L=22500`, benefit `B=max(5000, round(judging/100))`. `u=used/window`. `pick` stops tier selection, not the final gates.

```text
tier_blocked = false
if overflow or not fits: recover(budget)                   # never send oversize
if compacting or not tools_ready: hold(unavailable)
est = source == estimate ? state.estimates + 1 : 0
ref = shown ?? base ?? used
first = no shown and no base and u >= .45 and max(p) >= G
bank = aborts >= 2 ? debt : 0
drain = bank > 0 and no shown and u >= .45 and max(p) >= 2*G
ready = first or drain or used - ref + bank >= L
pace(t) = by_tier[t] absent or used - by_tier[t] >= L
if u >= .75:
    if 0 < est <= 2: hold(estimate_hold)
    pool = [1,2,3]; if stalled and max(p2,p3) >= B: remove 1
    t = largest pending in pool, ties to lowest tier
    if pending[t] < B: hold(benefit)
    pick(t, u >= .95 ? emergency : pressure)
else:
    if ready:
        if stalled and p3 >= 75000 and p3 > p2 and pace(3): pick(3,stall)
        if stalled and p2 >= 75000 and pace(2): pick(2,stall)
        if p1 >= G: pick(1,growth)
        else if c2 >= 1000 or (p2 >= 75000 and p2 > p1):
            if pace(2): pick(2,growth)
            else: tier_blocked = true
        else if c3 >= 2000 or (p3 >= 75000 and p3 > max(p1,p2)):
            if pace(3): pick(3,growth)
            else: tier_blocked = true
    if no pick and u >= .70 and max(p2,p3) >= 25000:
        pick(p3 >= p2 ? 3 : 2, escalation)
    if no pick and u >= .70 and T1 spans exist and max(p) >= B:
        if fallback absent or revision changed or used - fallback.used >= G
           or now_ms - fallback.at >= 600000: pick(1,fallback)
        else: hold(cooldown)
if no pick: hold(no_target if max(p)==0 else cadence if not ready or tier_blocked else mass)
if muted: hold(ignored)
if armed and (rescued or invalidated): hold(breaker)
send(pick, rescue=armed)
```

For `hold` and `recover`, return empty targets, no text and both flags false. Set `tier` only on send. `decide` calls `render` only for sends. A rescue names one eligible attempt and instructs the model to stop on failure. Use urgent wording for escalation, pressure and emergency; a fallback is an early advisory. `render` names only the selected tier’s candidates, includes a valid numeric batch shape and distinguishes protected work. Avoid system text changes. No estimates of actual savings before submission.

`commit` is idempotent by preparation ID. Recompute the same normalization and `est` from the original state and facts for every fitting prepared main step, including quiet ones. Do not commit a failed `recover`; evaluate a smaller fitting projection once, with `compacting=true`, before returning. Seed missing `base` with `used`. Only a prepared `send` spends rescue, sets `shown` and `by_tier[t]`, records T1 offered mass for T1, and stamps `fallback` for a fallback pick. A quiet step never counts as ignored. The first sight, pressure and escalation paths are not subject to the fallback cooldown.

## Integration and display (F, G)

F constructs the original projection, obtains one decision and measures the complete candidate request. For a send, append only `{kind='new', message={kind='conversation', entry={kind='user', text=text}}}` after complete groups. If it does not fit, return the original with `hold(no_room)`; never initiate compaction just for a tip. Reuse prepared input on retry. Save no synthetic user entry. Keep `/compact` on its existing manual path.

For `recover`, allow at most one budget-triggered summary attempt per preparation. Forwarding typed provider overflow into the next preparation remains open under the approved narrow host scope; it must not start a same-step retry. Choose a closed prefix before the active request and protected suffix, never through a block. Require nonempty text within the existing byte limit, valid boundaries, a strictly smaller projection and final fit. Persist only after validation. No cutoff, failed save, repeated overflow or invalid result: return the budget/underlying error without retrying a tool or discarding evidence. A provider error must be positively classified as overflow, not inferred from a generic 400. Do not implement an unapproved retry path.

`blocks.compress` adds `folds={{first,last,tier,source,summary,saved},...}` to its success result; the existing `blocks` receipt and checkpoint schema are unchanged. `tier` is resulting block depth and the cost fields are estimator tokens. After successful compression, tools optionally call `runtime.record_fold(call,result)`; rejection never calls it, and evidence failure must not turn a committed fold into a failed receipt. The runtime records bounded ordinary fold evidence, applies it once, and discounts net savings from stale pre-fold usage until a fresh comparable main sample arrives. Unknown prefix-token anchors remain unknown. Direct summary usage is not a main-ledger sample.

`runtime.session_id` names the current preparation session. `runtime.snapshot` also carries `session_id` and `through`; `facts` and `decision` describe the last fitting preparation, not confirmed provider receipt. Show this historical decision with its bound when its session matches and its bound is no later than current history. Advancing history does not erase the last-preparation trace. Hide cross-session or future-bound snapshots; derive current spans from a fresh view, never from the historical snapshot.

G keeps `memory_status({})` and `/memory` compatible. Add `scope='uncompressed'|'compressed'`, `view='ranges'|'messages'`, `first` and bounded `limit` (default 20, max 80) with continuation. Show the last prepared or held decision and its bound separately from current eligible spans. Never label a historical snapshot as the current eligibility view or reuse a cross-session/future-bound snapshot. Add `acp_cache({detail='summary'|'full',first?,limit?})` and `/memory cache [summary|full] [first] [limit]` from one formatter; default to summary. Bound full-detail rows and folds with continuation (default/max 80). Tool calls are normal history, but reading a report must not itself record a fold, consume a rescue or count as a preparation. Keep `/memory recall` and search paging intact.
