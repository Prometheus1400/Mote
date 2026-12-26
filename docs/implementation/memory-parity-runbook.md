# Phase 10 · Dispatch runbook

**Accepted-scope implementation complete · 2026-12-25 · Offline verification** · [Scope](memory-parity.md) · [Shared contracts](memory-parity-contracts.md) · [Test vectors](memory-parity-cases.md)

Use the [project workflow](../implementation-plan.md#how-the-orchestrator-runs-a-batch). Astra 6.3 owns contracts and final verification. The project default for workers is `definition=delegate`, `model=opencode-go/deepseek-v4.1-flash`, `thinking=high`, `background=true`. Never run another orchestrator inside a worker.

**Authorized worker override · 2026-12-25:** OpenCode Go returned `429 GoUsageLimitError` before the host audit ran. Kaleb authorized `model=openai-codex-2/gpt-6-luna`, `thinking=medium` for this implementation. Keep `definition=delegate` and `background=true`. If this worker is unavailable, stop and report the error rather than silently substituting.

## Dispatch order

Check the approved branch, `git status --short --branch` and `git rev-parse HEAD`. Preserve unrelated edits. Record the starting revision. Do not switch an active checkout or assume permission to push. Run the baseline below before dispatch; a pre-existing failure is not a parity regression. Resolve it or get a documented waiver before proceeding.

```sh
cargo test --locked --test agent -- memory_invariants:: memory_wire:: reversible_memory::
```

| Batch | Launch | Wait for and verify before advancing |
| --- | --- | --- |
| 0 | A0 read-only | Audit complete. Approved preparation-time bookkeeping uses existing limits, Lua OS clock, accepted history and normal extension records. No settlement framework or new policy store. |
| 1 | Existing contract verification | A01; independent pure modules need no new host bindings. Any narrow notification additions are reviewed separately. |
| 2 | B, C, E together | All three focused suites pass. B and E test new modules directly from disk until packaging. No shared file edits. |
| 3 | D | P01–P23 pass, including replay and timestamp edges. After D returns, resume A for A2 to embed the now-existing modules. |
| 4 | F, G together | F01–F03 and G01 pass. Each uses the frozen interface and doubles for an unfinished peer, never edits the other worker’s files. Rerun both suites after both return. |
| 5 | H after F hands off `init.lua` | H01–H02 and the combined gate pass. No open blocker or unreviewed deviation. |

After each batch, inspect changed **and untracked** files, check ownership, run `git diff --check`, rerun the named tests independently and confirm nonzero matching tests with no failures or newly ignored cases. A zero exit from a filtered run with zero tests is not a pass. Use `cargo test --locked --test NAME -- --list` if coverage is unclear. Wait for completion notifications, not status polling. Record the evidence in the checklist below, then dispatch the next row.

## Copyable worker prompts

Send the common header plus **one** assignment. Append only the approved binding map, accepted deviations and any relevant prior failure. `M/` means `bundled/memory/`. Tests are integration targets in `tests/` unless stated otherwise.

```text
Work in the current Mote checkout. Read AGENTS.md, docs/implementation/memory-parity.md,
docs/implementation/memory-parity-contracts.md and your IDs in
docs/implementation/memory-parity-cases.md. Follow the pinned reference links in
docs/research/references/context-reuse.md. Contracts and case expectations are fixed.
Only edit the listed files. No other workers, commits, pushes, dependencies or live
model calls. Use scripted replies or fixture transport; fail on unplanned requests.
Do not copy upstream code. If blocked, stop and return a minimal failing case, file:line
and the missing decision. Do not change another owner's API or weaken a test.
Return changed paths, case ID -> test name, commands and pass/fail counts, deviations
and next blocker. M/ means bundled/memory/. Leave the working tree for review.
```

```text
A0 — Completed read-only audit. Existing limits, Lua OS clock, bounded accepted
history and extension records support the preparation-time policy contract. Keep
provider receipt distinct from preparation. Any additional typed failure or UI
notification support must be a small general facility, not a settlement framework.
```

```text
A1 — Verify A01 with existing contracts. No dispatch API, clock binding or new
policy store is needed. Own tests/memory_host.rs. Prove the existing limits and
clock are available to a replacement Lua manager and retries reuse prepared input.
Run `cargo test --locked --test agent -- memory_host:: extensions_storage::`.
```

```text
B — Own M/projection.lua, M/blocks.lua, tests/memory_invariants.rs. Implement B01–B03.
Use manager.lua as the reference for projection and compact_args; F will switch its
caller. Reuse validation for both suggestions and apply. Preserve checkpoint v1,
manual ranges and exact revisions. Load projection directly in the test harness.
Run `cargo test --locked --test agent memory_invariants::`.
```

```text
C — Own M/guidance.lua, tests/memory_guidance.rs. Implement C01. Use only Mote tool
syntax and stable text. Address ongoing objectives, historical instructions, when to
wait, batching, tiers, preservation and recall. Do not add changing usage or tool data.
Run `cargo test --locked --test agent memory_guidance::`.
```

```text
E — Own M/ledger.lua, tests/memory_ledger.rs. Implement L01–L05 as pure functions.
Read src/providers/{openai,opencode_go,shared_crate}.rs for counter semantics.
Keep incomplete evidence explicit. Provide F a fixture with one measured fold, one
missing sample and a route change. No provider edits. Load the module directly.
Run `cargo test --locked --test agent memory_ledger::`.
```

```text
D — Own M/policy.lua, tests/memory_policy.rs. Implement P01–P23 and the ordered
algorithm. Use synthetic Facts and events with explicit times. Assert inputs are
unchanged and repeated preparation IDs are idempotent. Exercise the real renderer with
B's span shape; verify its example uses only currently offered numeric boundaries.
Run `cargo test --locked --test agent memory_policy::`.
```

```text
A2 — Packaging only after B, D and E. Own src/extensions/assets.rs, src/context.rs
and tests/memory_host.rs. Register bundled.memory.projection, .ledger and .policy
alongside existing modules. Prove they load from disk and embedded assets without
registering the plugin by default. No placeholders. Run both:
cargo test --locked --test agent -- memory_host:: release_contracts::
cargo test --locked --release --test agent -- memory_host:: release_contracts::
```

```text
F — Own M/init.lua, M/manager.lua, tests/memory_wire.rs. Use existing Lua OS time,
context limits and bounded history; count nudges in fitting prepared requests. Implement F01–F03, switch selection to B's projection and D's policy, connect
E's bounded usage and fold evidence, publish the shared snapshot/report, and verify
manual vs emergency paths. Check all three final provider encodings, not just Lua
items. Do not edit provider adapters. Hand init.lua to H when finished.
Run `cargo test --locked --test agent -- memory_wire:: reversible_memory::`.
```

```text
G — Own M/tools.lua, M/presentation.lua, tests/memory_status.rs. Implement G01 using
an injected runtime fixture, including absent/stale snapshots. Retain the three-arg
setup caller, recall and paging. No selection, user-message writes or dispatch from
report formatting. Automatic terminal echoes remain open under the approved narrow host scope; status is the diagnostic surface. Run:
cargo test --locked --test agent -- memory_status:: memory_invariants::
```

```text
H — Own tests/reversible_memory.rs and M/init.lua after handoff. Implement H01–H02
through the real plugin, both stores and scripted providers. Verify public tool
schemas, commands, old checkpoints, counters, cache reports and unchanged default
behavior. Do not replace integration failures with mocks. Report other owners'
failures separately. Run the combined commands in memory-parity.md, Exit and rollback.
```

## Stop and repair

- **Missing contract or behavior change:** return the failing trace and affected IDs to Astra. For example, a nonfitting selection must not spend a nudge. A fitting prepared request may count a nudge without proving provider delivery; this is the approved upstream-compatible boundary. Require explicit approval before altering the agent loop, provider adapters, persisted schemas or user-visible defaults. No sidecar, fake tool call or extra model turn as a workaround.
- **One failing test:** resume the file owner with the exact command, failure text, expected vector and current diff. Ask for the smallest fix and a regression test. Rerun that gate and every dependent gate affected. If the same approach fails twice, stop and recheck the shared contract. Do not escalate the scope automatically.
- **Cross-worker mismatch:** pause consumers. Compare against the contract and amend it once if approved. Give one writer the shared edit, then resume dependents. If a worker changed an unrelated file, request a targeted cleanup from that worker; never reset the checkout.
- **Interruption:** leave `batch | owner | paths | last verified revision or working tree | command/result | blocker | next action`. On resume check status and rerun the last gate before advancing. Missing fixture, build failure, timeout or skipped release probe is not acceptance.

## Completion record

**Baseline · 2026-12-25:** branch `phase-10-memory-parity`, revision `c3f8a7a90fd25ab5d398a2302a4196e3aee1eb2b`. Baseline `cargo test --locked --test memory_invariants --test memory_wire --test reversible_memory` passed: 6 + 1 + 4 tests, zero failed or ignored. Verification below applies to the uncommitted working tree.

**Accepted scope:** count fitting preparations, using the existing Lua OS clock, accepted history and bounded extension records. Automatic terminal echoes and provider-overflow forwarding remain open.

**Independent verification · 2026-12-25:** 57 tests passed across the nine targets below, with zero failures or ignored tests. Owner coverage, prepared-request retry identity and the release-profile source probe each passed one additional check. Tests use scripted models or fixture transports, never real LLMs. `cargo fmt --all -- --check` and `git diff --check` passed; 407 local Markdown file links across the nine changed documents resolve.

```sh
cargo test --locked --test agent -- memory_host:: memory_invariants:: memory_guidance:: memory_policy:: memory_ledger:: memory_wire:: memory_status:: reversible_memory:: release_contracts::
cargo test --locked --lib context::tests::bundled_sources_cover_all_owners
cargo test --locked --test agent extensions_storage::transient_retry_reuses_prepared_request
cargo test --locked --release --test agent release_contracts::bundled_memory_modules_are_present_in_embedded_and_selected_sources
```

Results distinguish matched fixture behavior from Mote-specific adaptations. The [separate performance and interactive targets](reversible-memory.md#coverage-and-remaining-work) keep Phase 10 in progress; offline acceptance does not establish live cache hits.

| Behavior | Implementation owner and paths | Required evidence | Result |
| --- | --- | --- | --- |
| Host facts, preparation identity, embedded loading | A · `src/context.rs`, `src/extensions/assets.rs`, existing contracts | A01, both profiles | Adapted to existing public contracts: `memory_host` 1 passed (limits, OS clock, real JSON T2-state roundtrip); `extensions_storage::transient_retry_reuses_prepared_request` and `context::tests::bundled_sources_cover_all_owners` passed. Embedded/source probe passes in debug and release. |
| Refs, recommendations and atomic protection | B · `M/projection.lua`, `M/blocks.lua` | B01–B02 | Adapted: stable Mote numeric positions and structured-only refs. `memory_invariants` 14 passed, including `b01_projection_keeps_numeric_positions_and_does_not_mutate_sources` and `b02_closed_tool_group_protection_matches_compress_validation`. |
| Guidance | C · `M/guidance.lua` | C01 | Matched behavior: `memory_guidance` 2 passed; static contributor bytes and disabled-plugin behavior. |
| Tiers and useful folds | B, D · `M/blocks.lua`, `M/policy.lua` | B03, P05–P10, P15, P23 | Adapted: retain Mote's configurable 2,048-token recent-work default, 32 KiB summary cap and small manual-fold path. `memory_invariants` 14 and `memory_policy` 5 passed; B03 checks active adjacent roots, metadata-only gaps and accepted folds. |
| Growth, pressure, holds and fallback | D · `M/policy.lua` | P01–P04, P11–P14, P16–P20 | Matched in deterministic fixtures: `memory_policy` 5 passed (P01–P23), including `p19_p20_estimate_and_fallback_preparation_cadence`. |
| Suppression and failure recovery | D · `M/policy.lua` | P21–P22 | Matched in `p21_p22_ignored_and_failure_breaker_events`. `reversible_memory::three_rejected_folds_count_once_then_successful_savings_reset_failures` passes on both stores: three outcomes, no quiet-step recount, ≥500 saved resets failures. |
| Meter and cache economics | E · `M/ledger.lua` | L01–L05 | Adapted to bounded evidence: `memory_ledger` 9 passed; `memory_wire::successful_fold_evidence_retires_breaker_and_uses_post_fold_usage_once` verifies stale-savings discount and later usage reconciliation. Both-store reload retains measured fold fields. Runtime prefix anchors remain unknown without evidence; formula/cadence assertions use anchored fixtures, not live bills. |
| Temporary delivery, diagnostics and safety | F · `M/manager.lua`, `M/init.lua` | F01–F03 | Adapted: fitting preparation is the accounting boundary. `memory_wire` 7 passed: trailing request-only user reminders and intact call/results on three adapters, stable system prefix, quiet/retry behavior, route reset/provenance and metadata-less completed rounds. No-room and muted-policy fixtures preserve bounded budget recovery. Diagnostics use status output. |
| Inspection and cache commands | G · `M/tools.lua`, `M/presentation.lua` | G01 | Adapted to tool/command output: `memory_status` 6 passed, including `g01_every_status_collection_is_paged_and_large_cache_reports_are_capped` and `g01_protected_reasons_and_topic_previews_are_bounded`. |
| Exact recall, resume, fork and opt-out | H · `tests/reversible_memory.rs`, `M/init.lua` | H01–H02, [combined gate](memory-parity.md#exit-and-rollback) | Matched offline: `reversible_memory` 5 passed, covering exact evidence, both stores, reload/fork, durable accounting, opt-out, manual compact and failed emergency summaries. Status/cache commands leave history unchanged. |
| Automatic terminal echoes | Host/UI | Public notification surface | Open by accepted scope; status supplies diagnostics. |
| Provider-reported overflow forwarding | Host/loop | Typed notification into preparation | Implemented in the [follow-up](#follow-up--2026-12-26). |

### Follow-up · 2026-12-26

Copied position tags appeared in replies. Checking that against the installed `billion-context@0.1.219` source found more differences. These rows replace the matching rows above. The evidence is source reading and offline fixtures, not a live side-by-side run.

| Behavior | Upstream | Mote now | Result |
| --- | --- | --- | --- |
| Tags | `<acp tokens type>m00175</acp>` on text and, on its OpenAI path, tool results | `<mem tokens type>175</mem>` on both, for every provider | Adapted: own name and numeric positions |
| Copied tags | Never-echo instruction and streaming filter, including misspellings | The same, through [`register_reply_filter`](../decisions/0091-reply-filters-and-prefixes.md) | Matched for the shapes in `memory_echo` |
| Limits | 3 recent messages, 5,000 recent tokens, 5,000 characters per call, 50–20,000 per summary | The same defaults, all configurable | Matched |
| Summary placement | In-place system message | In-place user message | Adapted: adapters move instructions out of place |
| Accepted fold calls | Summary clipped to 200 characters | Clipped to 200 bytes | Matched |
| 95% pressure | Shorten large tool results, then texts; no model call | The same, also when a request does not fit | Matched; recent messages are shortened only when nothing else fits |
| Provider overflow | Detects it and has recovery paths | [One smaller retry](../decisions/0092-overflow-retry.md) | Adapted |
| Tool names | `compress`, `decompress`, `search_context`, `acp_status`, `acp_cache` | `memory_compress`, `memory_recall`, `memory_search`, `memory_status`, `memory_cache` | Renamed, no aliases |
| Terminal reminder echoes | Yes | [Saved notices](../decisions/0089-minimal-native-look-and-notices.md) when a reminder is sent, reminders pause or messages are shortened | Adapted: only on a change |

Upstream features that are off by default (external summaries, absorb, retire/restore/rewrite, saved rules) and its proxy and subagents are out of scope.
