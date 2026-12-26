# Phase 10 · Match Billion Context’s working-memory behavior

**Default behavior matched or adapted · Offline verified · 2026-12-26** · [Phase 10 baseline and remaining checks](reversible-memory.md) · [Source trace](../research/references/context-reuse.md#what-triggers-a-reminder-in-pi) · [Orchestration rules](../implementation-plan.md#how-the-orchestrator-runs-a-batch)

The [verification record](memory-parity-runbook.md#completion-record) lists matched behavior, adaptations and remaining gaps. The [dispatch runbook](memory-parity-runbook.md) retains bounded assignments and gates; the [Lua contracts and algorithms](memory-parity-contracts.md) and [offline acceptance vectors](memory-parity-cases.md) define the implementation.

The opt-in manager gives the model stable references to finished work, recommends useful folds, and preserves exact evidence for later recall. Its policy also decides when to leave the conversation alone. Long-session performance remains a separate validation target.

Match the behavior of `billion-context@0.1.219` by default. For each row below, record an offline fixture and either **matched**, **adapted** with a reason, or **open**. A similar tool name or a passing storage test does not close a row. Keep `bundled.memory` opt-in. Do not port a proxy, add a second agent loop or change the default manager. **Scope:** the first pass used existing public host APIs. The [follow-up](memory-parity-runbook.md#follow-up--2026-12-26) added [reply filters](../decisions/0091-reply-filters-and-prefixes.md) and [overflow retry](../decisions/0092-overflow-retry.md). Reminders reach the terminal as [notices](../decisions/0089-minimal-native-look-and-notices.md).

## Parity scope

| Area | Starting point at `c3f8a7a` | Required result | Owner |
| --- | --- | --- | --- |
| References | `manager.lua` projects entries without `record.pos`; visible order skips records | Project stable positions, approximate size and kind. Use the same boundaries in reminders, tools, search and receipts. | B |
| Standing guidance | `guidance.lua` lists tools and a short preservation rule | Teach when to wait, batching, evidence quality, historical summaries, unfinished objectives and tier-specific recall. | C |
| Range recommendations | `blocks.lua` tracks protection and closed groups; status prints bare intervals | Offer only executable spans, with costs, reasons for protection, block targets and a valid example. | B, D |
| Accounting | The manager compares projected cost and a prior input count against the remaining budget | Distinguish estimated sent input, provider measurements, full window and hard input allowance. | A, D |
| Cadence and suppression | Tip at 70–85% with eligible history and a usage check | Apply the decision table below, including growth, escalation, ignored reminders and failed folds. | D |
| Delivery | `manager.lua` appends an instruction; adapters collect instructions into system text | Send a request-only user reminder at the tail. Leave standing instructions and historical messages stable. | F |
| Tiers | Nested checkpoints and exact-range revisions exist | Select profitable T2/T3 targets, retain ancestry and prevent useless top-tier rewrites. | B, D |
| Recovery | Above 85% the manager tries a direct summary if a cutoff exists | Bound budget-triggered recovery independently of advisory suppression. Provider-overflow forwarding is open under the approved narrow scope. | F |
| Diagnostics | `memory_status` and `/memory` show blocks, budget and ranges | Explain the prepared decision, including suppression. Automatic terminal echoes are open under the approved narrow scope. | F, G |
| Cache costs | Latest available input and cached counts | Reconcile session usage with folds, including unknowns, repayment and estimated break-even. | E, G |
| Recall | Bounded search and paged recall already keep blocks folded | Prove exact, prefix-preserving recovery after tier changes, restart and fork. | H |

## Contracts to settle before dispatch

Astra 6.3 owns the examples, interfaces and acceptance decision. Use [public context and storage contracts](../engineering-spec.md) for all policy. Rust owns trustworthy request facts, boundaries, cancellation and the final budget check. Lua owns the decisions and wording. Do not add memory-specific provider branches.

```mermaid
flowchart LR
    H[History through accepted position] --> V[Projected entries and eligible spans]
    V --> D[Lua policy decision]
    U[Budget and provider samples] --> D
    D -->|send| T[Append temporary user item]
    D -->|hold| P[Rust budget check]
    T --> P
    P --> W[Provider encoding]
    D --> S[Status and debug view]
    W -->|accepted outcomes| H
```

- **Identity.** Keep numeric `first`/`last` and `block_id`. For example, if record 41 is hidden metadata and 42–58 are folded into `b3`, the next visible record is still position 59. Show `b3` with its covered span. Never infer a position by counting messages. Annotate projected copies only, keep structured arguments, IDs and signed content intact, and give untaggable items a status lookup. Resolve within the current session and `through` bound. Reject stale or partial spans atomically and return current alternatives.
- **One view.** Build candidates from the same protected set, complete call groups, whole child blocks and cost rules that `compress` validates. Separate pending source tokens from predicted savings and actual net savings. Count tags and guidance in the request. Use the full window for percentage bands when known, not the post-reservation allowance; never subtract tools or output twice. Label any fallback denominator.
- **One decision per prepared step.** Inputs: bounded view, measured or estimated usage with provenance, limits, latest accepted outcomes, prior policy state and an injectable clock. Return action, reason, tier, targets, meter, suppression cause and proposed state changes. Keep a proposed reminder distinct from one included in a fitting prepared request. Count at preparation, not confirmed provider receipt, matching upstream. Status reads must not advance counters. A transport retry reuses the prepared request. An over-budget selection must not spend a reminder or rescue. Cancellation after preparation does not undo the count; no dispatch-settlement API is required.
- **State lifetime.** Scope cadence and failure history to the session. Apply each outcome once. Re-anchor on a fold or meter change, invalidate incompatible measurements on model switch and rebuild from bounded evidence on resume. A fork inherits only eligible history through its fork point, never the parent’s later counters. Prefer existing checkpoints and extension records; keep older checkpoints readable. Never put debug text or synthetic user turns into durable model history.

## Decision table for the offline reference cases

Use the [pinned source trace](../research/references/context-reuse.md#what-triggers-a-reminder-in-pi), not a guessed interval from `frequency`. These are upstream defaults to test before tuning. T1 folds original ranges, T2 distills T1 summaries, T3 condenses T2 summaries. Compare only active, eligible material. The growth step `G` is 5% of the judging limit clamped to 50,000–50,000 tokens by default. The repeat floor is `max(20,000, 0.45 × G)` = 22,500 tokens.

| Case | Expected decision |
| --- | --- |
| Growth, below pressure | Require the repeat floor since the baseline or last shown reminder. Prefer T1 at `G` pending. Test T2 then T3 at `1.5 × G` when larger than lower tiers, or via block counts (1,000 and 2,000), with per-tier cadence. When a T1 fold harvests less than half the offered mass, test preferring qualifying distillation over stalled T1. |
| Fresh backlog | With no outstanding reminder or baseline, at ≥45% and ≥`G` pending in a tier, waive growth but still apply tier selection. A successful fold can re-arm this path. An ignored reminder cannot. After repeated aborts, count skipped measured growth toward the floor and test backlog draining at twice the T1 threshold. A single redirect must not trigger it. |
| 70% to below 75% | If growth selected nothing, target the heavier of T2/T3 at ≥`G/2`; T3 wins a tie. |
| ≥75% pressure; ≥95% emergency | Bypass growth cadence. Choose the largest useful tier, subject to `max(5,000, round(0.01 × judging limit))` pending tokens. Set the emergency flag at 95%. Pressure and tier escalation already use urgent wording. Hold pressure for at most the first two consecutive estimate-only rounds. Never defer hard budget enforcement. |
| Kernel silent, ≥70% | Allow an early host reminder only with an executable original range, sufficient benefit and no estimate hold. Repeat only after reduction, another `G` of growth or ten minutes. Do not apply this cooldown to kernel picks. |
| Ignored reminders | Five nudged rounds without reduction or memory-tool activity suppress further reminders. Evidence on an intervening quiet step resets the streak. Resume on evidence or after ten minutes. |
| Failed attempts | Three consecutive failures arm a session breaker. Shorten repeated refusals. Allow one eligible rescue per armed streak, not for invalidated history. Test 499 vs 500 tokens reclaimed and just over ten minutes without failure for reset. |
| Final delivery | Require available tools, no competing compaction and enough space. Render at most one reminder. Show a token breakdown, eligible and protected spans for T1 or named blocks for T2/T3, and a valid batch example. Keep utilization percentages in diagnostics. Log the reason if withheld. |

**Worked fixture.** With a 200,000-token window, fresh usage of 142,000, T1 pending 8,000 and T2 pending 26,000, ordinary mass thresholds fail. The 71% escalation selects T2, not a generic T1 tip. At 152,000 with the same candidates, pressure selects T2 without another 22,500 tokens of growth. With only 4,999 useful tokens and no other target, pressure alone must not solicit a fold. Repeat with missing measurements and a clock under test control.

## Worker batches

The [dispatch order](memory-parity-runbook.md#dispatch-order) defines ownership and dependencies. Verified test results belong in the [completion record](memory-parity-runbook.md#completion-record).

**0 · Contract gate.** Astra pins input/output traces for the table, including the final host gates. Compare Mote’s 2,048-token default and 32 KiB byte cap with the upstream kernel defaults (3 recent messages, 5,000 recent tokens, 5,000 characters minimum per source span, 50–20,000 characters per summary). Distinguish the 200-token recommendation filter in `kernel/src/viable.ts` from apply-time checks. Test tiny windows and Unicode. Keep existing explicit options and small manual folds usable. Agree on any default or schema changes with Kaleb before dispatch. Use fitting preparation as the accounting boundary, accepted history for outcomes, Lua OS time for expiry, and normal bounded extension records for policy evidence. Resolve any narrow typed-error and debug-notification needs through public APIs. If a hook is missing, require a failing example and approval for the smallest general extension, not a private path.

```mermaid
flowchart LR
    A0[Existing host contract] --> B[Projection]
    A0 --> C[Guidance]
    A0 --> E[Ledger]
    B & C & E --> D[Policy]
    D --> A2[Embedded modules]
    A2 --> F[Delivery]
    A2 --> G[Inspection]
    F & G --> H[Integrated acceptance]
```

## Exit and rollback

Astra reviews each diff and independently runs the combined suite after the new targets exist. Use [offline fixtures only](../decisions/0080-offline-model-tests.md), including direct summary requests. Unexpected calls fail the test.

```sh
cargo test --locked --test memory_host --test memory_invariants --test memory_guidance --test memory_ledger \
  --test memory_policy --test memory_wire --test memory_status --test reversible_memory
cargo test --locked --test extensions_storage --test release_contracts --test readme_turn
git diff --check
```

Record revision, commands, fixture results and approved differences in the [completion record](memory-parity-runbook.md#completion-record). Keep [performance and interactive checks](reversible-memory.md#coverage-and-remaining-work) open until separately measured. Wire equality proves placement, not provider cache hits. Roll back by deselecting `bundled.memory`; verify the default manager can still read original history without the plugin.