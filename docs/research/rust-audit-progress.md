# Rust audit progress

## Resume here

| Field | Current value |
| --- | --- |
| Updated | 2027-01-01 · Q73 #251 open · checkpoint 13 reviewed · Q43 #253 passed CI · Q49 #255 passed CI · Q52 #257 open · Q52 #257 passed CI · Q36 #259 passed CI · Q44 #260 passed CI · Q48 #261 passed CI · Q51 #263 passed CI · Q55 #264 open · Q55 #264 passed CI · Q60 #267 open · Q60 #267 passed CI · Q61 #268 open · Q61 #268 passed CI · Q62 #269 passed CI · Q63 #270 passed CI · Q41 #271 passed CI · Q53 #272 passed CI · Q72 #274 passed CI · Q69 #276 passed CI · Q74 #277 passed CI · checkpoint 16 reviewed · Q56 #278 passed CI · Q57 #279 passed CI · Q58 #280 passed CI · Q59 #282 passed CI · Q75 #284 passed CI · checkpoint 17 reviewed · Q47 #286 passed CI · Q45 #288 passed CI · Q64 #289 passed CI · Q65 #290 passed CI · Q67 #291 passed CI · Q68 #292 passed CI · Q76 #293 passed CI · Q45 span-budget correction #294 passed CI · checkpoint 18 reviewed · Q79 #295 passed CI · Q80 #296 open |
| Current | Checkpoint 19 complete · all audit implementation PRs open and green at their recorded heads |
| Next action | Await Kaleb’s merge instructions. No audit queue changes were merged. |
| Worktree | `.worktrees/rust-audit` · branch `audit/q80` · parent `edda20f` · head `aff482d` |
| Stack and tracking issue | GitHub stack [#174](https://github.com/Prometheus1400/Mote/stack/174). Parent [#170](https://github.com/Prometheus1400/Mote/issues/170). Task issues: 2.1 #171, 1.1 #177, 1.2 #178, 1.3 #179 |
| Last merged queue ID | None. Task 4.13 shipped separately in [#168](https://github.com/Prometheus1400/Mote/pull/168). |
| Open stack | #172 Q07 · #173 Q08 · #175 Q01 · #176 Q02 · #180 Q82 · #181 Q03 · #182 Q04 · #183 Q05 · #184 Q06 · #185 Q09 · #187 Q10 · #189 Q11 · #190 Q12 · #192 Q33 · #194 Q15 · #196 Q16 · #197 Q17 · #198 Q18 · #199 Q19 · #201 Q24 · #202 Q26 · #204 Q13 · #205 Q27 · #208 Q50 · #209 Q39 · #211 Q42 · #212 Q25 · #214 Q14 · #216 Q46 · #218 Q66 · #220 Q23 · #222 Q54 · #224 Q20 · #226 Q21 · #227 Q77 · #229 Q29 · #230 Q30 · #231 Q22 · #233 Q28 · #235 Q31 · #236 Q32 · #238 Q34 · #240 Q35 · #242 Q70 · #243 Q71 · #244 Q78 · #246 Q37 · #247 Q38 · #249 Q40 · #251 Q73 · #253 Q43 · #255 Q49 · #257 Q52 · #259 Q36 · #260 Q44 · #261 Q48 · #263 Q51 · #264 Q55 · #267 Q60 · #268 Q61 · #269 Q62 · #270 Q63 · #271 Q41 · #272 Q53 · #274 Q72 · #276 Q69 · #277 Q74 · #278 Q56 · #279 Q57 · #280 Q58 · #282 Q59 · #284 Q75 · #286 Q47 · #288 Q45 · #289 Q64 · #290 Q65 · #291 Q67 · #292 Q68 · #293 Q76 · #294 Q45 span-budget correction · #295 Q79 · #296 Q80 · #297 Q81 · #298 Q83. CI passed through #298. Task 4.11: #287. Task issues: 2.2 #186, 2.3 #188, 4.3 #191, 3.1 #193, 3.2 #195, 3.6 #200 (Q24–Q26), 2.4 #203, 3.7 #206, 4.17 #207 (Q50, Q39), 4.8 #210, 2.5 #213, 4.12 #215, 5.4 #217, 3.5 #219, 4.18 #221, 3.3 #223, 3.4 #225, 4.1 #228, 3.8 #232, 4.2 #234, 4.4 #237, 4.5 #239, 5.6 #241, 4.9 #252, 4.14 #254, 4.16 #256, 4.10 #258, 4.15 #262, 5.3 #265, 5.5 #273, 5.1 #275, 5.2 #281, 5.8 #283. |
| Next after Q83 | Await Kaleb’s merge instructions; no queued implementation after Q83. |

Q83 read-only preflight (`openai-codex` Luna, `50e24c25-6f70-43da-ae9e-3aad43808802`): verify cumulative 23-rule profile after the 180-line probe and disposition, compare per-binary test inventories, and reconcile the final tracked Rust tree against audit snapshot `1b6cb09a74fb69b8ab1fce6e5171091ca6751da8` (282 files, 213,051 physical lines), coverage ledger, and all 14 structural recommendations. `.github/rust_size.py` is advisory and compares changed files only; use it alongside a full tree comparison. Record current toolchain, per-site exceptions and size decisions, and distinguish implemented in an open stack from merged on `main`. Q83 branch starts at exact green Q81 (`c0681bb`); Q10, Q25, Q33, Q50 and Q82 are ancestors. Read-only probe on `c0681bb` with threshold 180: 67 emissions, 43 physical sites, 2,117 test/bench entries, 322 tracked Rust paths. Raw JSONL, normalized `sites.tsv`, `inventory.txt` and `tree-before.txt` in `/var/folders/pd/4n8zcp6s5k99tjwt_2jrdq4h0000gn/T/mote-q83.64ytk2Z9Od/`; implementation triage delegated to Sol high (`openai-codex`, `59036eb5-55ee-480d-9a15-ffa26b613b8f`), finding reconciliation to Luna (`99e5a206-1757-4084-8fc5-4b81b042369e`). Recovered original Syn 2.0.119 scanner at `/var/folders/pd/4n8zcp6s5k99tjwt_2jrdq4h0000gn/T/tmp.UQdIZlbpzC/target/debug/inventory`. It reproduces audit snapshot (282 paths, 213,051 physical lines, 153,480 outside directly marked tests across all files); Q81 baseline 322 paths, 220,961 physical lines, 157,974 outside directly marked tests, 43 added/3 removed paths. These totals include standalone test files; implementation ranking uses `src/` and separately excludes the launcher test file. Exact baseline snapshots and results in the same Q83 evidence directory.

Checkpoint 19 finding coverage: Luna matched all 64 identifiers to audit tasks and all 14 structural recommendations to scope decisions. V1 is the separate merged #168 (`02f7666`); the others are proposed in the open stack, not closed. Keep the recorded follow-ups visible: Q03 unusual-TMPDIR image plugin/gid fixtures, Q10 duplicate CLI action pre-validation, Q42 route/task-storage race, Q60 notice burst gap (#266), and Q71 unverified partial-child-file failure. M9/M13 keep existing service/dispatch boundaries and M14 leaves fixture-sharing candidates optional. Q81 exact tracked-source scan: 7 `needless_pass_by_value`, 8 `too_many_arguments`, 1 `type_complexity`, 1 `ref_option` expectations in the staged policy; none for Q81's three rules. Record final line-lint expectations separately; unmeasured savings remain unclaimed.

Q83 size triage inspected all 43 sites and proposed candidates for local extraction at 21 and narrowly reasoned expectations at 22. Apply the minimum genuine cuts, not a fixed split quota. Preserve the terminal scheduler, session inbox and agent step ordering; do not reopen those ownership decisions. Single-writer cohorts: host/context, frontend layout/input, scheduler/reflow, session/providers/CLI, SQLite/test fixtures (Sol `59036eb5-55ee-480d-9a15-ffa26b613b8f`, all five cohorts implemented). Keep baseline test counts per binary: lib 1,261; main 34; agent 284; bench 13; plugins 9; UI 516. Cumulative staged lint profile is 23 rules plus two preexisting Cargo rules (`duplicate_mod`, `field_reassign_with_default`).

Q83 host/context: 8 sites resolved (5 local cuts, 3 item expectations for publication and cohesive installers), 35 sites/52 emissions remaining without migrations. Strict Clippy both modes, fmt, diff, 212 focused tests passed. Stable patch SHA `35323a614653f98d4f3665a3ee23925c974ae141e926b96f117101a06547a5aa`; evidence `/var/folders/pd/4n8zcp6s5k99tjwt_2jrdq4h0000gn/T/mote-q83-host.HHCb73wc2K/`. Luna review `c31199a6-8d49-4941-83c6-b23c631a6ded` found no blockers: registration names/order, rollback, role priority and fallback, fixture setup and expectation reasons preserved.

Q83 frontend layout/input: 8 sites resolved (7 private-helper cuts, 1 expectation for the single composer grapheme pass), 27 sites/36 emissions remaining without migrations. Strict Clippy both modes, fmt, diff, 314 focused loopback tests passed/1 ignored. Patch `34dd34849e84bb010e87fd47266bfbd080964bea3deddfb78cc0740872568736`, raw evidence `/var/folders/pd/4n8zcp6s5k99tjwt_2jrdq4h0000gn/T/mote-q83-layout.53i7DGYTn7/`. Host patch unchanged; Luna review `581059a1-c34c-4a76-b4bb-41e7660ac708` found no blockers in input/command precedence, composer/picker layout and clipping, view cache placement, or tool diff precedence.

Q83 scheduler/reflow: 3 sites resolved (notice-row collection cut and 2 expectations for ordered loops), 24 sites/30 emissions remaining unchanged. Strict Clippy both modes, fmt, diff, 97 focused loopback tests passed. Patch `54b259879ede42f648d7bfdbdb625a969808af30250055fdbb4ff50034f6029b`, evidence `/var/folders/pd/4n8zcp6s5k99tjwt_2jrdq4h0000gn/T/mote-q83-scheduler.MIqsXsLH9i/`. Host and layout unchanged; Luna review `cf249157-ee5c-4e85-9949-ec14b5e62ada` found no blockers in notice hook order, fallback/empty semantics, anchors, or expectation reasons.

Q83 session/providers/CLI: 8 sites resolved (3 local cuts; 5 expectations for agent/session ordering and coherent fixtures), 16 sites/17 emissions remain unchanged. Strict Clippy both modes, fmt, diff, 241 focused tests passed. Network-denied `--list-models` smoke with empty and static fixture homes passed without a session store. Patch `f9119f0951db76af747e4e74a1689a3c65c0fcfe952bef50a8282297f6a91e2c`, evidence `/var/folders/pd/4n8zcp6s5k99tjwt_2jrdq4h0000gn/T/mote-q83-runtime.i9zsa8J0hH/`. Earlier cohorts unchanged; Luna review `8dc3775f-4ca6-4f1a-8535-4efefd021514` found no blockers in OpenAI preview/fallback/verification, CLI runtime close, or expectation reasons.

Q83 SQLite/test fixtures: 16 sites resolved (5 cuts, 11 expectations), zero remaining warnings in the 180-line probe. Strict Clippy both modes, fmt, diff, 81 focused tests passed including the plugin driver's 748 Lua cases; ignored PTY probe listed, not run. Generated fixture init bytes unchanged; exact 2,117-entry inventory matched. Patch `d575449bc61fff2c51835573db69631d0f94a167f4954d57b5a323439ff58a06`, evidence `/var/folders/pd/4n8zcp6s5k99tjwt_2jrdq4h0000gn/T/mote-q83-fixtures.LnjZRJur0J/`; Luna `5e321c6e-157d-4032-8f70-5b432f3e0780` found no SQLite transaction, fixture ordering/assertion or driver registration blockers.

Q83 integrated: 43 dispositions (21 local cuts, 22 item-level expectations). Policy enabled at 180 lines, with all 23 audit lints configured at warn/deny plus two preexisting allows, both thresholds verified, 43 local Markdown link targets checked. Staged SHA-256 `5596c06abdc836fe92e2a7da2acb511a8e65e1fa84f0447b885aebbf29ad7996`; integrated gate `proc_9a11` passed strict Clippy both modes, fmt, StyLua, diff, per-binary identity of all 2,117 test entries, and the full macOS offline suite (2,099 passed/7 ignored). Size reporter tests 28/28. Identical binary patch committed and pushed as `4f3b39adcfea804964854975d999480d3aa69812`; [#298](https://github.com/Prometheus1400/Mote/pull/298) opened on #297, tracked and linked to #174. Exact required checks passed at `4f3b39adcfea804964854975d999480d3aa69812`: `ci` Rust run 53301735315 and `title` run 53301813389 (`proc_7aa2`). Checkpoint 19 complete. Confirmed all 83 numbered remote audit branch tips are in Q83 ancestry and the ledger lists 84 open stack PR entries, including the extra Q45 correction.

Same Syn scanner on the exact staged Q83 tree: 322 paths (43 new and 3 gone vs audit; no path changes vs Q81), 221,216 physical lines, 158,505 outside directly marked tests across all files. `src/` ranking (excludes standalone launcher tests) counts above 1,000/1,500/2,500 implementation-estimate lines: audit 30/16/8, Q83 30/16/7. Host 5,542 → 4,785, headless 4,149 → 3,831, composer 3,588 → 3,331, session 3,156 → 2,902, frontend core 4,801 → 4,707, frontend loop 2,413 → 2,144. The profile governs function responsibilities; it did not shrink the entire tree. The staged scan, original scan, both Rust path inventories and advisory reports are in the Q83 baseline directory. Q82 advisory changed-file report flags no new function crossing; PR #298 records why the four touched modules above 2,500 stay together and identifies each larger touched file’s job. The audit-wide report also flags `src/frontend/styled.rs` (cell projection and wrapping) and `src/prepare.rs` (request preparation and its budget); those remain cohesive. The worktree is clean.
| Blockers and decisions | None. Merging waits for Kaleb. |
| Task issues | Open one per task when it starts. Generator: scratchpad `issues.py task N.N 170` (regenerate from the plan if the scratchpad is gone). Policy PRs are recorded on #170. |
| Publishing notes | `gh stack sync` does not pick up a new PR; run `gh stack link <all PR numbers, bottom to top>`. |

**The coordinator writes this file.** For the Codex handoff, map the Sonnet role to Sol at medium effort and the Haiku roles to Luna at high effort. Use the `openai-codex` connection for subagents. Use targeted Luna assignments and keep architecture decisions, Git operations, and integration with the coordinator. Read the [assignment rules](rust-audit-implementation-plan.md#sonnet-and-haiku) and [resume procedure](rust-audit-implementation-plan.md#coordinator-state) before assigning work. Open the brief linked from the current ID, its PR record, the matching [queue entry](rust-audit-implementation-plan.md#pr-queue) and its acceptance criteria. Reconcile the actual checkout and remote state first. Keep this section short enough to read at every restart.

## Current work

### Q76

Luna high (`openai-codex`) moved 91 core and 41 terminal geometry tests on Q68, exact green parent `709d9da3ae3b54de2161429e67423ecaeaa1da0d`. Commit `d2453add19de51e4bcbecc79fb33a196a1006c57`. Coordinator matched 2,114 discovered entries per binary with only 132 mapped relocations, and compared attributed test bodies, fixtures, and production prefix. Worker focused tests: core 103, geometry 44, suite layout 5; fmt/diff/bench Clippy passed. Exact-head verification `proc_831f` passed inventory again, fmt/diff/bench Clippy and the full offline suite (2,096 passed, 7 ignored). Opened, tracked and linked [#293](https://github.com/Prometheus1400/Mote/pull/293) atop #292 in stack #174. Required `ci` and `title` passed on the exact published head. Task 5.8, M14b.

### Checkpoint 18 follow-up

Sol verified Q76 discovery and found no blockers in footer, composer, edit script, status or view target offsets. Q45 F8 still allocates owned `Span`s before the row/byte cap, both for hidden styled view rows and rejected styled tool rows. Track under task [#287](https://github.com/Prometheus1400/Mote/issues/287). Luna preflight recommends validating/counting borrowed spans before materializing admitted rows, preserving exact diagnostics and empty-span precedence. Luna implemented on `audit/q45-span-budget` from exact green parent `d2453ad`. Exact head `6e49d12da0b564d4fa9b5787e131b4e9015a379c`; Sol reviewed it and confirmed the checkpoint blocker is resolved. Exact-head checks (`proc_29d1`) passed: 28 views unit, 19 view layout, 35 tool presentation, 2,098 passed/7 ignored full offline, fmt/diff/bench Clippy. Opened, tracked and linked [#294](https://github.com/Prometheus1400/Mote/pull/294) atop #293 in stack #174. Required `ci` and `title` passed on the exact published head. Checkpoint 18 complete.

Reran the Q06 redraw workload on `d2453ad`: `cargo test --locked --offline --features bench --test bench tool_row_bench::cost_of_a_redraw -- --ignored --nocapture`. Debug medians across 50 draws each (process/unknown): native 49.689/45.710 ms, codex 15.914/11.496 ms, claude-code 11.234/5.704 ms. The same run on `6e49d12`: native 49.876/45.254 ms, codex 16.059/11.628 ms, claude-code 11.269/5.684 ms. The benchmark verifies nonempty output, not row hashes or copied bytes.

### Q79

Read-only Stage 3 probe at `6e49d12` completed before changing lint settings. Across all targets with `bench`, 113 emitted diagnostics deduplicate to 68 primary sites: 25 `type_complexity`, 27 `too_many_arguments`, 8 `option_option`, 8 `match_wildcard_for_single_variants`. Full JSONL and site TSV: `/var/folders/pd/4n8zcp6s5k99tjwt_2jrdq4h0000gn/T/mote-q79.XDPnPi/`. Sol completed read-only triage (`375ae543-cb8b-404b-a4d8-2f266b7ff6b0`). Three locations are alternate `#[path]` spellings of launcher code, leaving 65 physical sites (24 type complexity, 25 too many arguments, 8 nested options, 8 wildcard matches). Plan cohesive owner batches, reuse existing values, preserve the three-state distinctions, and use item-only expectations for independent arguments or public boundaries. No signature changes to public APIs or broad exceptions. Required parent checks and ancestry Q78/Q57/Q69/Q72/Q73/Q74 verified. Sol high (`375ae543-cb8b-404b-a4d8-2f266b7ff6b0`) resolved 12 host sites without exceptions in `src/extensions/host.rs`, `src/extensions/host/spec.rs`, and `src/extensions/host/ui.rs`. All-target bench probe: zero host diagnostics, other sites unchanged. Fmt/diff, 112 host, 29 UI and 1 reload-cancellation test passed; one existing measurement ignored. Luna read-only host review `cf6234b5-b44a-4fa3-8ae0-9335145d1d7d` found no blockers or design doc changes; checked traversal/order, rollback, pending publication and both home installs. Sol resolved 17 terminal sites (15 replacements, two reasoned item-level expectations) across replay, geometry, picker, Markdown and view traversal. The all-target bench probe had zero frontend diagnostics and 36 unchanged physical sites outside host/frontend. Fmt/diff, 81 lib and 124 UI tests passed. Luna reviewed the frontend diff (`cf6234b5-b44a-4fa3-8ae0-9335145d1d7d`) with no blockers; verified redo guards, anchors, text boundaries, hidden validation and justified expectations. Sol resolved the session/prepare/headless/launcher/provider/CLI cohort (25 physical sites: 18 fixes and seven item-local expectations). The all-target bench probe left 11 untouched sites; fmt/diff and 227 lib, 34 binary, 53 integration tests passed, with the provider startup PTY benchmark only compiled. Luna reviewed cohort 3a (`cf6234b5-b44a-4fa3-8ae0-9335145d1d7d`) with no blockers in session history, epoch/compaction handling, MCP startup/shutdown or provider classification/redaction. Sol resolved all 11 tools/fixture sites without expectations; all-target four-rule probe had zero warnings, and 104 lib, 70 terminal-control and 30 Lua cases plus the redraw smoke run passed. Luna high (`openai-codex-2`) found no blockers in the stable cohort (`682a757f-6401-4c11-a3fe-62fe394cf82f`); confirmed explicit match arms, terminal fixture ownership and benchmark workload preserve the parent behavior. Coordinator enabled the four Stage 3 rules in `Cargo.toml` and updated `docs/design/testing.md`. Integrated offline gate `proc_3d26` passed fmt/diff/bench Clippy and full loopback-only macOS suite (2,099 passed, 7 ignored). Markdown link targets unchanged. Committed clean as `edda20f8e1622b986b96bbc947f8df5aec3cea19`; exact-head offline gate `proc_a217` passed the same checks. Opened, tracked and linked [#295](https://github.com/Prometheus1400/Mote/pull/295) atop #294. Exact published head passed required `ci` and `title` (`proc_b4c4`).

### Q80

Read-only Stage 4 all-target bench probe on `edda20f` found 258 emitted diagnostics, 162 normalized primary sites: 52 `redundant_clone`, 12 `needless_pass_by_ref_mut`, 9 `ref_option`, 89 `needless_pass_by_value`. JSONL and normalized TSV are in `/var/folders/pd/4n8zcp6s5k99tjwt_2jrdq4h0000gn/T/mote-q80.NdHyPW/`. Sol high (`openai-codex-2`, `422d0dde-5e8c-4250-aa4b-9cf82fb2dcc0`) finished read-only triage with no design blocker. Serial cohorts: extensions/context/assets (27), session/store/runtime/prepare (15), logging (6), frontend (40), providers/launcher/CLI (15), tools (21), fixtures (38). Preserve owned captures at task/thread and public trait boundaries; borrow inside workers and avoid added clones. Keep cfg-specific expectations scoped and preserve fixture spawn-before-join concurrency. Re-probe after each cohort for forwarded warnings. Confirmed the exact green Q79 parent and Q52/Q75/Q76 ancestry. Sol resolved the first 27 sites (12 clones, 4 `ref_option`, 8 by-value changes and 3 item-level expectations); bench probe left 135 unchanged physical sites. Strict Clippy/fmt/diff, 180 unit, 68 distinct agent and 15 UI tests passed loopback-only. Luna found no behavioral blocker but flagged two inaccurate `BundledSources` expectations (`a94574da-1de7-46cc-ab04-ce20c1be178a`); both wrappers now borrow the reusable sources and their local callers pass references. Scoped formatting and diff passed; the next Clippy probe covers the correction. Sol resolved the next 21 session/store/runtime/prepare/logging sites (6 clones, 3 mutable borrows, 1 `ref_option`, 11 by-value including one expectation). Strict Clippy/fmt/diff, 140 unit with 2 ignored, and 81 agent tests passed loopback-only; the probe included the earlier correction and left 114 unchanged sites. Luna found no blockers in reliable overflow, preview delivery order, queue borrowing, append locking or logging drain. Sol resolved all 40 frontend sites (10 clones, 8 mutable borrow, 18 by-value changes, 3 `ref_option` changes and 1 exact-map-key expectation); probe left 74 unchanged sites. Strict Clippy/fmt/diff, 371 frontend unit, 511 UI (5 ignored) and 10 plugin-session tests passed loopback-only. Luna found no frontend blocker; a compiler check confirmed `BTreeMap<Option<SessionId>, _>::remove` cannot borrow an `Option<&SessionId>`, so the exact-key expectation stands. Sol resolved providers/launcher/CLI (15 sites: 7 clones, 5 ownership fixes, 3 item expectations for named error adapters); probe left 59 unchanged sites. Strict Clippy/fmt/diff and 301 focused loopback-only tests passed. Luna found no providers/launcher/CLI blocker; cumulative replacement, stable call IDs/name validation, and diagnostics remain intact. Sol resolved the 21 tools sites (15 by-value, 5 clones, 1 Unix-only expectation); probe left 38 unchanged fixture sites. Strict Clippy/fmt/diff, 159 unit, 24 agent, 11 UI passed loopback-only. Luna found no tools blocker (synchronous QuickJS borrowing, owned child inputs, shell UTF-8 and platform kill behavior preserved). Sol resolved the final 38 fixture sites (26 by-value, 12 clones; no expectations); all four rules with warnings denied passed with and without `bench`. Mac loopback full suite 2,099 passed/7 ignored, plus 9 JSONL plugin tests passed. Luna cleared the fixture review, confirming payload ownership, no lock or borrow across held waits, and unchanged page-token checks. Coordinator enabled the four rules in `Cargo.toml`, documented the policy, validated local links in the edited paragraph and started integrated verification (`proc_906e`, patch `33a8d92532956a91954e925e927d3d6030cd7f68`). Bench/non-bench strict Clippy, fmt and diff passed. Full run had 1 failure: `plugins/ask/tests/ask.lua:371: the keys act on the options: want nil`, got `"default"`, scripted attempt unused. Focused comparison (`proc_9b5d`) passed 15/15 on Q80 and 15/15 on exact Q79. Luna found no changed view-replacement or action-routing logic on the failing path; precise cause not established. Full macOS loopback rerun on the identical patch (`proc_daa1`) passed 2,099/7 ignored. Verified exact binary patch on commit `a3afe9c94e8d9c7ee64a85394cc58ab31819b748`; [#296](https://github.com/Prometheus1400/Mote/pull/296) opened on #295, tracked and linked to stack #174. Title passed; Linux Rust 1.101.0 Clippy failed on four `redundant_clone` sites (spec file name, completion aliases, wrapped row background, and one provider fixture). Linux tests passed. Luna (`openai-codex`, `338e66b0-2eb6-4ea5-b06a-81e5890b87b2`) resolved the four sites; strict all-target bench Clippy on local nightly, fmt, diff and three focused tests passed. Exact Linux Rust 1.101.0 was not installed locally. Coordinator amended and pushed `fa8ca5648e0d2816c3beeb55de3f6e3f960556da`; Title passed on `fa8ca56`; Rust workflow 53292083666 found one more `redundant_clone` at `src/launcher/runtime.rs:175` in the bench and agent builds. The newly created watch receiver moves directly into the single-flight entry; sender and waiter behavior unchanged. Local strict bench Clippy, fmt, diff and 2 loopback launcher integration tests passed (`proc_1c8f`). Amended and pushed exact head `3c8419e1d7d1e2d8cb95973e2a34f254ff77e0de`; Rust workflow 53293137973 found one more `redundant_clone` at `tests/tool_presentation.rs:182`; the status mapping now consumes the fixture's unused local. Strict bench Clippy, fmt, diff and 35 tool presentation tests passed locally (`proc_04ed`). Amended and pushed `aff482d8724ff29347ec42fce757a5db0d951bdf`; Exact head passed required `ci` (Rust run 53294150371) and `title` (run 53294150280), watcher `proc_16c1`. Q81 read-only probe (`proc_d027`) with temporary `future-size-threshold = 32768` emitted 13 `unnecessary_wraps`, 9 `unused_async`, and 1 `large_futures` diagnostic; re-probe on repaired head (`proc_7a81`) confirmed 23 emissions, 15 distinct sites (9 `unnecessary_wraps`, 5 `unused_async`, 1 `large_futures` at 48,984 bytes). Evidence in `/var/folders/pd/4n8zcp6s5k99tjwt_2jrdq4h0000gn/T/mote-q81-final.dwEGfP/`. Sol (`openai-codex`, `e4a622e6-9b7e-4d7d-98a1-ca6615269159`) completed read-only triage: no exceptions proposed. `within` retains separate terminal/timeout storage (24,432 B and 24,544 B); use direct timeout at the one large call and measure the enclosing future before and after (`-Zprint-type-sizes`, baseline 49,168 B). Keep cancellation timing (launcher key work stays inside its pending future; tmux fixture still panics only on poll) and distinguish streaming continuation from terminal results.

### Q68

Luna high (`openai-codex`) extracted status parsing and formatting to a private child, keeping hook execution, failure handling, live state and the existing exports in the UI bridge. Compared moved functions to the parent after normalizing visibility and module paths. Added coverage for both field forms; existing tests cover hook fallback and narrow grapheme-safe clipping. UI unit (9), program status (13), UI hooks (14), diff, fmt, bench-enabled Clippy and full macOS offline suite (2,096 passed, 7 ignored) passed. Published [#292](https://github.com/Prometheus1400/Mote/pull/292) at `709d9da3ae3b54de2161429e67423ecaeaa1da0d` on #291, linked to stack #174, and confirmed required `ci` and `title` on the exact head. Q47 and Q51 are in the ancestry. Task [#217](https://github.com/Prometheus1400/Mote/issues/217), M8b.

### Q67

Sol medium preflight defined child and cached target coordinates as wrapped content rows before gaps. The manager applies the current gap once and the UI bridge translates terminal coordinates. Luna high (`openai-codex`) extracted the unchanged traversal into a private tree layout module. The manager still owns placement, cache, tracker, focus and action routing. Tests cover leading blanks, wrapped pointers, cap-hidden selection, cache reuse after gap/reorder, stale targets after cap changes and nonzero terminal origin. View unit (26), view layout (19), full-loop pointer test (1), diff, fmt, bench-enabled Clippy and full macOS offline suite (2,095 passed, 7 ignored) passed. Published [#291](https://github.com/Prometheus1400/Mote/pull/291) at `3786da6e3c69ceaf45dd021a67cc205a27001e4b` on #290, linked to stack #174, and confirmed required `ci` and `title` on the exact head. Task [#217](https://github.com/Prometheus1400/Mote/issues/217), M8a.

### Q65

Luna high (`openai-codex`) extracted the edit-script algorithm to a private child, keeping the public function path, record pairing, clipping and styles. All 198 extracted lines match the parent exactly. Tool presentation integration passed before and after (35), with repeated lines, empty edits and bounded windows covered; focused unit (14), diff, fmt, bench-enabled Clippy and full macOS offline suite (2,094 passed, 7 ignored) passed. Published [#290](https://github.com/Prometheus1400/Mote/pull/290) at `348efe9896eb668c5e65b399c2b581f4f40cdc32` on #289, linked to stack #174, and confirmed required `ci` and `title` on the exact head. Q49 is in the ancestry. Task [#217](https://github.com/Prometheus1400/Mote/issues/217), M7a.

### Q64

Luna high implemented private composer wrapping, caret placement and viewport geometry. Paint, motion, row reporting and recall use their own projections; draft mutation, undo and input routing are unchanged. Reviewed wide glyph wraps, combining graphemes, full-row newline caret and motion bounds, recall and menu clipping. After two review rounds, Sol found no remaining behavior mismatch. Focused composer unit (34), appearance (14) and editing (21) passed; final macOS diff, fmt, bench-enabled Clippy and full offline suite (2,094 passed, 7 ignored) passed. Published [#289](https://github.com/Prometheus1400/Mote/pull/289) at `2a839efd285f28323dcfdda532d0f9cac31123ee` atop #288, linked to stack #174 and confirmed required `ci` and `title` on the exact head. Task [#217](https://github.com/Prometheus1400/Mote/issues/217), M6.

### Q45

Luna high implemented Q45 after a Sol preflight: bound view rows and targets (including wrapped rows), tool summary and detail conversion, and model picker styling. Hidden validation, tool precedence and totals, pointer semantics, and picker selection stay intact; Lua-to-JSON allocation is out of scope. Sol regression review found two wrapper cap-boundary bugs, both fixed and re-reviewed with no blockers. Final diff passed fmt, diff, bench-enabled Clippy, and the full macOS offline suite (2,093 passed, 7 ignored). Published [#288](https://github.com/Prometheus1400/Mote/pull/288) at `0a98b27693b7485cbadc24a6aa8934e22d677457` on #286, linked it to stack #174, and confirmed required `ci` and `title` on the exact head. Task [#287](https://github.com/Prometheus1400/Mote/issues/287), F8 and F1.

### Q47

Luna high implemented on `audit/q47`, parent `67f385c`, task [#215](https://github.com/Prometheus1400/Mote/issues/215) finding F7. Shared styled-span measurement and clipping preserve joined graphemes and alignment, with no ellipsis. Exact head `b8f737d` passed diff, fmt, bench-enabled Clippy, frontend UI (8), styled (15), program status (13) and full macOS offline suite (2,082 passed, 7 ignored). Before/after Rex captures at 56 columns with a synthetic status hook and no model show the partial and complete joined emoji respectively. Opened and tracked [#286](https://github.com/Prometheus1400/Mote/pull/286) on #284, attached both captures and linked the PR to stack #174. Required CI and title passed on the exact head.

### Q75

Read-only map for 40 test moves: 27 unit cases into `extensions::host::tests::{loading,looks,timers,storage}`, 13 integration cases into `extensions_storage::{selection,persistence,compaction}`. Nested modules keep shared fixtures private and preserve the `extensions_storage::` filter and its single `agent` registration. Exact map and per-binary comparison script: `/var/folders/pd/4n8zcp6s5k99tjwt_2jrdq4h0000gn/T/mote-q75.mgDzXZ/`. Parent inventory on `beacbc9` passed with all 40 source names present once in the expected binaries (2,098 listed tests total). Q71 is already in its ancestry. Luna high implemented the test moves on `audit/q75`; tracking issue [#283](https://github.com/Prometheus1400/Mote/issues/283). Reviewed test bodies and fixture placement. Exact committed head `67f385c` passed diff, fmt, Clippy, host (112), storage integration (39), suite layout (5), and the full offline suite (2,080 passed, 7 ignored). Per-binary inventory has 2,098 entries, equal to the parent after all 40 mapped relocations. Opened [#284](https://github.com/Prometheus1400/Mote/pull/284) on #282 and linked it to stack #174; required CI and title passed on the exact head. Combined checkpoint review found no blockers.

### Q59

Sol implementation on `audit/q59`, parent `6cb49cd`. Baseline passed (`background_work`: 14, host: 112). A private registry owns the existing process lock, launch and insertion, callback lookup, exit removal and retirement drain. Both `mote.process.spawn` and `mote.session.start` use it. Host setup, generation checks and weak callback invocation stay in place. First compile caught the shared registry's `sessions.rs` caller (`E0432`, `E0599`); migrated that caller and added the `plugin_sessions::` focused check. Task issue [#281](https://github.com/Prometheus1400/Mote/issues/281). Luna review found no blockers. Focused checks passed (`background_work`: 14, `plugin_sessions`: 10, host: 112), as did the full offline suite (2,080 passed, 7 ignored), all-target Clippy, fmt and diff. Committed as `beacbc9`; focused and shared checks passed again on that head. Published as [#282](https://github.com/Prometheus1400/Mote/pull/282) and linked to stack #174. Required GitHub CI and title passed on `beacbc9`.

### Q58

Luna high, parent `e5b5b3d`, head `6cb49cd`. Extracted the contiguous owner-free UI text, span and row bindings into a private installer in `src/extensions/host/ui.rs`. Review confirmed registration order, callback ownership and binding bodies were preserved. Worker checks passed: host (112), writing guide (1), full offline suite (2,080 passed, 7 ignored), all-target Clippy, fmt and diff. Coordinator reran focused and shared checks successfully on `6cb49cd`. Published as [#280](https://github.com/Prometheus1400/Mote/pull/280) and linked to stack #174. Required GitHub CI and title passed on `6cb49cd`.

### Q57

Worker: `q57_implementation` (Luna high), parent `c5e2651`, head `e5b5b3d`. Extracted plugin expansion, imports, options and dependency ordering; VM setup and rollback stay in the host. Independent review found no behavior or API changes. Host (112), extension storage (39), full offline suite, all-target Clippy, fmt and diff checks passed. The missing-dependency diagnostic test reran on the commit. Published as [#279](https://github.com/Prometheus1400/Mote/pull/279) and linked to stack #174. Required GitHub CI and title passed.

### Q56

Worker: `q56_implementation` (Luna high), parent `5ba82af`. Clean start. Separate Lua loader, caller origin and relative cache. Preserve VM/setup order and searcher contract. Committed as `c5e2651`. Independent review clear. Added embedded tail-case coverage for relative origin and cache identity. Full offline suite (2,080 passed), all-target Clippy, fmt and diff checks passed, including the loader test rerun on commit. Published as [#278](https://github.com/Prometheus1400/Mote/pull/278) after checkpoint 16 and Q74 CI. Linked to stack #174. Required GitHub CI and title passed.

### Q74

Worker: `q74_implementation` (Luna high), parent `2cf49f1`. Clean start. Extract QuickJS binding installation only. Driver owns resolver map, cancellation and teardown. Committed as `5ba82af`. Independent review found no behavior changes. Local Code Mode (31) and nested tools (21), full suite, all-target Clippy, fmt and diff passed. Retained tool alias teardown test reran on commit. Published as [#277](https://github.com/Prometheus1400/Mote/pull/277), linked to stack #174. Required GitHub CI and title passed.

### Q69

Worker: `q69_implementation` (Luna high), parent `2db11a5`. Clean start. Move only the session-port adapter; keep side-effect ordering and private ownership. Committed as `2cf49f1`. Adapter bodies are identical aside from the trait import. Full offline suite, all-target Clippy, fmt and diff passed, plus focused headless (4), launch (9) and JSON sessions (15); launch reran on commit. Published as [#276](https://github.com/Prometheus1400/Mote/pull/276), linked to stack #174. GitHub CI pending.

### Q72

Worker: `q72_implementation` (Luna high), parent `5eed46f`. Clean start. Move wire DTOs and projection into a private child, keeping all root exports and output unchanged. Committed as `2db11a5`. Independent review confirmed a mechanical move and minimal visibility. Full offline suite, targeted contracts (31), tail wire (1), JSON sessions (15), Clippy, fmt and diff passed. Tail wire reran on commit. Published as [#274](https://github.com/Prometheus1400/Mote/pull/274), linked to stack #174. GitHub CI pending.

### Q53

Worker: `q53_implementation` (Luna high), parent `967fcdf`. Clean starting tree. Scope: canonical status/scope labels with Serde round trips, preserving policy and child summaries. Committed as `5eed46f`. Independent review clear after making the child status selection exhaustive. Full offline suite (2,080 passed, 7 ignored), offline all-target Clippy, fmt and diff checks passed. Focused Serde equality reran on commit. Published as [#272](https://github.com/Prometheus1400/Mote/pull/272), linked to stack #174. GitHub CI pending.

### Q41

Worker: `q41_implementation` (Luna high). Parent: `31d48b4`. Clean tree. Scope: use the existing Fault category for Lua and share the unchanged short fault label on Fault. Committed as `967fcdf`. Luna review found unchanged labels, prefixes and code handling. Full offline suite (2,079 passed, 7 ignored), fmt, diff and all-target Clippy passed. Core label tests reran on the commit. Published as [#271](https://github.com/Prometheus1400/Mote/pull/271), linked to stack #174. GitHub CI pending.

### Q63

Coordinator on `audit/q63` from clean parent `5d45f23`, with Luna high independent review. Scope: private theme selection state and preview/cancel/confirm results, plus rollback and resize fixtures. The loop still applies palette and schedules replay, input, editor and EOF. Published as [#270](https://github.com/Prometheus1400/Mote/pull/270), linked to stack #174. GitHub CI pending. Luna review found no behavioral changes. Full offline suite (2,075 passed, 7 ignored), Clippy, fmt, diff and committed loop tests passed on `31d48b4`. Added rollback on save failure, confirmed change vs preview, and cancel after resize. Existing external editor tests passed; a theme picker blocks opening the editor, so no overlapping picker/editor fixture was added.

### Q62

Worker: `q62_implementation` (Luna high). Parent: `7684ccf`. Clean tree at start. Scope: private UI hook loading helper, with event selection, cleanup and callback scheduling retained in the loop. Publication waits for Q61 CI. Independent Luna review found no behavioral changes. Implementer hit a usage limit after leaving the patch; coordinator switched Styles to derived Default after the Clippy finding and passed the full offline suite (2,073), all-target Clippy, fmt and diff checks. Committed as `5d45f23`, published as [#269](https://github.com/Prometheus1400/Mote/pull/269), linked to stack #174. GitHub CI pending.

### Q61

Worker: `q61_implementation` (Luna high). Parent: `bc02cc6`. Clean tree at start. Scope: shared completion reset and coverage for edits, selection, and late replies. The terminal awaits the completion call inline. Publication waits for Q60 CI. Published as [#268](https://github.com/Prometheus1400/Mote/pull/268), stack #174, head `7684ccf`; GitHub CI pending. Core (103) and composer UI (21) passed, as did full offline suite (2,073 passed), offline all-target Clippy, fmt and diff checks. Both late completion tests reran on the commit.

### Q44

Worker: `q44_implementation` (Luna high). Parent: `fae7d25`. Clean starting tree. Scope: typed history/live record origin and phase in `src/frontend/core.rs` and `src/frontend/ui.rs`. Published as [#260](https://github.com/Prometheus1400/Mote/pull/260) above Q36 and linked to stack #174. Independent Luna review found no regressions. Added buffered ownership and phase projection tests. Focused and full offline checks passed before commit; committed-head suite passed with 2,062 passed and 7 ignored.

### Q36

Worker: `q36_implementation` (Luna high). Parent: `d52ee7d`. Clean starting tree. Scope: snapshot and completion ownership in `src/frontend/core.rs` and focused coverage. Q30 is the queue prerequisite. Published as [#259](https://github.com/Prometheus1400/Mote/pull/259) above Q52 and linked to stack #174. GitHub CI pending. Full offline suite: 2,060 passed, 7 ignored; fmt, offline all-target Clippy and whitespace passed. Coordinator reran 94 core tests on the commit. The independent reviewer raised overlapping completion replies; the sole production caller awaits autocomplete inline and applies its response before accepting another effect, so two pending port calls cannot occur. Revisit correlation if completion scheduling changes.

### Q49

Worker: `q49_implementation` (Luna high). Parent: `8e63912`. Clean starting tree. Scope: host parser, frontend tool presentation, reply event arguments, and focused coverage. Independent Luna high review found no blockers. Local checks passed: fmt, whitespace, offline all-target Clippy, 48 focused UI tests, focused reply event test and 2,057 full-suite tests (7 ignored). Coordinator reran the six display tests on commit `2465119` (all passed).

Luna high (`q49_inventory`) mapped the host parser, frontend conversion and existing UI tests. Use a five-variant `DisplayKind` parsed at Lua registration. Convert it exhaustively to frontend `ToolKind`. Keep name inference, role selection and partial argument handling in their current paths. Run `tool_display::`, `tool_presentation::` and `tool_describe::` in the UI suite once Q49 is assigned.

### Q52

Worker: `q52_implementation` (Luna high). Parent: `2465119`. Clean starting tree. Scope: `src/tools/files.rs`. Q43 is the queue prerequisite and passed CI. Published as [#257](https://github.com/Prometheus1400/Mote/pull/257) above Q49 and linked to stack #174. GitHub CI pending. Independent Luna review found no behavioral regressions; public order and schema expectations were made independent of the enum. Final local tests: 2,058 passed and 7 ignored, fmt and offline all-target Clippy passed, coordinator reran all 36 file unit tests successfully on the commit.

Luna high (`q52_inventory`) located the native dispatcher, which currently sends every recognized name left after handling read, write and shell to edit. Use one closed operation type for names, schemas and explicit handler selection. Keep shell execution async in `run_ctx`. Verify definitions still agree with dispatch and that an unknown name with edit-shaped arguments cannot change an existing file.

### Q48

Worker: `q48_implementation` (Luna high). Parent: `99f464e`. Clean starting tree. Published as [#261](https://github.com/Prometheus1400/Mote/pull/261), stack #174. Coordinator reconciled Luna’s patch with the live checkout after inconsistent filesystem reads, converted replay to NoticeLevel directly and updated remaining binary and test callers. Final independent review clear. Offline full suite: 2,063 passed and 7 ignored, including notices, replay and host checks. Offline all-target Clippy and fmt/whitespace passed. GitHub CI pending.

Luna high mapped Lua notify, the host queue, status and hook projection, persisted payload, and replay. Move the existing `NoticeLevel` into `contracts.rs`, parse the three exact lowercase names at Lua entry, and pass typed values through host and UI. Use one spelling function for saved and hook payloads. Decode saved notices at the replay boundary, retaining the existing muted/Info display for missing, malformed or unknown source values. Test invalid Lua levels, native warnings and reopened history.

### Q51 and Q55 preparation

Q51 worker: `q51_implementation` (Luna high), parent `ebbb8c1`. Clean starting tree. Published as [#263](https://github.com/Prometheus1400/Mote/pull/263), linked to stack #174. Independent review clear. Full offline suite and Clippy passed, with final 14 UI-hook tests repeated on `33d5d42`. GitHub CI pending.

Q55 worker: `q55_implementation` (Luna high), parent `33d5d42`. Clean starting tree. Scope: provider command classification and precedence. Published as [#264](https://github.com/Prometheus1400/Mote/pull/264), linked to stack #174. Independent review clear. Full offline suite and Clippy passed, and coordinator reran four provider-command tests on `5de53b2`. GitHub CI pending.

Luna high mapped both scopes. Q51 should keep a closed set for fixed UI hooks and derive registration and lookup names from it. Keep custom tool detail keys and raw view areas open. Consolidate footer status spellings while leaving default layout order independent. Q55 should parse provider commands to one type for routing and execution. Preserve registry-first plugin overrides and the different behavior for empty and nonempty `/model` arguments.

### Q60

Published as [#267](https://github.com/Prometheus1400/Mote/pull/267), stack #174, parent `5de53b2`. CI pending. Added private retained notice owner, updated shell and rewind for shared ordering and anchoring, and added coverage for a session switch with pending notices. Core unit check passed (100), and full offline suite (2,070 passed, 7 ignored), offline all-target Clippy, formatting, and committed-head notices/replay UI suites passed on `bc02cc6`. Independent Luna review found an existing gap: an ordinary notice can be trimmed before its synchronous draw under a burst of protected saves. The refactor preserves that path. Follow-up [#266](https://github.com/Prometheus1400/Mote/issues/266).

Group retained records, byte accounting, save order and undrawn IDs under one notice owner. Keep the order allocator shared with replay streams so same-position notices and interrupted output keep their current ordering. Keep terminal effects, rendering and the shared replay truncation indicator with the core. Preserve save and draw order, session filtering, and the fallback after save failure. Inspect removal paths together so the byte count follows the records.

### Upcoming preparation

- Q63: Luna mapped preview, cancel and confirm. Group selection snapshots and preference save/rollback. Keep renderer and bridge updates, host reload, input selection, editor suspension, EOF and reflow scheduling in the outer loop. Existing theme and resize tests cover the normal transition order.
- Q41: `Fault::category()` already owns the wire names. Reuse it in Lua, and move the existing short label formatter out of frontend rendering while retaining caller prefixes and provider redaction.
- Q72: Move the wire DTO family and conversion functions into a private child module with explicit reexports at the existing `contracts` paths. Keep model/replay helpers owned by contracts.
- Q69: Move only the headless session-port forwarding impl. Help synthesis and pure CLI parsing are separable future cuts. Keep auth with launcher runtime because it shares shutdown, epochs and cancellation.
- Q74: Extract only installation of the QuickJS globals and tool bindings. Keep settlement, resolver map lifetime, cancellation, joining and teardown in the existing driver.
- Q53: Share exhaustive borrowed labels for `Status` and `ToolScope` across reporting surfaces. Compare them against Serde spellings. Keep narrower child summary behavior and scope policy checks independent.

## PR checklist

Each ID opens its implementation brief. The model shown is the planned assignment. Record any change of owner and why in the active record. Check a box only after verifying a merge or recording a reviewed decision to close the item without a change. An open PR stays unchecked even after it passes CI. Update its status and link its PR as work advances. The order follows the [19 checkpoints](rust-audit-implementation-plan.md#review-checkpoints).

### 1. JSON delivery

- [ ] **[Q07](rust-audit-implementation-plan.md#q07)** · 2.1 · Sonnet · Close the JSON writer on early exit · awaiting merge · [#172](https://github.com/Prometheus1400/Mote/pull/172)
- [ ] **[Q08](rust-audit-implementation-plan.md#q08)** · 2.1 · Sonnet · Report failed JSON delivery · awaiting merge · [#173](https://github.com/Prometheus1400/Mote/pull/173)

### 2. Guidance and early CI

- [ ] **[Q01](rust-audit-implementation-plan.md#q01)** · Policy · Guided Haiku · Set Rust review and lint exception rules · awaiting merge · [#175](https://github.com/Prometheus1400/Mote/pull/175)
- [ ] **[Q02](rust-audit-implementation-plan.md#q02)** · Stage 1 · Haiku · Enable the seven clean Clippy rules · awaiting merge · [#176](https://github.com/Prometheus1400/Mote/pull/176)
- [ ] **[Q82](rust-audit-implementation-plan.md#q82)** · Size pilot · Guided Haiku · Report growth of Rust modules and functions · awaiting merge · [#180](https://github.com/Prometheus1400/Mote/pull/180)

### 3. Offline fixtures and benchmark

- [ ] **[Q03](rust-audit-implementation-plan.md#q03)** · 1.1 · Guided Haiku · Isolate color and editor environment fixtures · awaiting merge · [#181](https://github.com/Prometheus1400/Mote/pull/181)
- [ ] **[Q04](rust-audit-implementation-plan.md#q04)** · 1.2 · Guided Haiku · Synchronize MCP fixtures on observed events · awaiting merge · [#182](https://github.com/Prometheus1400/Mote/pull/182)
- [ ] **[Q05](rust-audit-implementation-plan.md#q05)** · 1.2 · Guided Haiku · Shut down loopback provider fixtures · awaiting merge · [#183](https://github.com/Prometheus1400/Mote/pull/183)
- [ ] **[Q06](rust-audit-implementation-plan.md#q06)** · 1.3 · Haiku · Release redraw benchmark inputs between looks · awaiting merge · [#184](https://github.com/Prometheus1400/Mote/pull/184)

### 4. Plugin updates

- [ ] **[Q09](rust-audit-implementation-plan.md#q09)** · 2.2 · Sonnet · Preserve concurrent plugin updates · awaiting merge · [#185](https://github.com/Prometheus1400/Mote/pull/185)
- [ ] **[Q10](rust-audit-implementation-plan.md#q10)** · 2.2 · Haiku · Dispatch clean explicitly · awaiting merge · [#187](https://github.com/Prometheus1400/Mote/pull/187)

### 5. Fork and history validation

- [ ] **[Q11](rust-audit-implementation-plan.md#q11)** · 2.3 · Sonnet · Reject duplicate call IDs at fork boundaries · awaiting merge · [#189](https://github.com/Prometheus1400/Mote/pull/189)
- [ ] **[Q12](rust-audit-implementation-plan.md#q12)** · 2.3 · Haiku · Index tool call pairing · CI pending · [#190](https://github.com/Prometheus1400/Mote/pull/190)
- [ ] **[Q33](rust-audit-implementation-plan.md#q33)** · 4.3 · Haiku · Respect the prompt search record limit · awaiting merge · [#192](https://github.com/Prometheus1400/Mote/pull/192)

### 6. Dispatch and extension retirement

- [ ] **[Q15](rust-audit-implementation-plan.md#q15)** · 3.1 · Sonnet · Route progress to the dispatching turn · CI pending · [#194](https://github.com/Prometheus1400/Mote/pull/194)
- [ ] **[Q16](rust-audit-implementation-plan.md#q16)** · 3.2 · Guided Haiku · Capture generation and cancellation together · CI pending · [#196](https://github.com/Prometheus1400/Mote/pull/196)
- [ ] **[Q17](rust-audit-implementation-plan.md#q17)** · 3.2 · Sonnet · Wake extension waits on retirement · CI pending · [#197](https://github.com/Prometheus1400/Mote/pull/197)
- [ ] **[Q18](rust-audit-implementation-plan.md#q18)** · 3.2 · Sonnet · Cancel displaced picker loads · CI pending · [#198](https://github.com/Prometheus1400/Mote/pull/198)
- [ ] **[Q19](rust-audit-implementation-plan.md#q19)** · 3.2 · Haiku · Poll the existing pinned callback · CI pending · [#199](https://github.com/Prometheus1400/Mote/pull/199)
- [ ] **[Q24](rust-audit-implementation-plan.md#q24)** · 3.6 · Sonnet · Report incomplete process cleanup · CI pending · [#201](https://github.com/Prometheus1400/Mote/pull/201)
- [ ] **[Q26](rust-audit-implementation-plan.md#q26)** · 3.6 · Haiku · Apply the line limit across process reads · CI pending · [#202](https://github.com/Prometheus1400/Mote/pull/202)

### 7. Provider connections and discovery

- [ ] **[Q13](rust-audit-implementation-plan.md#q13)** · 2.4 · Guided Haiku · Validate connection settings before publication · CI pending · [#204](https://github.com/Prometheus1400/Mote/pull/204)
- [ ] **[Q27](rust-audit-implementation-plan.md#q27)** · 3.7 · Guided Haiku · Stop response reads at their byte limits · CI pending · [#205](https://github.com/Prometheus1400/Mote/pull/205)
- [ ] **[Q50](rust-audit-implementation-plan.md#q50)** · 4.17 · Haiku · Select Go protocols by variant · CI pending · [#208](https://github.com/Prometheus1400/Mote/pull/208)
- [ ] **[Q39](rust-audit-implementation-plan.md#q39)** · 4.17 · Guided Haiku · Centralize built-in connection identities · CI pending · [#209](https://github.com/Prometheus1400/Mote/pull/209)
- [ ] **[Q42](rust-audit-implementation-plan.md#q42)** · 4.8 · Sonnet · Index model choices and revocations by identity · CI pending · [#211](https://github.com/Prometheus1400/Mote/pull/211)

### 8. Terminal output and cleanup

- [ ] **[Q25](rust-audit-implementation-plan.md#q25)** · 3.6 · Guided Haiku · Reap timed-out tmux probes · CI pending · [#212](https://github.com/Prometheus1400/Mote/pull/212)
- [ ] **[Q14](rust-audit-implementation-plan.md#q14)** · 2.5 · Sonnet · Keep colliding image transfers distinct · CI pending · [#214](https://github.com/Prometheus1400/Mote/pull/214)
- [ ] **[Q46](rust-audit-implementation-plan.md#q46)** · 4.12 · Guided Haiku · Reuse decoded preview images · CI pending · [#216](https://github.com/Prometheus1400/Mote/pull/216)
- [ ] **[Q66](rust-audit-implementation-plan.md#q66)** · 5.4 · Haiku · Separate the capture sink from terminal output · CI pending · [#218](https://github.com/Prometheus1400/Mote/pull/218)

### 9. MCP login and commands

- [ ] **[Q23](rust-audit-implementation-plan.md#q23)** · 3.5 · Guided Haiku · Keep replacement sign-ins active · CI pending · [#220](https://github.com/Prometheus1400/Mote/pull/220)
- [ ] **[Q54](rust-audit-implementation-plan.md#q54)** · 4.18 · Haiku · Derive help and completion from actions · CI pending · [#222](https://github.com/Prometheus1400/Mote/pull/222)

### 10. Code Mode and cancellation

- [ ] **[Q20](rust-audit-implementation-plan.md#q20)** · 3.3 · Sonnet · Settle Code Mode waits when a child exits · CI pending · [#224](https://github.com/Prometheus1400/Mote/pull/224)
- [ ] **[Q21](rust-audit-implementation-plan.md#q21)** · 3.4 · Haiku · Move collected script output at teardown · CI pending · [#226](https://github.com/Prometheus1400/Mote/pull/226)
- [ ] **[Q22](rust-audit-implementation-plan.md#q22)** · 3.4 · Sonnet · Bound retained Code Mode output · CI pending · [#231](https://github.com/Prometheus1400/Mote/pull/231)
- [ ] **[Q28](rust-audit-implementation-plan.md#q28)** · 3.8 · Sonnet · Reuse stable cancellation waits · CI pending · [#233](https://github.com/Prometheus1400/Mote/pull/233)

### 11. Lint exceptions and locks

- [ ] **[Q77](rust-audit-implementation-plan.md#q77)** · Stage 2 · Sonnet · Require justified Rust lint exceptions · CI pending · [#227](https://github.com/Prometheus1400/Mote/pull/227)
- [ ] **[Q78](rust-audit-implementation-plan.md#q78)** · Stage 2 · Sonnet · Check temporary lock lifetimes in matches · CI pending · [#244](https://github.com/Prometheus1400/Mote/pull/244)

### 12. Session state, projections and storage

- [ ] **[Q29](rust-audit-implementation-plan.md#q29)** · 4.1 · Sonnet · Require an outcome on settled calls · CI pending · [#229](https://github.com/Prometheus1400/Mote/pull/229)
- [ ] **[Q30](rust-audit-implementation-plan.md#q30)** · 4.1 · Guided Haiku · Make held input specific to follow-ups · CI pending · [#230](https://github.com/Prometheus1400/Mote/pull/230)
- [ ] **[Q31](rust-audit-implementation-plan.md#q31)** · 4.2 · Guided Haiku · Use the accepted reply for completion · CI pending · [#235](https://github.com/Prometheus1400/Mote/pull/235)
- [ ] **[Q32](rust-audit-implementation-plan.md#q32)** · 4.3 · Sonnet · Bound retained history independently of prompt cost · CI pending · [#236](https://github.com/Prometheus1400/Mote/pull/236)
- [ ] **[Q34](rust-audit-implementation-plan.md#q34)** · 4.4 · Guided Haiku · Index child calls and completed parents · CI pending · [#238](https://github.com/Prometheus1400/Mote/pull/238)
- [ ] **[Q35](rust-audit-implementation-plan.md#q35)** · 4.5 · Sonnet · Project records directly for consumers · CI pending · [#240](https://github.com/Prometheus1400/Mote/pull/240)
- [ ] **[Q70](rust-audit-implementation-plan.md#q70)** · 5.6 · Guided Haiku · Isolate captured history reads · CI pending · [#242](https://github.com/Prometheus1400/Mote/pull/242)
- [ ] **[Q71](rust-audit-implementation-plan.md#q71)** · 5.6 · Haiku · Isolate filesystem byte storage · CI pending · [#243](https://github.com/Prometheus1400/Mote/pull/243)

### 13. Provider response handling

- [ ] **[Q37](rust-audit-implementation-plan.md#q37)** · 4.6 · Sonnet · Make stream finalization terminal · CI pending · [#246](https://github.com/Prometheus1400/Mote/pull/246)
- [ ] **[Q38](rust-audit-implementation-plan.md#q38)** · 4.6 · Haiku · Index validated names and call IDs · CI pending · [#247](https://github.com/Prometheus1400/Mote/pull/247)
- [ ] **[Q40](rust-audit-implementation-plan.md#q40)** · 4.7 · Sonnet · Encode effort routes and restored defaults · CI pending · [#249](https://github.com/Prometheus1400/Mote/pull/249)
- [ ] **[Q73](rust-audit-implementation-plan.md#q73)** · 5.7 · Guided Haiku · Separate OpenAI completion checks · CI pending · [#251](https://github.com/Prometheus1400/Mote/pull/251)

### 14. Tool lookup and dispatch

- [ ] **[Q43](rust-audit-implementation-plan.md#q43)** · 4.9 · Guided Haiku · Resolve names without duplicate registry work · awaiting merge · [#253](https://github.com/Prometheus1400/Mote/pull/253)
- [ ] **[Q49](rust-audit-implementation-plan.md#q49)** · 4.14 · Guided Haiku · Parse display kinds once · awaiting merge · [#255](https://github.com/Prometheus1400/Mote/pull/255)
- [ ] **[Q52](rust-audit-implementation-plan.md#q52)** · 4.16 · Guided Haiku · Dispatch file edits explicitly · awaiting merge · [#257](https://github.com/Prometheus1400/Mote/pull/257)

### 15. Terminal state and scheduling

- [ ] **[Q36](rust-audit-implementation-plan.md#q36)** · 4.5 · Haiku · Move owned snapshots and completion data · awaiting merge · [#259](https://github.com/Prometheus1400/Mote/pull/259)
- [ ] **[Q44](rust-audit-implementation-plan.md#q44)** · 4.10 · Guided Haiku · Keep record origin and phase typed · awaiting merge · [#260](https://github.com/Prometheus1400/Mote/pull/260)
- [ ] **[Q48](rust-audit-implementation-plan.md#q48)** · 4.14 · Guided Haiku · Carry typed notice levels through replay · awaiting merge · [#261](https://github.com/Prometheus1400/Mote/pull/261)
- [ ] **[Q51](rust-audit-implementation-plan.md#q51)** · 4.15 · Guided Haiku · Derive fixed hook and footer names from typed values · awaiting merge · [#263](https://github.com/Prometheus1400/Mote/pull/263)
- [ ] **[Q55](rust-audit-implementation-plan.md#q55)** · 4.18 · Haiku · Classify provider commands before dispatch · awaiting merge · [#264](https://github.com/Prometheus1400/Mote/pull/264)
- [ ] **[Q60](rust-audit-implementation-plan.md#q60)** · 5.3 · Sonnet · Give notice retention one owner · awaiting merge · [#267](https://github.com/Prometheus1400/Mote/pull/267)
- [ ] **[Q61](rust-audit-implementation-plan.md#q61)** · 5.3 · Guided Haiku · Centralize completion resets · awaiting merge · [#268](https://github.com/Prometheus1400/Mote/pull/268)
- [ ] **[Q62](rust-audit-implementation-plan.md#q62)** · 5.3 · Haiku · Separate hook loading from terminal scheduling · awaiting merge · [#269](https://github.com/Prometheus1400/Mote/pull/269)
- [ ] **[Q63](rust-audit-implementation-plan.md#q63)** · 5.3 · Guided Haiku · Group theme preview and rollback · awaiting merge · [#270](https://github.com/Prometheus1400/Mote/pull/270)

### 16. Contract adapters and consumers

- [ ] **[Q41](rust-audit-implementation-plan.md#q41)** · 4.7 · Guided Haiku · Share fault categories and short labels · awaiting merge · [#271](https://github.com/Prometheus1400/Mote/pull/271)
- [ ] **[Q53](rust-audit-implementation-plan.md#q53)** · 4.16 · Haiku · Share tool status and scope spellings · awaiting merge · [#272](https://github.com/Prometheus1400/Mote/pull/272)
- [ ] **[Q72](rust-audit-implementation-plan.md#q72)** · 5.6 · Guided Haiku · Isolate wire data conversions · awaiting merge · [#274](https://github.com/Prometheus1400/Mote/pull/274)
- [ ] **[Q69](rust-audit-implementation-plan.md#q69)** · 5.5 · Guided Haiku · Isolate the session port adapter · awaiting merge · [#276](https://github.com/Prometheus1400/Mote/pull/276)
- [ ] **[Q74](rust-audit-implementation-plan.md#q74)** · 5.7 · Guided Haiku · Isolate JS binding installation · awaiting merge · [#277](https://github.com/Prometheus1400/Mote/pull/277)

### 17. Lua host and its tests

- [ ] **[Q56](rust-audit-implementation-plan.md#q56)** · 5.1 · Guided Haiku · Isolate Lua module lookup and caching · awaiting merge · [#278](https://github.com/Prometheus1400/Mote/pull/278)
- [ ] **[Q57](rust-audit-implementation-plan.md#q57)** · 5.1 · Guided Haiku · Group plugin spec traversal · awaiting merge · [#279](https://github.com/Prometheus1400/Mote/pull/279)
- [ ] **[Q58](rust-audit-implementation-plan.md#q58)** · 5.1 · Haiku · Separate text bindings from UI installation · awaiting merge · [#280](https://github.com/Prometheus1400/Mote/pull/280)
- [ ] **[Q59](rust-audit-implementation-plan.md#q59)** · 5.2 · Sonnet · Narrow process registration access · awaiting merge · [#282](https://github.com/Prometheus1400/Mote/pull/282)
- [ ] **[Q75](rust-audit-implementation-plan.md#q75)** · 5.8 · Guided Haiku · Organize host and storage tests by behavior · awaiting merge · [#284](https://github.com/Prometheus1400/Mote/pull/284)

### 18. Rendering, layout and UI tests

- [ ] **[Q47](rust-audit-implementation-plan.md#q47)** · 4.12 · Haiku · Clip footer text at grapheme boundaries · awaiting merge · [#286](https://github.com/Prometheus1400/Mote/pull/286)
- [ ] **[Q45](rust-audit-implementation-plan.md#q45)** · 4.11 · Sonnet · Limit row construction to visible output · [#288](https://github.com/Prometheus1400/Mote/pull/288) · required CI/title passed
- [ ] **[Q64](rust-audit-implementation-plan.md#q64)** · 5.4 · Guided Haiku · Share geometry between motion and painting · [#289](https://github.com/Prometheus1400/Mote/pull/289) · required CI/title passed
- [ ] **[Q65](rust-audit-implementation-plan.md#q65)** · 5.4 · Haiku · Isolate edit script calculation · [#290](https://github.com/Prometheus1400/Mote/pull/290) · required CI/title passed
- [ ] **[Q67](rust-audit-implementation-plan.md#q67)** · 5.4 · Guided Haiku · Separate tree layout from focus management · [#291](https://github.com/Prometheus1400/Mote/pull/291) · required CI/title passed
- [ ] **[Q68](rust-audit-implementation-plan.md#q68)** · 5.4 · Haiku · Separate status formatting from the UI bridge · [#292](https://github.com/Prometheus1400/Mote/pull/292) · required CI/title passed
- [ ] **[Q76](rust-audit-implementation-plan.md#q76)** · 5.8 · Guided Haiku · Organize terminal tests by behavior · [#293](https://github.com/Prometheus1400/Mote/pull/293) · required CI/title passed

### 19. Remaining lint stages

- [ ] **[Q79](rust-audit-implementation-plan.md#q79)** · Stage 3 · Sonnet · Check type complexity and exhaustive choices · [#295](https://github.com/Prometheus1400/Mote/pull/295) · required CI/title passed
- [ ] **[Q80](rust-audit-implementation-plan.md#q80)** · Stage 4 · Sonnet · Check unnecessary copying and ownership transfers · [#296](https://github.com/Prometheus1400/Mote/pull/296) open · local checks passed
- [ ] **[Q81](rust-audit-implementation-plan.md#q81)** · Stage 5 · Sonnet · Check async work and return shapes · [#297](https://github.com/Prometheus1400/Mote/pull/297) open on #296 · parent `aff482d` · head `c0681bb` · Sol high (`openai-codex`, `2700fc3c-3450-4f63-b136-3102f3d1604e`) · no lint expectations; macOS arm64 awaited future 48,984 → 24,544 B, enclosing future 49,168 → 24,728 B, inner terminal future unchanged 24,432 B. Both strict Clippy modes, fmt, StyLua, diff, 47 design-doc links and 311 focused tests passed. Evidence `/var/folders/pd/4n8zcp6s5k99tjwt_2jrdq4h0000gn/T/mote-q81-after.kXRHMi/`; staged patch `d70e29d258a2fb4a15fd9c17a318d999c349e2d59a3c9b4eba7be47784cd4284` differs from worker patch only in file order. Luna review `5cd37060-564e-470f-b60a-5f6e2e1fc6ed` found no blockers in terminal-state recording, cancellation/tracing, poll-time fixture panic, or timeout/drop; full loopback-only suite `proc_f3cb` passed 2,099 tests, 7 ignored; strict bench Clippy, Rustfmt, StyLua and diff passed. Verified identical binary patch at commit `c0681bbddf678d56496672139356557247c6e4e2`, pushed, opened and tracked #297, linked stack #174. Exact head passed required `ci` (Rust run 53296173147) and `title` (run 53296173094), watcher `proc_1c98`.
- [ ] **[Q83](rust-audit-implementation-plan.md#q83)** · Stage 6 · Sonnet · Check long functions and verify the Rust profile · [#298](https://github.com/Prometheus1400/Mote/pull/298) open on #297 · parent `c0681bb` · head `4f3b39a` · exact required checks passed; awaiting merge

## Checkpoint reviews

Record the group’s starting parent when opening its first PR. After the [cumulative review](rust-audit-implementation-plan.md#checkpoint-review), replace the pending entry with the reviewed tip, evidence and any follow-up. Recheck affected groups after rewriting a lower layer.

| Group | Starting parent | Reviewed tip | Result and evidence |
| --- | --- | --- | --- |
| 1. JSON delivery | `02f7666` | `2db8c73` | Read the combined diff: the writer has one owner and closes on every exit; delivery errors reach the exit status. No duplicated state or new module dependency. Full suite on the tip 1936 passed. |
| 2. Guidance and early CI | `2db8c73` | `e6e23d9` | Guides cover stacked merges and lint exceptions; the seven rules pass clippy; the size report is advisory (`continue-on-error`). No duplicated state. |
| 3. Offline fixtures and benchmark | `e6e23d9` | `a5b43dc` | Read the combined diff: test code only, one `#[cfg(test)]` module line in `src/`. No new allow or ignore. One listener and one event channel replace detached threads and four notification paths. The `Endpoint` drop test still polls, bounded, to see its request arrive. Tip: 1944 passed, also with `NO_COLOR=1`. |
| 4. Plugin updates | `a5b43dc` | `6792148` | Read the combined diff: one guard owns the lockfile from read to write; `clean` is reached only by name. `src/main.rs` still pre-checks plugin words against `ACTIONS` before `Action::parse` does (existing, noted below). Tip 1948 passed. |
| 5. Fork and history validation | `dd98ebd` | `046484c` | Read the combined diff: a shared ID bars forks before any store write, and the prompt scan stops at 10,000. Three places still pair calls with results over different inputs (`CallTracker`, `check_call_pairs`, `recover_tail`); each now takes one result per call. No new allow or ignore. Tip 1960 passed. |
| 6. Dispatch and extension retirement | `046484c` | `229fcc9` | Read the combined diff: a dispatch owns its reporter and the router stores none; production code that needs both a generation and its token reads them together. Session-event listeners have no tools service, so Q15 changes nothing for them. `HostServices.report` covers callbacks outside a tool call, where there is no `ToolContext`. No new allow or ignore. Tip 1976 passed, 7 ignored. |
| 7. Provider connections and discovery | `229fcc9` | `4e059b6` | Read the group's diff: a connection registers all or nothing; Go protocol fallback keeps its order; the two body limits stay separate policies; canonical ids and the sign-out rule each have one owner. Left as found: connection-to-provider `match`es repeat in `launcher.rs` and `launcher/runtime.rs`. No new allow or ignore. Tip 1991 passed, 7 ignored. |
| 8. Terminal output and cleanup | `4e059b6` | `8610217` | Read the group's diff: a stalled tmux probe is killed and reaped; an image number never moves to another picture; reused pixels give the same PNG, so the same number. The capture sink moved unchanged. No new allow or ignore. Tip 1998 passed, 7 ignored. |
| 9. MCP login and commands | `8610217` | `0cb630f` | Read both diffs: a sign-in removes only the entry with its own number; help, usage, completion and parsing read one list. No new allow or ignore. Tip 2006 passed, 7 ignored. |
| 10. Code Mode and cancellation | `3d18691` | `1cb95cd` | Four commits, not contiguous (Q77, Q29, Q30 lie between Q21 and Q22). Budget agreed before Q22. Read together: the taken output still has a default, an aborted call's reply is sent into a closed channel harmlessly, and `drain` keeps its abort path. No new allow, expect or ignore. Q28 covers all the loop families and one more (remote delivery). 2027 passed on the tip. |
| 11. Lint exceptions and locks | `a016ae1` | `d758078` | Q77 and Q78, not contiguous. Negative examples fail for both lint sets (disposable crates). Each narrowed guard was reviewed: no new lock across an await, no lost wakeup. A reasoned inner `#![allow]` still passes; none is in the tree. 2045 passed. |
| 12. Session state, projections and storage | `9115390` | `398c973` | Eight commits, with Q22 and Q28 between Q30 and Q31. Activity and queue wire shapes pinned at Q30 and unchanged; projection fixtures captured before the history and storage moves and still equal. The model rule is stated in both `Message::for_model` and `project`, held together by a test. New costs: history past 16 MiB of a turn is reread each step. No new allow, expect or ignore. 2045 passed on the tip. |
| 13. Provider response handling | `d758078` | `6a99685` | Terminal stream behaviour checked at Q37 (one delivery path per client). Error order held: precedence tests from Q38 and a line-by-line comparison of the Q73 move. Effort results unchanged over 6,528 cases. No new module dependency, clone or allow. 2051 passed on the tip. Noted, unchanged: the static catalog reads effort support from the built-in table even when an endpoint shares a provider name. |
| 14. Tool lookup and dispatch | `6a99685` | `d52ee7d` | Read the combined changes and tracked each result end to end. Ordered lookup keeps precedence, display hints retain names and reply summaries, and native routing preserves ordered definitions and async shell. Full local suite: 2,058 passed. Tip CI and title passed. |
| 15. Terminal state and scheduling | `d52ee7d` | `31d48b4` | Reviewed committed range with Luna. Record origin and phase projection, notice persistence and replay, provider dispatch, completion reset and hook/theme scheduling compose without a new regression. Known native notice gap tracked in #266. Tip full offline suite: 2,075 passed, 7 ignored. GitHub CI and title passed. |
| 16. Contract adapters and consumers | `31d48b4` | `5ba82af` | Luna and coordinator inspected the committed range. Fault/status labels, audience projections and public paths, adapter delegation, and QuickJS capture/teardown compose without a new regression. Full offline suite and focused checks passed on the tip; required GitHub CI and title passed. |
| 17. Lua host and its tests | `5ba82af` | `67f385c` | Sol medium and coordinator reviewed the combined range. Loading priority and errors, option/dependency order, setup rollback, UI binding order, and both process owners’ cancellation and retirement behavior compose without regression. Exact per-binary inventory matches after 40 test paths moved. Full offline suite: 2,080 passed, 7 ignored. Required GitHub CI and title passed. |
| 18. Rendering, layout and UI tests | `67f385c` | `6e49d12` | Sol review passed with the Q45 span-budget correction [#294](https://github.com/Prometheus1400/Mote/pull/294); required checks passed. Q76 matched all 2,114 inventory entries after 132 moves; redraw workload rerun before and after correction. |
| 19. Remaining lint stages | — | — | Pending |

## PR records

### Q43

| Field | Evidence |
| --- | --- |
| Disposition | awaiting merge · [#253](https://github.com/Prometheus1400/Mote/pull/253), linked to stack #174. |
| Base and head | `6a99685` → `8e63912` |
| Scope | Inherited edits in `src/extensions.rs`, `src/tools.rs`, `src/tools/mcp.rs`, moved onto `audit/q43` at the same parent. |
| Review | Codex Sol coordinator and `gpt-6-luna` high reviewer (`q43_review`). Added the unshadowed MCP collision case identified in review. Existing replacement order, scope and discovery are preserved. |
| Local checks | Whitespace, fmt and all-target offline Clippy passed. Focused `--lib tools::`: 183 passed. Full offline suite on head: 2,055 passed, 7 ignored. GitHub CI, title, benchmarks and docs passed on the PR. |


When advancing, move the previous entry from **Current work** here under its queue ID. Copy the same fields into a fresh current entry for the next ID, clearing the previous results. Record the actual model, guided design if applicable, worker session and exact handoff status (`READY FOR REVIEW` or `BLOCKED` on delegated work). Keep one record per started ID. Include the latest reviewed and tested SHAs, evidence links, unresolved decisions and eventual merge SHA or reviewed rationale. Reuse the same entry if work reopens. Keep long logs in the PR or CI run.

### Q07

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet 5.6 · high · implemented by the coordinator |
| Decision and allowed files | `Writer` owns the writer thread and closes the outbox on drop, `Server` owns it, `Server::finish` drains. A failed `settled()` after a stop now drains before returning. A closed outbox takes no more lines. Files: `src/remote.rs`, `tests/json_session.rs`. |
| Worker or reviewer session | Haiku 5.5 read-only review: no missed exit path; found the outbox stayed open after a writer failure and a wrong field comment |
| Scope | Task 2.1 · [R3](comprehensive-rust-audit.md#r3-close-the-json-outbox-when-the-server-future-exits-early) · server exit and outbox closure. Leave delivery status to Q08. |
| Base and head | `02f7666` → `97a4434` on `audit/q07` |
| Baseline | On the parent, `a_dropped_run_ends_its_writer` and `a_stop_that_cannot_attach_still_ends_the_writer` both fail (writer thread never ends, 10 s timeout); the other 9 `json_session` tests pass. |
| Implementation and changed paths | `src/remote.rs` · `tests/json_session.rs` |
| Implementer checks | Uncommitted tree: `git diff --check`, `cargo fmt --check`, clippy `-D warnings` clean; `cargo test --locked --offline` 1931 passed, 0 failed, 7 ignored; `json_session::` 12, `--lib remote::` 6. `NO_COLOR` unset. |
| Independent review | Both findings repaired; the writer-failure test failed before the repair. The blocked-output test passes on the parent by design (guards `LAST_WORDS`). |
| Sonnet verification | Committed `97a4434`: whitespace, fmt, clippy `-D warnings`, `cargo test --locked --offline` 1932 passed, 0 failed, 7 ignored. |
| Issue, PR and CI | [#171](https://github.com/Prometheus1400/Mote/issues/171) · [#172](https://github.com/Prometheus1400/Mote/pull/172) · CI pending on `97a4434` |
| Disposition | Open, awaiting CI then merge authorization. |
| Open question or next experiment | None. |

### Q08

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet 5.6 · high · implemented by the coordinator |
| Decision and allowed files | `ServeError` (`Session`, `Output`, `Events`). Broken pipe counts as lost output (the design doc already says exit 1 when nobody reads). Order: session/turn failure, then lost output; a stopped run stays "stopped". A write failure does not interrupt the turn (unchanged; `reader_gone` still does for a closed pipe). Files: `src/remote.rs`, `src/main.rs`, `tests/json_session.rs`, two docs. |
| Worker or reviewer session | Haiku 5.5 read-only review: no path where lost output succeeds; found the precedence test never proved the write failed, and a misplaced comment. Both repaired. |
| Scope | Task 2.1 · R1 |
| Base and head | `97a4434` → `2db8c73` on `audit/q08` |
| Baseline | By reading: parent ignores writer results and maps `JoinError` to `Ok`. The new tests cannot compile on the parent (`ServeError` is new). |
| Implementer checks | Committed `2db8c73`: whitespace, fmt, clippy `-D warnings`, `cargo test --locked --offline` 1936 passed, 0 failed, 7 ignored. |
| Issue, PR and CI | [#171](https://github.com/Prometheus1400/Mote/issues/171) · [#173](https://github.com/Prometheus1400/Mote/pull/173) · CI pending |
| Disposition | Open. Noted, not changed: a writer panic leaves the outbox open until the run ends; a panicked pump is reported only at the end of a request run (as before). |

### Q01

| Field | Evidence |
| --- | --- |
| Assignment and risk | Guided Haiku · medium. Wording settled by Sonnet. |
| Base and head | `2db8c73` → `4ba87c2` on `audit/q01` |
| Review | Worker noted `gh stack merge` does not prompt without a terminal; added "never run it before Kaleb approves". |
| Checks | `git diff --check`, `.github/check_docs.py` (196 files). Documentation only. |
| PR | [#175](https://github.com/Prometheus1400/Mote/pull/175) · CI pending |
| Disposition | Open |

### Q02

| Field | Evidence |
| --- | --- |
| Assignment and risk | Haiku · low |
| Worker | Returned `BLOCKED` on `unimplemented`: nine calls in the Q08 test fake. Coordinator replaced them with `unreachable!` and enabled the seventh rule. |
| Base and head | `4ba87c2` → `12f0f1a` |
| Checks | fmt, clippy `-D warnings`, 1936 passed, 0 failed, 7 ignored. `dbg!` and `todo!` shown to fail in a scratch copy. |
| PR | [#176](https://github.com/Prometheus1400/Mote/pull/176) · CI pending |
| Disposition | Open |

### Q82

| Field | Evidence |
| --- | --- |
| Assignment and risk | Guided Haiku · medium |
| Review | Coordinator found functions from deleted files counted as new; fixed with a test that failed first. |
| Base and head | `12f0f1a` → `e6e23d9` |
| Checks | 33 script tests; matches audit line counts within 1. Known limit: `#[cfg(test)]` on a struct field can over-count. Rust tests not run (no Rust change). |
| PR | [#180](https://github.com/Prometheus1400/Mote/pull/180) · CI pending |
| Disposition | Open |

### Q03

| Field | Evidence |
| --- | --- |
| Assignment and risk | Guided Haiku · medium; one follow-up on the same worker session |
| Review | Extended to every fixture with the same two causes. Coordinator kept the `plugin_install` remote under `/tmp` (Mote rejects other URL path characters). |
| Base and head | `e6e23d9` → `70a766b` |
| Checks | Plain and `NO_COLOR=1`: 1936 passed, 7 ignored. Apostrophe+space `TMPDIR`: 1934 passed, 2 failed (image plugin Lua fixtures; a gid test tied to the temporary directory's group). Noted on #177. |
| PR | [#181](https://github.com/Prometheus1400/Mote/pull/181) · CI pending |
| Disposition | Open |

### Q04

| Field | Evidence |
| --- | --- |
| Assignment and risk | Guided Haiku · medium |
| Worker | Returned `BLOCKED`: `cancelled()` became dead code. Coordinator removed it and folded the gate and release notifications into the same watch channel. |
| Base and head | `70a766b` → `a0cc5ac` |
| Checks | fmt, clippy `-D warnings`, 1941 passed, 7 ignored; `nested_tools`+mcp 25 passed five times. |
| PR | [#182](https://github.com/Prometheus1400/Mote/pull/182) · CI pending |
| Disposition | Open |

### Q05

| Field | Evidence |
| --- | --- |
| Assignment and risk | Guided Haiku · medium |
| Review | Coordinator replaced the reap helper with `retain`, dropped the duplicate `origin` string and the new `dead_code` allows, and replaced a `Deref` wrapper with a returned pair. |
| Base and head | `a0cc5ac` → `f7fa5a6` |
| Checks | fmt, clippy `-D warnings`, 1944 passed, 7 ignored. |
| PR | [#183](https://github.com/Prometheus1400/Mote/pull/183) · CI pending |
| Disposition | Open |

### Q06

| Field | Evidence |
| --- | --- |
| Assignment and risk | Haiku · low |
| Base and head | `f7fa5a6` → `a5b43dc` |
| Checks | fmt, clippy `-D warnings`, 1944 passed, 7 ignored; benchmark run. Row hashes equal on parent and change for all six cases. |
| Baseline | Median of 50 redraws, debug, M3: native 49.4/45.2 ms, codex 15.6/11.2 ms, claude-code 11.0/5.5 ms (`process`/unknown); rows 69/69, 129/129, 69/59. |
| PR | [#184](https://github.com/Prometheus1400/Mote/pull/184) · CI pending |
| Disposition | Open |

### Q09

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high; fresh Haiku read-only review |
| Review | No blocking defect. Fixed: a URL with host `.mote-lock` could collide with the guard file. Accepted: separate data folders sharing one lockfile are not covered. |
| Decision | `tempfile` moved to runtime dependencies for exclusive staging. |
| Base and head | `a5b43dc` → `4ddfdcd` |
| Checks | fmt, clippy `-D warnings`, 1946 passed, 7 ignored on macOS. New test lost an entry on the parent. |
| PR | [#185](https://github.com/Prometheus1400/Mote/pull/185) · CI pending |
| Disposition | Open |

### Q10

| Field | Evidence |
| --- | --- |
| Assignment and risk | Haiku · low |
| Review | Coordinator split the enum into `Action::{List, Run(Operation)}`, removing an `unreachable!` arm and a second usage error. |
| Base and head | `4ddfdcd` → `6792148` |
| Checks | fmt, clippy `-D warnings`, 1948 passed, 7 ignored. |
| PR | [#187](https://github.com/Prometheus1400/Mote/pull/187) · CI pending |
| Disposition | Open |

### Q11

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high; fresh Haiku read-only review |
| Decision | Calls counted by ID; a shared ID bars every later fork; context boundaries recover once each call has a result. |
| Review | Two defects from counting, both fixed with a failing test first: rewind mislabelled answered prompts, recovery paired by ID. `src/session.rs` added to the allowed files for the second. Not fixed: `ForkEntry::from_record_json` skips a stored call without an `id` (existing, malformed storage only). |
| Base and head | `6792148` → `de56cc4` |
| Checks | fmt, clippy `-D warnings`, 1953 passed, 7 ignored. |
| PR | [#189](https://github.com/Prometheus1400/Mote/pull/189) · CI pending |
| Disposition | Open |

### Q12

| Field | Evidence |
| --- | --- |
| Assignment and risk | Haiku · medium |
| Review | Coordinator dropped the worker's `open` count, which duplicated the map. |
| Base and head | `de56cc4` → `115c44e` |
| Checks | fmt, clippy `-D warnings`, 1958 passed, 7 ignored. Five diagnostic-order tests pass before and after. |
| PR | [#190](https://github.com/Prometheus1400/Mote/pull/190) · CI pending |
| Disposition | Open |

### Q33

| Field | Evidence |
| --- | --- |
| Assignment and risk | Haiku · low |
| Base and head | `115c44e` → `046484c` |
| Checks | fmt, clippy `-D warnings`, 1960 passed, 7 ignored. Both new tests fail on the parent. |
| PR | [#192](https://github.com/Prometheus1400/Mote/pull/192) · CI pending |
| Disposition | Open |

### Q15

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high · reviewed by a fresh read-only Haiku |
| Base and head | Parent `046484c`, head `6a2b4df`, [#194](https://github.com/Prometheus1400/Mote/pull/194), issue #193 |
| Failing on parent | `nested_calls_are_reported_to_the_turn_that_dispatched_them`: the script's second child is lost |
| Checks | macOS: fmt, clippy, 1962 passed, 7 ignored, `check_docs.py` |
| Review | No code defect. Fixed: a doc sentence about event listeners; restored the released-inner test in a new form |
| Behaviour change | A command or timer calling a tool during a turn no longer lists it under that turn |

### Q16

| Field | Evidence |
| --- | --- |
| Assignment and risk | Guided Haiku · high · diff reviewed and checks rerun by Sonnet |
| Base and head | Parent `6a2b4df`, head `bf7756f`, [#196](https://github.com/Prometheus1400/Mote/pull/196), issue #195 |
| Checks | macOS: fmt, clippy, 1963 passed, 7 ignored |
| Beyond the finding | Two program spawns took the new generation's token after checking the old generation, so the reload never stopped them. Fixed; no deterministic test possible |
| Review of generation handling | Done: admission checks unchanged, single reads kept |

### Q17

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high · reviewed by a fresh read-only Haiku (READY) |
| Base and head | Parent `bf7756f`, head `c85245b`, [#197](https://github.com/Prometheus1400/Mote/pull/197), issue #195 |
| Failing on parent | `retirement_ends_the_wait_for_a_change`, `a_retired_wait_is_told_as_over` |
| Checks | macOS: fmt, clippy, 1965 passed, 7 ignored |
| Left alone | A wait first asked for after its host retired does not return `false`; the cancelled call ends it |

### Q18

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high · reviewed by a fresh read-only Haiku (one racy test, fixed) |
| Base and head | Parent `c85245b`, head `2547f59`, [#198](https://github.com/Prometheus1400/Mote/pull/198), issue #195 |
| Failing on parent | Both new `plugin_picker::` tests; they also fail with the abort removed |
| Checks | macOS: fmt, stylua, clippy, 1967 passed, 7 ignored, `check_docs.py` |
| Decision | A `rows` function is cancelled with its list, not left to finish. Documented in `types/mote.lua` and the frontend design doc |

### Q19

| Field | Evidence |
| --- | --- |
| Assignment and risk | Haiku · low · diff reviewed and checks rerun by Sonnet |
| Base and head | Parent `2547f59`, head `6b8c38c`, [#199](https://github.com/Prometheus1400/Mote/pull/199) |
| Checks | macOS: fmt, clippy, 1967 passed, 7 ignored |

### Q24

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high · reviewed by a fresh read-only Haiku (READY) |
| Base and head | Parent `6b8c38c`, head `30678ae`, [#201](https://github.com/Prometheus1400/Mote/pull/201), issue #200 |
| Checks | macOS: fmt, clippy, 1968 passed, 7 ignored, `check_docs.py` |
| Not covered | The log line has no test. Older gaps outside this change: other Unix never searches; a macOS or Linux process list that is cut short or unreadable still counts as finished |

### Q26

| Field | Evidence |
| --- | --- |
| Assignment and risk | Haiku · medium · diff reviewed, tightened and checks rerun by Sonnet |
| Base and head | Parent `30678ae`, head `229fcc9`, [#202](https://github.com/Prometheus1400/Mote/pull/202), issue #200 |
| Failing on parent | Five of eight `extensions::process::` tests |
| Checks | macOS: fmt, clippy, 1976 passed, 7 ignored, `check_docs.py` |
| Behaviour change | Lines over 16 KiB now reach `on_lines` in pieces, as the limit already documented |

### Q13

| Field | Evidence |
| --- | --- |
| Assignment and risk | Guided Haiku · medium · diff reviewed and checks rerun by Sonnet |
| Base and head | Parent `229fcc9`, head `c811fa5`, [#204](https://github.com/Prometheus1400/Mote/pull/204), issue #203 |
| Failing on parent | `rejected_connection_config_registers_nothing` |
| Checks | macOS: fmt, clippy, 1977 passed, 7 ignored |

### Q27

| Field | Evidence |
| --- | --- |
| Assignment and risk | Guided Haiku · high · diff reviewed and checks rerun by Sonnet |
| Base and head | Parent `c811fa5`, head `6e22f86`, [#205](https://github.com/Prometheus1400/Mote/pull/205), issue #206 |
| Failing on parent | `error_body_read_stops_once_the_prefix_is_full` timed out. The model list tests use the new reader, so have no parent run |
| Checks | macOS: fmt, clippy, 1983 passed, 7 ignored |
| Behaviour change | A read error after 64 KiB of an error body is no longer seen; the HTTP status stands. A test-only `FixtureResponse::HeldAfter` was added to the fixture transport |

### Q50

| Field | Evidence |
| --- | --- |
| Assignment and risk | Haiku · low · diff reviewed and checks rerun by Sonnet |
| Base and head | Parent `6e22f86`, head `cf70fdb`, [#208](https://github.com/Prometheus1400/Mote/pull/208), issue #207 |
| Failing on parent | None expected: refactor. The new table test passed before and after |
| Checks | macOS: fmt, clippy, 1984 passed, 7 ignored |

### Q05 repair: a dropped listener could hang the suite

| Field | Evidence |
| --- | --- |
| Found | An `agent` run sat for an hour in `session_launch::continue_opens_the_last_used_session_of_the_directory`. A sample showed `Listener::drop` joining an accept loop still in `accept()` |
| Cause | The drop woke the loop with its own connection and ignored failure. A standalone copy reproduced the hang with `connect` failing on `Can't assign requested address`. The real run discarded its error, so that it was the same one is inferred |
| Fix | The loop polls. Commit `f43ddd8` on `audit/q05` (#183), test code only. `gh stack rebase` applied cleanly; every branch above differs from its old head only in `tests/support/listener.rs`. SHAs in this file are the new ones |
| Checks | macOS: fmt, clippy, full suite at `audit/q05` (1944 passed, 7 ignored) and at `audit/q39` (1988 passed, 7 ignored). The middle branches were not rerun locally |
| Still unexplained | `program_terminal::long_output_is_in_the_scrollback_once_after_a_resize_and_a_reload` failed once on the Q42 tree at line 187 and passed afterwards. Its message was not captured |
| From now on | Run test commands under a time limit that kills the process group (`bounded.py` in the session scratchpad) |

### Q39

| Field | Evidence |
| --- | --- |
| Assignment and risk | Guided Haiku · medium · diff reviewed, one loose test replaced and checks rerun by Sonnet |
| Base and head | Parent `cf70fdb`, head `2f6aacc`, [#209](https://github.com/Prometheus1400/Mote/pull/209), issue #207 |
| Behaviour | Unchanged. The three input boundaries stay separate |
| Checks | macOS: fmt, clippy, 1988 passed, 7 ignored, after the rebase |

### Q42

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high · read-only Haiku review found no behaviour difference and two test gaps, both closed |
| Base and head | Parent `2f6aacc`, head `4e059b6`, [#211](https://github.com/Prometheus1400/Mote/pull/211), issue #210 |
| Tests | Sign-out rule unit test; the model list and per-account task cancellation tests pass before and after. Cancelling every task fails the latter |
| Checks | macOS: fmt, clippy, 1991 passed, 7 ignored |
| Noted, not fixed | From the review, unchanged by Q42: a sign-out that lands between a ChatGPT route's revocation check and its task being stored leaves that task running until close. The route itself is still refused |

### Q25

| Field | Evidence |
| --- | --- |
| Assignment and risk | Guided Haiku · medium · diff reviewed and checks rerun by Sonnet |
| Base and head | Parent `4e059b6`, head `fb9abbc`, [#212](https://github.com/Prometheus1400/Mote/pull/212), issue #200 |
| Tests | Trimmed output, missing program, stalled probe killed and reaped |
| Checks | macOS: fmt, clippy, 1994 passed, 7 ignored |

### Q14

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high · read-only Haiku review found no correctness problem; its writer test gap was closed |
| Base and head | Parent `fb9abbc`, head `7d53768`, [#214](https://github.com/Prometheus1400/Mote/pull/214), issue #213 |
| Tests | Injected collisions in the registry and through the writer; no real SHA-256 prefix collision was produced |
| Checks | macOS: fmt, clippy, 1996 passed, 7 ignored, `check_docs.py` |

### Q46

| Field | Evidence |
| --- | --- |
| Assignment and risk | Guided Haiku · medium · diff reviewed, simplified and checks rerun by Sonnet |
| Base and head | Parent `7d53768`, head `fbdf633`, [#216](https://github.com/Prometheus1400/Mote/pull/216), issue #215 (4.12, with Q47) |
| Checks | macOS: fmt, clippy, 1998 passed, 7 ignored |
| Not measured | The time or memory saved |

### Q66

| Field | Evidence |
| --- | --- |
| Assignment and risk | Haiku · medium · move verified line for line and checks rerun by Sonnet |
| Base and head | Parent `fbdf633`, head `8610217`, [#218](https://github.com/Prometheus1400/Mote/pull/218), issue #217 (5.4, with Q64, Q65, Q67, Q68) |
| Checks | macOS: fmt, clippy, 1998 passed, 7 ignored |

### Q23

| Field | Evidence |
| --- | --- |
| Assignment and risk | Guided Haiku · high · diff reviewed, test setup tidied and checks rerun by Sonnet |
| Base and head | Parent `8610217`, head `48e2724`, [#220](https://github.com/Prometheus1400/Mote/pull/220), issue #219 |
| Failing on parent | `an_earlier_sign_in_finishing_keeps_a_later_one_waiting` |
| Checks | macOS: fmt, clippy, 2003 passed, 7 ignored |
| Not tried | A real sign-in |

### Q54

| Field | Evidence |
| --- | --- |
| Assignment and risk | Haiku · low · diff reviewed and checks rerun by Sonnet |
| Base and head | Parent `48e2724`, head `0cb630f`, [#222](https://github.com/Prometheus1400/Mote/pull/222), issue #221 (4.18, with Q55) |
| Checks | macOS: fmt, clippy, 2006 passed, 7 ignored |

### Q20

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high · fresh read-only Haiku review |
| Base and head | Parent `0cb630f`, head `3d18691`, [#224](https://github.com/Prometheus1400/Mote/pull/224), issue #223 |
| Failing on parent | `a_call_whose_task_dies_resolves_as_unresolved` (20 s bound) |
| Review | No defect in the reply guard. A crashed call has no `Settled` report of its own; the saved parent already records it `unresolved` (existing session test). One test passed without the fix and was renamed to say so. |
| Checks | macOS: fmt, clippy, 2008 passed, 7 ignored |

### Q21

| Field | Evidence |
| --- | --- |
| Assignment and risk | Haiku · low · diff reviewed and checks rerun by Sonnet |
| Base and head | Parent `3d18691`, head `25f162a`, [#226](https://github.com/Prometheus1400/Mote/pull/226), issue #225 (3.4, with Q22) |
| Checks | macOS: fmt, clippy, 2008 passed, 7 ignored |

### Q77

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high · fresh read-only Haiku review |
| Base and head | Parent `25f162a`, head `a016ae1`, [#227](https://github.com/Prometheus1400/Mote/pull/227) |
| Lint probe | Out-of-tree crate: bare and reasonless `allow`, reasonless and stale `expect`, uncommented `unsafe` all fail. A reasoned inner `#![allow]` still passes; none left. |
| Removed | `Runtime::launch_key` (test-only) and its one passthrough assertion |
| Review | Its two predicted CI failures were wrong (clippy and fmt had passed). Fixed a misplaced doc comment. |
| Checks | macOS: fmt, clippy, 2008 passed, 7 ignored. Linux only in CI. |

### Q29

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high · fresh read-only Haiku review: PASS |
| Base and head | Parent `a016ae1`, head `9115390`, [#229](https://github.com/Prometheus1400/Mote/pull/229), issue #228 (4.1, with Q30) |
| Wire | Three call states pinned byte for byte; passed on the old type |
| Checks | macOS: fmt, clippy, 2009 passed, 7 ignored |

### Q30

| Field | Evidence |
| --- | --- |
| Assignment and risk | Guided Haiku · high · worker stopped on a full disk; Sonnet added two tests, updated test constructors and ran all checks |
| Base and head | Parent `9115390`, head `0ff42a8`, [#230](https://github.com/Prometheus1400/Mote/pull/230), closes #228 |
| Wire | Steering, held and unheld follow-up pinned byte for byte; passed on the old type |
| Contract review | Activity (Q29) and queue (Q30) read together: each state now carries only what it can have; both wire shapes unchanged |
| Checks | macOS: fmt, clippy, 2011 passed, 7 ignored |

### Q22

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high |
| Base and head | Parent `0ff42a8`, head `e116127`, [#231](https://github.com/Prometheus1400/Mote/pull/231), closes #225 |
| Behaviour | 128 KiB, first and last 64 KiB; success stays success; `shell`'s buffer moved to `src/tools/head_tail.rs` and shared |
| Regression | Four limit tests failed before; the at-the-limit one passed |
| Review | Read-only Haiku: PASS, two low notes, both fixed before publishing |
| Checks | macOS: fmt, clippy, docs check, 2019 passed, 7 ignored |

### Q28

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high |
| Base and head | Parent `e116127`, head `765e2e2`, [#233](https://github.com/Prometheus1400/Mote/pull/233), closes #232 |
| Scope | Eight loops: the seven named by the audit and `remote::client::deliver`, found in review. Per-call waits in `agent_loop.rs` and sign-in waits in `launcher/runtime.rs` left |
| Regression | Waiter counts grew with passes before (53 for 51 chunks); now constant |
| Review | Read-only Haiku: no behaviour defect; priority test too weak and one loop missed, both fixed. Its suggested test fix was backwards (more chunks makes it weaker); the test now repeats 64 times and was shown to fail without `biased` |
| Checks | macOS: fmt, clippy, 2027 passed, 7 ignored |

### Q31

| Field | Evidence |
| --- | --- |
| Assignment and risk | Guided Haiku · medium |
| Base and head | Parent `765e2e2`, head `852f2c2`, [#235](https://github.com/Prometheus1400/Mote/pull/235), closes #234 |
| Regression | Three tests failed before: accepted calls, accepted text, non-reply record |
| Checks | Rerun by Sonnet on macOS: fmt, clippy, 2032 passed, 7 ignored |

### Q32

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high |
| Base and head | Parent `852f2c2`, head `a3e09ca`, [#236](https://github.com/Prometheus1400/Mote/pull/236), closes #191 (S11 was #192) |
| Behaviour | 16 MiB of retained bytes in place of 2,000,000 estimated tokens; no eviction, as before; `live_view` is `accepted_view` |
| Callers | Every `accepted_view` caller takes a new view where it needs newer records; none relied on growth |
| Review | Read-only Haiku: three low findings (recharged duplicate, `ResolvedEffort` not destructured, partial coverage test), all fixed with a failing test for the first |
| Checks | macOS: fmt, clippy, 2035 passed, 7 ignored. No memory benchmark |

### Q34

| Field | Evidence |
| --- | --- |
| Assignment and risk | Guided Haiku · medium |
| Base and head | Parent `a3e09ca`, head `d1549a1`, [#238](https://github.com/Prometheus1400/Mote/pull/238), closes #237 |
| Contract | One `descendants` function: first-report order, cycles as before. Late reports closed only after acceptance |
| Gap | Closure after a rejected save is unobservable; not tested |
| Checks | Rerun by Sonnet on macOS: fmt, clippy, 2041 passed, 7 ignored |

### Q35

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high |
| Base and head | Parent `d1549a1`, head `9abdcd0`, [#240](https://github.com/Prometheus1400/Mote/pull/240), part of #239 (F4 is Q36) |
| Field matrix | Store: everything. Model: no thinking, no child records, `!` run as a user message. Client: no provider replay. Stated once in `project` and in the PR |
| Fixtures | Exact JSON for six entry kinds and four serializations, captured on the old code, unchanged |
| Review | Read-only Haiku: PASS; filled the optional fields in the agreement test |
| Checks | macOS: fmt, clippy, 2043 passed, 7 ignored. No allocation benchmark |

### Q70

| Field | Evidence |
| --- | --- |
| Assignment and risk | Guided Haiku · high |
| Base and head | Parent `9abdcd0`, head `f2982d3`, [#242](https://github.com/Prometheus1400/Mote/pull/242), part of #241 |
| Interface | `session/history.rs`: `AcceptedHistory`, `HistorySource::view`, private `BoundView` |
| Note | A compiler crash (rustc ICE) left two report files during the worker's run; the worker deleted them. Reruns passed |
| Checks | Rerun by Sonnet on macOS: fmt, clippy, 2044 passed, 7 ignored |

### Q71

| Field | Evidence |
| --- | --- |
| Assignment and risk | Haiku · medium |
| Base and head | Parent `f2982d3`, head `398c973`, [#243](https://github.com/Prometheus1400/Mote/pull/243), part of #241 (Q72 remains) |
| Move | Verbatim into `store/file.rs`; public paths re-exported; 22 tests before, the same plus one after |
| Checks | Rerun by Sonnet on macOS: fmt, clippy, 2045 passed, 7 ignored. Non-Unix branches not compiled |
| Unverified | A fork failing after `create_exclusive` (`bundled/store/jsonl.lua`, `fork_session`) may leave a partial child file. Read, not run; outside this audit |

### Q78

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high |
| Base and head | Parent `398c973`, head `d758078`, [#244](https://github.com/Prometheus1400/Mote/pull/244) |
| Sites | 17; two nested one lock in another (`mote.queue`, event stamp) |
| Gap | No contention test; the lint holds the shape |
| Review | Read-only Haiku: PASS |
| Checks | macOS: fmt, clippy, all tests |

### Q37

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high |
| Base and head | Parent `d758078`, head `f48fa8a`, [#246](https://github.com/Prometheus1400/Mote/pull/246), part of #245 (task 4.6; Q38 remains) |
| Change | `finish` returns `Result`; `SessionUpdate` stays for `push`; one `early_eof()` |
| Review | Read-only Haiku: PASS |
| Checks | macOS: fmt, clippy, all tests (1210 lib) |

### Q38

| Field | Evidence |
| --- | --- |
| Assignment and risk | Haiku · low |
| Base and head | Parent `f48fa8a`, head `7f89547`, [#247](https://github.com/Prometheus1400/Mote/pull/247), closes #245 |
| Change | Borrowed sets for tool names and call IDs in four places; error precedence pinned by three tests run on the old code |
| Flake | The worker's first full run failed once in `plugins/ask/tests/ask.lua:371` (terminal cursor); passed on rerun and in the verification run. Cause not investigated |
| Checks | macOS: fmt, clippy, all tests (1213 lib) |

### Q40

| Field | Evidence |
| --- | --- |
| Assignment and risk | Sonnet · high |
| Base and head | Parent `7f89547`, head `4cc7f3d`, [#249](https://github.com/Prometheus1400/Mote/pull/249), part of #248 (task 4.7; Q41 remains) |
| Change | `EffortRoute` is an enum; `ResolveMode` removed; `resolve_restored` and `Prepare::resolve_effort` are infallible |
| Behaviour | A temporary dump of support and both resolutions over all routes, models and choices: 6,528 identical lines before and after |
| Review | Read-only Haiku: PASS |
| Checks | macOS: fmt, clippy, all tests (1213 lib) |

### Q73

| Field | Evidence |
| --- | --- |
| Assignment and risk | Guided Haiku · medium |
| Base and head | Parent `4cc7f3d`, head `6a99685`, [#251](https://github.com/Prometheus1400/Mote/pull/251), part of #250 (task 5.7; Q74 remains) |
| Change | `check_fragments` and `check_calls` borrow; one unreachable loop deleted by Sonnet (output position with a different item id is always caught by the fragment's own item-id check) |
| Tests | One added for a renamed call, run on the old code |
| Checks | Line comparison and full rerun by Sonnet on macOS: fmt, clippy, all tests (1214 lib) |

## Decisions and exceptions

- **Flaky Q28 test (2026-12-31).** CI failed on #235: `many_deliveries_wait_for_retirement_once` counted no waiter when every unbiased `select!` took the notification first. Fixed on `audit/q28` with paused test time (`765e2e2`); `q31`, `q32` and `q34` restacked and force-pushed with a lease. The fixed test fails every time on the old loop and passed 300 runs.

- **Disk full (2026-12-31).** The Q30 worker stopped on ENOSPC; the user freed the space. The audit worktree's build cache had reportedly reached 61 GB. Check free space at each checkpoint and `cargo clean` this worktree when it grows large.

- **Checkpoint order changed for Q22 (2026-12-31).** Q22 has no approved budget, so the stack goes on above Q21 with group 11. Q28 builds on Q22 and Q78 on Q28, so both wait too. Checkpoint 10 is not complete.

- **Q22 output budget: answered 2026-12-31.** The user said "probably a bit bigger" than the recommended 64 KiB. Chosen: 128 KiB for printed output and return value together, keeping the first and last 64 KiB with `[truncated N bytes]` between, and the call still succeeds. The user did not name the number.

Record only decisions that affect later work, changes to the planned order and unresolved blockers. Include the date, affected IDs, reason, evidence and next action. Remove resolved blockers from the resume section.

- 2026-12-31 · Q03 · Not fixed: `plugins/image/tests/image.lua` assumes a plain work path, and `file_keeps_its_group_when_the_directory_gives_new_files_another` depends on the temporary directory's group. Both fail only under an unusual `TMPDIR`. Next action: a small follow-up outside this stack if Kaleb wants it.
- 2026-12-31 · Q10 · `src/main.rs` (`run_plugins`) checks the plugin word and count against `ACTIONS` before `plugins::command` parses them again. It only decides usage text. Outside Q10's files; fold into the parser if a later brief touches command-line parsing.
- 2026-12-31 · Q05 · Its idle-fixture test probed a freed port, which another test can reuse; it failed once in a full run. Fixed on `audit/q05` with a second commit (`f43ddd8`) that checks the handler is dropped; `audit/q06`–`audit/q10` were rebased and force-pushed with a lease.
