# Make Mote’s results trustworthy and its Rust easier to change

**Draft implementation plan · 2026-12-31 · Audit `1b6cb09` · Execution baseline `02f7666` · 1 of 42 tasks verified**

A user should be able to interrupt a turn, reopen it, and tell which work ran, which results were saved and which remain unknown. A maintainer should be able to find the code that makes each decision and change it without coordinating several copies of the same state.

Start where Mote can lose an update, report success incorrectly or leave work running. Prove the failure, fix it at the component that owns the decision, and give the compiler or a regression test a way to catch a recurrence. Then reduce the cost of long sessions and separate responsibilities that still obscure those guarantees.

The [audit](comprehensive-rust-audit.md) supplies evidence and alternatives. The [coverage ledger](rust-audit-coverage.md) records what was inspected. The [42 tasks](#task-checklist) cover all 64 findings and 14 structural recommendations. The [Clippy and guidance work](#prevent-regressions-throughout-delivery) runs alongside the tasks. The 388 lines flagged in the lint trial overlap with the audit and each other.

**[Resume from the progress file](rust-audit-progress.md#resume-here)** · [Coordinator](#sonnet-and-haiku) · [Worker prompt](#worker-prompt) · [PR briefs](#implementation-briefs) · [One rolling stack](#how-to-start) · [19 review checkpoints](#review-checkpoints) · [Branch procedure](#branch-and-review-procedure) · [Merging](#merging-and-continuing) · [PR queue](#pr-queue) · [Acceptance checks](#task-checklist) · [Policy rollout](#prevent-regressions-throughout-delivery)

| Planned work | PRs | Queue IDs |
| --- | ---: | --- |
| Fixtures and benchmark | 4 | Q03–Q06 |
| Results and stored state | 8 | Q07–Q14 |
| Async work and limits | 14 | Q15–Q28 |
| Types, ownership and performance | 27 | Q29–Q55 |
| Module and test organization | 21 | Q56–Q76 |
| Guidance, lint stages and size reporting | 9 | Q01–Q02, Q77–Q83 |
| **Total new PRs** | **83** | **Q01–Q83** |

## Delivery milestones

| Milestone | Outcome | When to start | Exit evidence |
| --- | --- | --- | --- |
| 1. Reliable tests | The same fixtures work across environments and release their resources. | Stabilize fixtures at checkpoint 3. | Controlled environment runs, event-driven waits and bounded teardown. |
| 2. Trustworthy results | A failed operation cannot masquerade as a successful write, fork or update. | Start with remote output. Follow with plugin updates and fork validation after the fixtures. | Failure injection and reopen tests show what the caller and store observe. |
| 3. Owned work | Every admitted task has a completion path. Every untrusted stream has an explicit stopping rule. | Start by subsystem as its fixtures are ready. | Forced interleavings, retirement and exact-limit tests pass. |
| 4. Explicit state and bounded cost | Types express valid transitions. Work scales with active data. | Stabilize each affected behavior first. | Contract fixtures agree and work counters show the intended bound. |
| 5. Smaller owners | A reader can locate the owner of each invariant without following unrelated implementation. | Once the affected behavior has tests, extract independent modules incrementally. | Public paths, behavior and test discovery remain intact. |

The [checkpoint order](#review-checkpoints) interleaves milestones. A task can span multiple PRs. Give each task one owner when claimed. Keep independently reversible fixes, mechanical moves and policy changes in separate PRs. Read the [architecture](../design/architecture.md) and the relevant design and directory guidance before implementation.

## How to start

**Start every session with [rust-audit-progress.md](rust-audit-progress.md#resume-here).** Follow the [coordinator procedure](#coordinator-state) before editing, delegating or changing branches. The progress file lives in the planning worktree so it survives branch switches, rebases and replacement of the implementation worktree.

**Use one rolling GitHub stack in one implementation worktree.** Give each of the [83 proposed PRs](#pr-queue) its own branch. Start with [JSON delivery](#first-task-to-ship) on `audit/q07`, then build Q08 on Q07. Keep the main checkout on `main` and this research worktree for planning. Task 4.13 already shipped in [#168](https://github.com/Prometheus1400/Mote/pull/168).

### Sonnet and Haiku

**Sonnet 5.6 coordinates the stack. The implementer must run the tests and fix regressions before handoff.** Each [PR brief](#implementation-briefs) assigns one of three roles. Assignments reflect the scope and risk of each change. Model performance has yet to be measured.

| Assignment | PRs | Who writes and tests the change |
| --- | ---: | --- |
| Haiku | 21 | A fresh Haiku 5.5 worker follows the brief for a local change with a settled contract. |
| Guided Haiku | 35 | Sonnet first records the interface, state transitions or test design named in the brief. Haiku implements and tests within that decision. |
| Sonnet | 27 | Sonnet implements and tests the change directly. This includes cross-component lifetimes, persistence rules and lint changes that require judgment across the crate. |

Only one agent writes at a time. Sonnet owns Git operations, stack order, publication, CI follow-up and the progress file. Keep the worktree on the assigned branch until the worker has stopped. If using [Mote subagents](../../plugins/subagents/README.md#choose-its-model), select the intended Haiku model explicitly, verify the actual connection and model and wait for the final worker report. If unavailable, record the blocker and confirm any change of model with Kaleb.

### One PR at a time

1. **Prepare.** Resume from the [progress file](rust-audit-progress.md#resume-here). Check the queue prerequisites against the current ancestry, relocate the symbols on the actual parent and choose the smallest reproduction. Record the branch, parent SHA, worktree status, concrete file list and decision needed for guided work. Identify any new test files, registration, docs and direct callers before authorizing writes.
2. **Assign.** For a Haiku PR start a fresh worker with the filled [worker prompt](#worker-prompt). Include the relevant evidence and acceptance tests inline. The research files live in another worktree. The worker should need only the current assignment and the implementation checkout. For a Sonnet PR use the same implementation and verification requirements directly.
3. **Implement and test.** The implementer owns the baseline, regression tests, focused checks and [shared checks](#shared-checks). Fix failures introduced by the change and rerun affected checks on the final diff. If a failure predates the patch, provide a matching baseline or ask Sonnet to reproduce on the parent. Record the failure even if a later run passes. Use the [escalation procedure](#when-work-stalls) if any required result is missing.
4. **Review independently.** After the writer stops, Sonnet reads the full diff, including new files, and follows the [review checklist](#review-checklist). Independently rerun the critical test or documentation check. For a Sonnet implementation, request a fresh read-only Haiku review of the diff and tests for missed cases, then verify the report. Responsibility stays with Sonnet.
5. **Publish and follow through.** Sonnet stages only the reviewed files, inspects the staged diff, commits and verifies the resulting head. Rerun focused and shared checks on the committed change before publishing. Follow the [branch procedure](#branch-and-review-procedure). Wait for `ci` and `title` on that exact head. Return code or test failures from CI to the assigned implementer with logs and a reproduction. Sonnet handles PR metadata and infrastructure failures. Review and recheck the repair before pushing. A passing head can support the next layer while awaiting merge authorization.

### Worker prompt

Sonnet fills every field from the brief, current checkout and task. Give the worker the exact commands, including the shared checks. An example of a bounded first delegation is [Q01](#q01), after Sonnet supplies the approved policy wording. [Q06](#q06) is a small Rust change with a measurable baseline.

```text
Implement {queue ID and objective} in {absolute worktree}, on {branch} at {parent SHA}.
Report to Sonnet. You own implementation, regression coverage and passing local checks.
Read applicable AGENTS.md files from the worktree root down and the relevant design guidance.
Verify the checkout before editing. Stop if it differs from the assignment.

Evidence and current symbols — {finding, source locations and observed behavior}
Allowed edits — {exact files and any approved new files}
Decision and limits — {agreed design, invariants, exclusions and escalation condition}
Acceptance — {observable behavior, adverse cases and required comparisons}
Checks — {baseline, focused commands, full applicable checks and environment}

Use scripted fixtures only. Prove the bug first where possible or record the baseline.
Run all focused and shared checks yourself. For Rust changes this includes formatting,
Clippy with warnings denied and the full offline test suite. Check that the intended tests
actually ran. Fix failures caused by your changes and repeat the checks on the final diff.
Never weaken assertions, skip checks or silence lints to pass CI. Preserve unrelated work.
Leave changes unstaged. Do not commit, switch branches, push, publish, update progress
or start another worker. Stop writing before returning your report.

Return READY FOR REVIEW only after all applicable local checks pass.
Otherwise return BLOCKED with the exact failure, evidence, attempted repair and decision needed.
Include the base SHA, changed files and symbols, baseline, test names, commands, counts,
results, ignored or unrun checks, remaining risks and any proposed follow-up.
```

### When work stalls

- Stop before changing a public contract, extending the allowed files, altering ordering or cancellation semantics, adding dependencies or choosing an unresolved user-visible policy outside the brief. Preserve the diff and give Sonnet the smallest failing example or open question.
- The worker may fix an understood failure in scope. If the same failure recurs after a targeted fix, return the evidence to Sonnet. Avoid retrying until a flaky test happens to pass. Missing fixtures, a zero-test filter or an unavailable platform check are unresolved verification.
- Sonnet distinguishes a regression from a baseline or environment problem. Correct the assignment, return one bounded repair to the same worker session, or take over after the worker stops. Record the reason and new owner. Escalate conflicts with a settled Mote rule or a user decision to Kaleb.
- A blocked PR stays unchecked. Keep the failed command, output excerpt, last known good revision and next experiment in its record. For an older stack layer, stop the active writer and preserve current work before following [the rebase procedure](#keeping-the-stack-current).

### Review checklist

Apply these checks afresh to each PR. Save the outcome in its progress record.

- Compare the implementation against the parent, including untracked files. Confirm that each change serves the assigned finding and the old path has been removed where appropriate.
- Trace producer, consumer, error and cancellation paths. Check saved and reopened state, wire spelling, terminal output and model input wherever they apply. Verify that any behavioral change was explicitly agreed.
- For a new case, identify which match, parser, registration, help entry and test must change. Keep closed choices exhaustive and genuinely open names extensible. Check ownership, avoidable copies, lock lifetimes, visibility and error causes.
- Verify the regression test would catch the original problem. Inspect negative cases, timeouts, ignored tests and the test counts. For performance work compare measured operations or retained bytes. For moves compare test discovery and public paths.
- Check new lint expectations against the [exception policy](comprehensive-rust-audit.md#exception-policy). Reject unexplained suppressions, incidental rewrites and abstractions without a clear owner. Confirm any required docs, screenshots and platform evidence.

### Checkpoint review

At the end of each of the 19 groups, Sonnet reviews the combined change against the specific promise in the [checkpoint table](#review-checkpoints). Record the starting parent when the group begins. If part has merged, compare the verified squash commits and the remaining open diffs, excluding unrelated main changes. Repeat after a lower-layer rewrite affects the result.

Check for duplicated state or parsing, new dependencies between modules, code moved without a clearer owner and costs shifted to another consumer. Revisit the group’s earliest assumptions against its last PR. Run the combined checks on the tip, reconcile affected IDs, and record the evidence, exceptions and next action in [checkpoint reviews](rust-audit-progress.md#checkpoint-reviews). Resolve regressions before building on them. Checkpoint completion and permission to merge are separate decisions.


### Review checkpoints

Read the rows in order, left to right. Continue from the previous row’s tip across each boundary. For example, if Q08 is still open, Q01 targets `audit/q08`. The queue IDs stay stable even when the build order differs from numerical order. **Review readiness determines when to merge.** There is no planned depth limit or fixed merge count. Create branches as work begins.

| Checkpoint | Scope | Branch order | What to confirm before building further |
| ---: | --- | --- | --- |
| 1 | JSON delivery | Q07 → Q08 | Idle writers exit and failed delivery reaches the caller. |
| 2 | Guidance and early CI | Q01 → Q02 → Q82 | The guidance covers stack merges and lint exceptions. The seven clean rules pass and size reports remain advisory. |
| 3 | Offline fixtures and benchmark | Q03 → Q04 → Q05 → Q06 | Environment changes, fixture shutdown and repeated redraws are reproducible. |
| 4 | Plugin updates | Q09 → Q10 | Concurrent updates survive and unknown actions leave checkouts alone. |
| 5 | Fork and history validation | Q11 → Q12 → Q33 | Reject invalid cuts before writes and honor pagination limits. |
| 6 | Dispatch and extension retirement | Q15 → Q16 → Q17 → Q18 → Q19 → Q24 → Q26 | Review dispatch ownership at Q15 and generation handling at Q16 before changing their consumers. |
| 7 | Provider connections and discovery | Q13 → Q27 → Q50 → Q39 → Q42 | Publication is atomic and protocol choices preserve existing fallback order. |
| 8 | Terminal output and cleanup | Q25 → Q14 → Q46 → Q66 | Timed-out probes exit and image reuse preserves distinct transfers. |
| 9 | MCP login and commands | Q23 → Q54 | A stale login cannot clear its replacement. Help and dispatch agree. |
| 10 | Code Mode and cancellation | Q20 → Q21 → Q22 → Q28 | Agree on the output budget before Q22. Finish with Q28 across all five loop families. |
| 11 | Lint exceptions and locks | Q77 → Q78 | Negative examples fail and lock lifetimes are understood. |
| 12 | Session state, projections and storage | Q29 → Q30 → Q31 → Q32 → Q34 → Q35 → Q70 → Q71 | Review the activity and queue contracts at Q30. Compare wire fixtures before extracting history and storage. |
| 13 | Provider response handling | Q37 → Q38 → Q40 → Q73 | Check terminal stream behavior at Q37 and preserve error order through extraction. |
| 14 | Tool lookup and dispatch | Q43 → Q49 → Q52 | Registry winners, display names and file-edit dispatch match their contracts. |
| 15 | Terminal state and scheduling | Q36 → Q44 → Q48 → Q51 → Q55 → Q60 → Q61 → Q62 → Q63 | Review behavior through Q55 before moving responsibilities out of `core.rs`. |
| 16 | Contract adapters and consumers | Q41 → Q53 → Q72 → Q69 → Q74 | Compare fault reports and serialized values before moving adapters. |
| 17 | Lua host and its tests | Q56 → Q57 → Q58 → Q59 → Q75 | Verify setup, rollback and retirement before reorganizing tests. |
| 18 | Rendering, layout and UI tests | Q47 → Q45 → Q64 → Q65 → Q67 → Q68 → Q76 | Compare redraw work with Q06, check geometry and verify test discovery. |
| 19 | Remaining lint stages | Q79 → Q80 → Q81 → Q83 | Clear each backlog before enforcement. Run the full profile and reconcile the ledger. |

### Branch and review procedure

Fetch and check main and open PRs for an existing fix before claiming each row. Record the owner, base SHA and acceptance cases. Insert the [implementation and review steps](#one-pr-at-a-time) at each comment in the examples below before pushing. Start from the main checkout with the [GitHub CLI stack extension](https://github.com/github/gh-stack) installed. Use local tracking so the CLI can rebase dependent branches together.

```sh
git fetch origin
git worktree add .worktrees/rust-audit -b audit/q07 origin/main
cd .worktrees/rust-audit
gh stack init --base main audit/q07
# Implement, test, review, commit and verify Q07.
git push -u origin audit/q07
gh pr create --base main --head audit/q07
gh pr checks audit/q07 --watch
```

Add the next branch from the clean, committed top. Each PR targets its immediate predecessor while that predecessor is open. Use the actual branch names from the [checkpoint order](#review-checkpoints).

```sh
gh stack top
gh stack add audit/q08
# Implement, test, review, commit and verify Q08.
git push -u origin audit/q08
gh pr create --base audit/q07 --head audit/q08
gh stack sync
gh stack view
gh pr checks audit/q08 --watch
```

Verify the order and bases in GitHub’s stack view once two PRs are open. Repeat the second block with the next ID and current tip. Give each PR its task, findings, baseline, checks, remaining risks and any required screenshots or breaking-change footer. Check the proposed title against the actual diff. Confirm `ci` and `title` on each current head.

### Keeping the stack current

A single stack prevents parallel audit branches from independently rewriting the same code. A change near the bottom can still require rebasing and retesting every branch above it. Review shared contracts early. Pause dependent work when a reviewer questions an invariant. If an unstarted PR is blocked, move a later independent item forward only after checking **After** in the queue and recording the revised order.

- **When main advances**, run `git fetch origin` and inspect `git status` and `gh stack view`. Check for unpublished or unexpected changes before running `gh stack sync`. Sync can rebase and push multiple branches. Use it before publishing the next layer or preparing a merge.
- **When a lower PR changes**, fix and commit on its own branch. Run `gh stack rebase`, inspect the affected diffs and retest before `gh stack push`. Return to `gh stack top`. Update recorded SHAs, checks and review status for every affected PR.
- **When sync reports conflicts**, use `gh stack rebase` to resolve them locally. Stage each resolution and run `gh stack rebase --continue`, or use `gh stack rebase --abort` to restore the pre-rebase state. Inspect and test before pushing. [GitHub’s troubleshooting guide](https://docs.github.com/en/pull-requests/how-tos/merge-and-close-pull-requests/troubleshooting-stacked-pull-requests) covers interrupted operations.

### Merging and continuing

1. **Choose the last PR to merge.** Include every open PR below it. For example, if Q22 is waiting on an output budget, a merge through Q21 includes all unmerged work from the bottom through Q21. An unresolved lower PR blocks everything above it.
2. **Verify the exact range.** Compare the local and GitHub stack views. Check each incremental diff, required reviews, `ci` and `title`. The [Rust check selector](../../.github/rust_checks.py#L32) compares against each PR’s base. Run the [common checks](#shared-checks) on the proposed merge tip itself, even if later branches are green.
3. **Wait for Kaleb to authorize that range.** The [repository instructions](../../AGENTS.md) require squash merges. Q01 documents the native stack equivalent. Make the method explicit with the first request. Select the approved PR in [GitHub’s stack merge box](https://docs.github.com/en/pull-requests/how-tos/merge-and-close-pull-requests/merging-stacked-pull-requests) and confirm the included PRs and squash method. Use `gh stack merge <stack-number> --squash` only for an authorized full stack. It can merge without a prompt. For a single unstacked PR use `gh pr merge --squash`.
4. **Reconcile the result.** Verify one [squash commit per merged PR](https://docs.github.com/en/pull-requests/get-started/about-stacked-prs), record the SHAs and update the main checkout with `git pull --ff-only`. After a partial merge, let GitHub retarget and rebase the remaining branches. Fetch, compare local and remote heads, then sync the clean worktree and verify the new bottom targets main. Recheck affected PRs and resume at the top.
5. **If the stack empties**, start the next pending branch from freshly fetched `origin/main` in the same clean implementation worktree and initialize local tracking again. Record the new stack URL when available. Remove merged branches only after checking for newer commits. Retire the worktree after the final merge and a clean status check.

## First task to ship

**A one-shot JSON caller must be able to distinguish successful delivery from lost output by checking the exit status.**

Start with [task 2.1](#2-protect-results-and-stored-state). Its scope is [the outbox, writer, pump and server](../../src/remote.rs#L128) and the [JSON integration suite](../../tests/json_session.rs). Preserve the protocol and preview replacement behavior.

1. **Prove the failure.** Use a controlled writer that fails on write or flush. Make a pump task fail, force attachment to fail during shutdown, and drop the server while its writer waits on an empty queue. Signal when the writer is waiting and observe its exit. Use a timeout only to detect a hang. Record the baseline result for each case.
2. **Q07 — Close the writer on every server exit.** Give the server ownership of closure. Normal completion drains queued output. Early return and drop wake an idle consumer. Preserve the existing bounded cancellation path for external writes that cannot be interrupted.
3. **Q08 — Return delivery failures to the caller.** Preserve writer I/O errors and pump join failures through the command result. Test the successful path, a failed final flush, a failed pump and cancellation. Resolve broken-pipe semantics against existing CLI behavior before changing exit codes. Keep an earlier command failure visible if cleanup also fails.
4. **Prevent recurrence.** Check discarded results in the output path with `let_underscore_must_use`. Verify clean drain and emitted JSON with `cargo test --locked --test agent json_session::` and the outbox tests with `cargo test --locked --lib remote::`. A closed consumer cannot establish whether a tool ran. Never retry a tool to repair delivery.

## PR queue

Each row is one proposed PR. IDs are local planning references. Branch names use `audit/qNN`. The title column suggests the squash title. Follow the brief link for the assigned model, risk, file scope and checks. Use the matching numbered task below for detailed acceptance checks. Letter suffixes on a finding divide its scope across PRs.

**After** lists the actual prerequisites for a change. A prerequisite must be on main or below the PR in the same stack. A dash means no technical dependency. Use the [checkpoint order](#review-checkpoints) for branch order even when two adjacent layers could each work alone. If a prerequisite is closed by evidence, record why its dependent can proceed.

### Start with reliable checks

| ID | Task | Findings | After | Proposed PR title | Boundary and check |
| --- | --- | --- | --- | --- | --- |
| Q01 | Policy | — | — | `docs: Set Rust review and lint exception rules` | Root and Rust AGENTS files. Cover native stack merges, one-owner review, tests, lint exceptions and file growth. [Brief](#q01) |
| Q02 | Stage 1 | — | Q01 | `ci: Enable the seven clean Clippy rules` | Recount on the parent branch. Add only the seven stage 1 rules and prove all targets pass. [Brief](#q02) |
| Q03 | 1.1 | X1 X5 | — | `test: Isolate color and editor environment fixtures` | Writer, theme and editor fixtures. Both NO_COLOR modes and quoted paths. [Brief](#q03) |
| Q04 | 1.2 | X2 | — | `test: Synchronize MCP fixtures on observed events` | MCP fixture and its consumers. Cover notification before subscription. [Brief](#q04) |
| Q05 | 1.2 | X3 | — | `test: Shut down loopback provider fixtures` | Fixture owners and callers. Join with an active request and on idle teardown. [Brief](#q05) |
| Q06 | 1.3 | X4 | — | `test: Release redraw benchmark inputs between looks` | Benchmark only. Compare draw counts and record the baseline. [Brief](#q06) |

### Protect writes and command results

| ID | Task | Findings | After | Proposed PR title | Boundary and check |
| --- | --- | --- | --- | --- | --- |
| Q07 | 2.1 | R3 | — | `fix(remote): Close the JSON writer on early exit` | Outbox owner. Drop and failed attach must wake an idle writer. [Brief](#q07) |
| Q08 | 2.1 | R1 | Q07 | `fix(remote): Report failed JSON delivery` | Writer, pump and exit status. Inject write, flush and join failures. [Brief](#q08) |
| Q09 | 2.2 | G1 | — | `fix(plugins): Preserve concurrent plugin updates` | Shared operation guard, unique staging and bounded wait. Exercise two processes. [Brief](#q09) |
| Q10 | 2.2 | G2 | Q09 | `refactor(plugins): Dispatch clean explicitly` | Parser and dispatch only. Reject unknown actions without mutating checkouts. [Brief](#q10) |
| Q11 | 2.3 | S10 | — | `fix(store): Reject duplicate call IDs at fork boundaries` | Store and rewind boundary tests. Prove no fork write for invalid metadata. [Brief](#q11) |
| Q12 | 2.3 | S9 | Q11 | `refactor(prepare): Index tool call pairing` | Input pairing only. Retain duplicate and first-missing diagnostics. [Brief](#q12) |
| Q13 | 2.4 | P6 | — | `fix(providers): Validate connection settings before publication` | Catalog transaction. Failed last model leaves nothing behind. [Brief](#q13) |
| Q14 | 2.5 | F2 | Q03 | `fix(frontend): Keep colliding image transfers distinct` | Graphics and writer. Force a key collision and rebuild. [Brief](#q14) |

### Give work a bounded lifetime

| ID | Task | Findings | After | Proposed PR title | Boundary and check |
| --- | --- | --- | --- | --- | --- |
| Q15 | 3.1 | C1 | — | `fix(tools): Route progress to the dispatching turn` | Change report contract and every caller together. Overlap, cancellation and nested calls. [Brief](#q15) |
| Q16 | 3.2 | C5 | Q15 | `refactor(runtime): Capture generation and cancellation together` | Runtime and consumers. Retain admission checks on retirement. [Brief](#q16) |
| Q17 | 3.2 | E2 | Q16 | `fix(extensions): Wake extension waits on retirement` | Wait API and caller. A stale generation exits without a busy loop. [Brief](#q17) |
| Q18 | 3.2 | E1 | Q17 | `fix(extensions): Cancel displaced picker loads` | Host picker and frontend owner. Replace tabs, close and deliver a late callback. [Brief](#q18) |
| Q19 | 3.2 | E5 | Q17 | `refactor(runtime): Poll the existing pinned callback` | VM owner only. Exercise cancellation and dropped replies. [Brief](#q19) |
| Q20 | 3.3 | T5 | Q15 | `fix(tools): Settle Code Mode waits when a child exits` | Promise settlement and child drain. Preserve unknown outcomes. [Brief](#q20) |
| Q21 | 3.4 | T1a | Q20 | `refactor(tools): Move collected script output at teardown` | Remove the copy. Compare successful and failed output byte for byte. [Brief](#q21) |
| Q22 | 3.4 | T1b | Q21 | `fix(tools): Bound retained Code Mode output` | Document approved budget and overflow behavior. Test printed and returned values. [Brief](#q22) |
| Q23 | 3.5 | T4 | Q04 | `fix(mcp): Keep replacement sign-ins active` | Hub registration identity. Old completion, failure and drop cannot remove the new login. [Brief](#q23) |
| Q24 | 3.6 | T2 | — | `fix(tools): Report incomplete process cleanup` | Unix process tree and extension retirement. Force exhaustion and bound destructor work. [Brief](#q24) |
| Q25 | 3.6 | R2 | — | `fix(terminal): Reap timed-out tmux probes` | Terminal modes and caller. Verify the deadline and fallback. [Brief](#q25) |
| Q26 | 3.6 | E3 | Q24 | `fix(extensions): Apply the line limit across process reads` | Process listener only. Split multibyte, CRLF and final lines. [Brief](#q26) |
| Q27 | 3.7 | P3 P5 | Q05 | `fix(providers): Stop response reads at their byte limits` | Keep error-prefix and discovery policies separate. Test pending bodies and oversized discovery. [Brief](#q27) |
| Q28 | 3.8 | C2 | Q17 Q19 Q22 Q26 Q27 | `refactor(runtime): Reuse stable cancellation waits` | All five audited loop families. Count wait construction and preserve branch priority. [Brief](#q28) |

### Express valid states and reduce repeated work

| ID | Task | Findings | After | Proposed PR title | Boundary and check |
| --- | --- | --- | --- | --- | --- |
| Q29 | 4.1 | S5 | Q08 Q15 | `refactor(session): Require an outcome on settled calls` | Activity contract and all projections. Compare wire fixtures. [Brief](#q29) |
| Q30 | 4.1 | S7 | Q29 | `refactor(session): Make held input specific to follow-ups` | Queue contract, status and remote settlement. Preserve Lua fields. [Brief](#q30) |
| Q31 | 4.2 | S4 A1 | Q15 | `refactor(agent): Use the accepted reply for completion` | Accepted position and exhaustive verdict handling. Check empty feedback and failed saves. [Brief](#q31) |
| Q32 | 4.3 | S6 S8 | Q12 Q30 | `refactor(session): Bound retained history independently of prompt cost` | Captured view and cache. Count retained bytes for large replay data and repeated reads. [Brief](#q32) |
| Q33 | 4.3 | S11 | — | `fix(history): Respect the prompt search record limit` | Prompt pagination only. Inspect the last store request. [Brief](#q33) |
| Q34 | 4.4 | S2 S3 | Q30 | `refactor(session): Index child calls and completed parents` | One traversal and late-report policy. Verify visit counts and report order. [Brief](#q34) |
| Q35 | 4.5 | S1 | Q30 Q31 | `refactor(contracts): Project records directly for consumers` | Storage, model and remote representations. Compare each fixture. [Brief](#q35) |
| Q36 | 4.5 | F4 | Q30 | `refactor(frontend): Move owned snapshots and completion data` | Core attachment, completion and invocation. Verify preview identity. [Brief](#q36) |
| Q37 | 4.6 | P1 | Q27 Q28 | `refactor(providers): Make stream finalization terminal` | Decoder contract, adapters and mocks together. Exercise early EOF by protocol. [Brief](#q37) |
| Q38 | 4.6 | P4 | Q37 | `refactor(providers): Index validated names and call IDs` | OpenAI and Chat Completions. Preserve ordering and rejection details. [Brief](#q38) |
| Q39 | 4.17 | V8 | Q13 | `refactor(providers): Centralize built-in connection identities` | CLI, login and endpoint names. Keep distinct alias policies. [Brief](#q39) |
| Q40 | 4.7 | P2 C3 | Q37 Q39 | `refactor(providers): Encode effort routes and restored defaults` | Route type and resolution callers. Distinguish explicit errors from restored fallback. [Brief](#q40) |
| Q41 | 4.7 | C4 | Q08 Q16 | `refactor(contracts): Share fault categories and short labels` | Lua, headless and remote consumers. Keep renderer-specific details. [Brief](#q41) |
| Q42 | 4.8 | H1 H2 | Q13 Q39 | `refactor(providers): Index model choices and revocations by identity` | Model listing and runtime. Test preference order and both logout wildcard rules. [Brief](#q42) |
| Q43 | 4.9 | T3 E4 | Q15 | `refactor(tools): Resolve names without duplicate registry work` | Name membership, schema construction and role resolution. Compare winners and conflicts. [Brief](#q43) |
| Q44 | 4.10 | F5 F6 | Q36 | `refactor(frontend): Keep record origin and phase typed` | Terminal core only. Check paging and active-turn labels. [Brief](#q44) |
| Q45 | 4.11 | F8 F1 | Q06 | `perf(frontend): Limit row construction to visible output` | Views, tool rows and model picker. Count allocations or rows and preserve hidden validation. [Brief](#q45) |
| Q46 | 4.12 | F3 | Q14 | `perf(frontend): Reuse decoded preview images` | Image preparation and placement. Count decodes and compare bytes. [Brief](#q46) |
| Q47 | 4.12 | F7 | — | `fix(frontend): Clip footer text at grapheme boundaries` | Status footer only. Check styled emoji and narrow widths. [Brief](#q47) |

### Keep one owner for each vocabulary

| ID | Task | Findings | After | Proposed PR title | Boundary and check |
| --- | --- | --- | --- | --- | --- |
| Q48 | 4.14 | V2 | Q16 Q44 | `refactor(ui): Carry typed notice levels through replay` | Lua boundary, notice queue, persistence and rendering. Test warnings and invalid levels. [Brief](#q48) |
| Q49 | 4.14 | V3 | Q43 | `refactor(tools): Parse display kinds once` | Lua host and tool presentation. Preserve generic and MCP names and the behavior of #169. [Brief](#q49) |
| Q50 | 4.17 | V9 | Q27 | `refactor(providers): Select Go protocols by variant` | Discovery only. Verify recommended API and fallback order. [Brief](#q50) |
| Q51 | 4.15 | V4 V5 | Q48 | `refactor(ui): Derive fixed hook and footer names from typed values` | Registration and lookup. Keep named tool details and raw view areas open. [Brief](#q51) |
| Q52 | 4.16 | V6 | Q43 | `refactor(tools): Dispatch file edits explicitly` | Native definitions, schemas and handlers. Test unknown names and async shell. [Brief](#q52) |
| Q53 | 4.16 | V7 | Q20 Q29 | `refactor(contracts): Share tool status and scope spellings` | Trace, Lua, Code Mode and estimates. Compare serialized spellings. [Brief](#q53) |
| Q54 | 4.18 | V10 | Q23 | `refactor(mcp): Derive help and completion from actions` | MCP parser and commands. Preserve login URL handling. [Brief](#q54) |
| Q55 | 4.18 | V11 | Q23 Q44 | `refactor(frontend): Classify provider commands before dispatch` | Core command routing. Test plugin overrides and unknown input. [Brief](#q55) |

### Separate responsibilities after the contracts settle

| ID | Task | Findings | After | Proposed PR title | Boundary and check |
| --- | --- | --- | --- | --- | --- |
| Q56 | 5.1 | M1a | Q18 Q28 Q49 Q51 | `refactor(extensions): Isolate Lua module lookup and caching` | Relative imports, tail calls and package cache. Preserve setup order. [Brief](#q56) |
| Q57 | 5.1 | M1b | Q56 | `refactor(extensions): Group plugin spec traversal` | Specs, imports and ordering. Test missing dependencies and failed setup. [Brief](#q57) |
| Q58 | 5.1 | M3 | Q57 | `refactor(extensions): Separate text bindings from UI installation` | Installer order and Lua surface. Run extension examples and invalid callback cases. [Brief](#q58) |
| Q59 | 5.2 | M2 | Q18 Q26 Q28 Q58 | `refactor(extensions): Narrow process registration access` | Registry, exit and retirement. Keep rollback and weak ownership intact. [Brief](#q59) |
| Q60 | 5.3 | M4a | Q44 Q48 Q51 Q55 | `refactor(frontend): Give notice retention one owner` | Preserve persistence and draw queues across sessions and failures. [Brief](#q60) |
| Q61 | 5.3 | M4b | Q60 | `refactor(frontend): Centralize completion resets` | Draft edits and late completions. Avoid changing valid simultaneous states. [Brief](#q61) |
| Q62 | 5.3 | M5a | Q61 | `refactor(frontend): Separate hook loading from terminal scheduling` | Style loading and diagnostics. Preserve the outer event selection. [Brief](#q62) |
| Q63 | 5.3 | M5b | Q62 | `refactor(frontend): Group theme preview and rollback` | Theme effects only. Check cancel, confirm, suspension and EOF. [Brief](#q63) |
| Q64 | 5.4 | M6 | Q45 | `refactor(composer): Share geometry between motion and painting` | Wide characters, multiline editing, menus and caret hit tests. [Brief](#q64) |
| Q65 | 5.4 | M7a | Q45 Q49 | `refactor(frontend): Isolate edit script calculation` | Diff algorithm only. Repeated lines, empty edits and bounded windows. [Brief](#q65) |
| Q66 | 5.4 | M7b | Q03 Q46 | `refactor(writer): Separate the capture sink from terminal output` | Preserve public paths, attribution and commit versus live traces. [Brief](#q66) |
| Q67 | 5.4 | M8a | Q45 | `refactor(views): Separate tree layout from focus management` | Cache hits, pointer offsets and hidden rows. Keep tracker ownership unless demonstrated independent. [Brief](#q67) |
| Q68 | 5.4 | M8b | Q47 Q51 | `refactor(ui): Separate status formatting from the UI bridge` | Parse, format and clip status. Recheck graphemes and public hooks. [Brief](#q68) |
| Q69 | 5.5 | M9 | Q40 Q41 Q42 Q54 | `refactor(headless): Isolate the session port adapter` | Preserve operation guard and rollback. Review help, CLI and auth separately and record a keep or split decision for each. [Brief](#q69) |
| Q70 | 5.6 | M10 | Q12 Q32 Q34 Q35 | `refactor(session): Isolate captured history reads` | Keep inbox, drain and save ordering together. Exercise old views and final failures. [Brief](#q70) |
| Q71 | 5.6 | M11a | Q11 Q35 | `refactor(store): Isolate filesystem byte storage` | Keep fork policy with the backend. Verify concurrent append and reopen. [Brief](#q71) |
| Q72 | 5.6 | M11b | Q35 Q41 Q48 Q53 Q70 Q71 | `refactor(contracts): Isolate wire data conversions` | Preserve imports and serialized fixtures. No new wire version. [Brief](#q72) |
| Q73 | 5.7 | M12 | Q38 | `refactor(providers): Separate OpenAI completion checks` | Malformed envelopes, fragment mismatches, replay provenance and diagnostic order. [Brief](#q73) |
| Q74 | 5.7 | M13 | Q22 Q28 Q53 | `refactor(tools): Isolate JS binding installation` | Preserve context lifetime, resolver cleanup and failed child outcomes. [Brief](#q74) |
| Q75 | 5.8 | M14a | Q59 Q71 | `test: Organize host and storage tests by behavior` | Host loading, looks, timers and storage fixtures. Compare discovered tests. [Brief](#q75) |
| Q76 | 5.8 | M14b | Q63 Q64 Q65 Q66 Q67 Q68 | `test: Organize terminal tests by behavior` | Core and terminal geometry groups. Check suite registrations and test names. [Brief](#q76) |

### Apply the remaining policy in reviewable stages

| ID | Task | Findings | After | Proposed PR title | Boundary and check |
| --- | --- | --- | --- | --- | --- |
| Q77 | Stage 2 | — | Q02 Q03 Q04 Q05 Q06 | `ci: Require justified Rust lint exceptions` | Review allowances and unsafe proofs. Deny both exception rules and enable undocumented unsafe blocks. Test negative examples out of tree. [Brief](#q77) |
| Q78 | Stage 2 | — | Q77 Q28 | `ci: Check temporary lock lifetimes in matches` | Review significant drops. Verify cancellation and lock ordering before enabling. [Brief](#q78) |
| Q79 | Stage 3 | — | Q78 Q57 Q69 Q72 Q73 Q74 | `ci: Check type complexity and exhaustive choices` | Resolve remaining stage 3 diagnostics by owner. Keep argument threshold seven. [Brief](#q79) |
| Q80 | Stage 4 | — | Q79 Q52 Q75 Q76 | `ci: Check unnecessary copying and ownership transfers` | Close stage 4. Inspect called APIs, thread boundaries and fixtures. Preserve parallelism. [Brief](#q80) |
| Q81 | Stage 5 | — | Q80 | `ci: Check async work and return shapes` | Close stage 5. Use 32 KiB, check actual future sizes and avoid mechanical boxing. [Brief](#q81) |
| Q82 | Size pilot | — | Q02 | `ci: Report growth of Rust modules and functions` | Advisory only. Compare changed files against their base. Test renames, inline tests and unchanged oversized files. [Brief](#q82) |
| Q83 | Stage 6 | — | Q10 Q25 Q33 Q50 Q81 Q82 | `ci: Check long functions and verify the Rust profile` | Review remaining functions at 180 Clippy lines. Verify all 23 rules and rerun the final inventory. [Brief](#q83) |

## Task checklist

Each link points to the source evidence, proposed change and tradeoff. Use the [PR checklist](rust-audit-progress.md#pr-checklist) for daily progress. Check a task here only when all its PRs have a verified disposition and the acceptance checks have run. Update the task count at the top when that changes. Only the color and editor-path failures were reproduced in the original review. On the newer execution baseline, the truecolor theme test also failed in isolation with `NO_COLOR=1` and passed with it unset. Include [that fixture](../../tests/themes.rs#L2230) in Q03. Treat other suspected failures as hypotheses until a test or a documented invariant establishes them.

### 1. Make tests dependable

- [ ] **1.1 Reproduce environment failures.** Q03 · [X1](comprehensive-rust-audit.md#x1-make-the-image-color-writer-fixture-independent-of-ambient-color-policy), [X5](comprehensive-rust-audit.md#x5-keep-fixture-paths-out-of-unescaped-command-and-script-strings). Run the color assertion with `NO_COLOR` set and unset, then exercise editor and other affected fixture paths containing spaces and apostrophes. Keep the original escape and round-trip assertions. Isolate global environment changes in child processes.
- [ ] **1.2 Own fixture lifetimes.** Q04, Q05 · [X2](comprehensive-rust-audit.md#x2-synchronize-mcp-fixture-waits-on-the-producers-event), [X3](comprehensive-rust-audit.md#x3-give-loopback-provider-fixtures-a-bounded-shutdown). Replace MCP polling with subscribe-and-recheck waits. Retain provider fixture owners until clients exit, wake the listener on shutdown and join workers. Test events arriving before subscription and teardown with requests in flight.
- [ ] **1.3 Establish a redraw baseline.** Q06 · [X4](comprehensive-rust-audit.md#x4-borrow-the-tool-redraw-benchmark-fixture). Borrow benchmark output per look and verify identical draw counts and rendered content. Record the workload and environment for later UI comparisons.

### 2. Protect results and stored state

- [ ] **2.1 Make JSON delivery observable.** Q07, Q08 · [R3](comprehensive-rust-audit.md#r3-close-the-json-outbox-when-the-server-future-exits-early), [R1](comprehensive-rust-audit.md#r1-preserve-the-result-of-joining-remote-output-tasks). Follow the [first task](#first-task-to-ship). Verify each exit path and its status.
- [ ] **2.2 Serialize plugin updates.** Q09, Q10 · [G1](comprehensive-rust-audit.md#g1-own-a-plugin-update-from-lockfile-read-through-publication), [G2](comprehensive-rust-audit.md#g2-match-clean-explicitly-at-the-plugin-command-boundary). Force two managers to overlap on the same fixture using separate processes and in-process calls. Protect the read, checkout mutation and publication together. Verify both updates survive, staging paths stay isolated, symlinks survive and workers within one operation still overlap. Choose and test a bounded lock wait. Follow with a separate action enum change. Unknown actions must never reach clean.
- [ ] **2.3 Reject invalid fork cuts.** Q11, Q12 · [S10](comprehensive-rust-audit.md#s10-reject-duplicate-call-ids-when-validating-a-fork-cut), [S9](comprehensive-rust-audit.md#s9-check-input-tool-pairing-with-keyed-state). Supply two calls with the same ID and a single outcome. Reject the cut before invoking the store. Specify how a later valid reply affects context and rewind eligibility. Then index input pairing separately, preserving first-error order and permitting ID reuse in distinct replies.
- [ ] **2.4 Publish valid connections atomically.** Q13 · [P6](comprehensive-rust-audit.md#p6-register-a-connection-config-atomically). Fail the last model in a registration and compare the catalog before and after. A subsequent corrected registration must succeed without leftovers.
- [ ] **2.5 Keep images distinct.** Q14 · [F2](comprehensive-rust-audit.md#f2-give-terminal-transfers-a-collision-aware-display-identity). Force two different images to share a candidate terminal key. Both must render correctly. Repeat placement and rebuild to check reuse, transfer counts and cleanup.

### 3. Finish or cancel work predictably

- [ ] **3.1 Keep reports with their dispatch.** Q15 · [C1](comprehensive-rust-audit.md#c1-bind-activity-reporting-to-the-dispatch-lifetime). Extend the [overlapping fixture](../../tests/tracing_spans.rs#L1288) with distinct reporters and nested calls. Drop one run during a save failure. Check progress attribution and late reports without changing the one-session runtime model.
- [ ] **3.2 Retire extension work as a unit.** Q16, Q17, Q18, Q19 · [C5](comprehensive-rust-audit.md#c5-capture-host-generation-and-cancellation-as-a-single-capability), [E2](comprehensive-rust-audit.md#e2-make-an-extension-wait-close-with-its-generation), [E1](comprehensive-rust-audit.md#e1-give-picker-row-loading-a-cancellation-owner), [E5](comprehensive-rust-audit.md#e5-poll-the-already-pinned-vm-callback-directly). Capture generation and token together first. Then close stale waits, cancel outstanding picker loads on replacement or close, and remove the extra callback box independently. Gate a Lua callback across retirement. Verify no stale rows, retained picker owner or busy retry loop.
- [ ] **3.3 Settle Code Mode children.** Q20 · [T5](comprehensive-rust-audit.md#t5-settle-a-scripts-child-wait-when-its-task-exits-without-a-reply). Force an admitted child to panic or lose its sender. Resolve or reject its wait once, preserve uncertainty after dispatch and drain remaining children on cancellation. Use 3.1’s dispatch contract if touching the same interface.
- [ ] **3.4 Bound Code Mode output.** Q21, Q22 · [T1](comprehensive-rust-audit.md#t1-bound-code-mode-output-held-outside-the-runtime). After 3.3, remove the teardown copy separately. Document a byte budget and decide how truncation covers printed output and the final return value. Test exact and excess output, multibyte text and failure after output. Verify both the displayed result and next model input.
- [ ] **3.5 Keep replacement sign-ins alive.** Q23 · [T4](comprehensive-rust-audit.md#t4-give-each-pending-mcp-sign-in-its-own-registration-identity). Start two MCP sign-ins for one server. Finish, fail or drop the old one after replacement. Only the current registration may receive the new callback. Use 1.2’s event-driven fixture.
- [ ] **3.6 Bound process cleanup and output.** Q24, Q25, Q26 · [T2](comprehensive-rust-audit.md#t2-make-incomplete-process-cleanup-explicit), [R2](comprehensive-rust-audit.md#r2-keep-the-tmux-probes-process-deadline-with-its-owner), [E3](comprehensive-rust-audit.md#e3-apply-the-process-line-limit-before-emitting-any-piece). Use separate PRs for tree cleanup, the tmux probe and line splitting. Force scan exhaustion and report incomplete cleanup without blocking drop indefinitely. A stalled probe must be killed and reaped after the 250 ms deadline. Split long UTF-8 lines consistently across newline, CRLF, chunk and EOF boundaries. Exercise platform-specific paths on the relevant systems.
- [ ] **3.7 Stop reading at the promised limits.** Q27 · [P3](comprehensive-rust-audit.md#p3-end-failed-http-reads-once-the-diagnostic-prefix-is-full), [P5](comprehensive-rust-audit.md#p5-enforce-the-go-discovery-body-limit-during-the-read). Use scripted responses. A 64 KiB diagnostic prefix followed by a pending body must still return the HTTP classification and retry information. Test discovery at and above 16 MiB with known and unknown lengths. Never parse a truncated catalog.
- [ ] **3.8 Reuse cancellation waits.** Q28 · [C2](comprehensive-rust-audit.md#c2-pin-cancellation-waits-across-repeated-select-calls). Follow the affected fixes in 3.2–3.7. Pin one wait per stable token in provider, Code Mode, delivery and refresh loops. Check cancellation before and during repeated events and preserve selection priority. Count waiter creation across many chunks.

### 4. Express valid states and keep long sessions responsive

- [ ] **4.1 Make activity and queue states explicit.** Q29, Q30 · [S5](comprehensive-rust-audit.md#s5-put-a-settled-outcome-on-the-state-that-requires-it), [S7](comprehensive-rust-audit.md#s7-represent-held-input-only-on-follow-ups). Land one contract at a time after 3.1 and 2.1. A settled call requires an outcome. Only follow-ups can be held. Test session production, terminal consumption, Lua projections and remote settlement against the same cases. Compare serialized fixtures.
- [ ] **4.2 Use the accepted answer.** Q31 · [S4](comprehensive-rust-audit.md#s4-reuse-the-accepted-assistant-entry), [A1](comprehensive-rust-audit.md#a1-exhaustively-match-completion-verdicts). Move calls and text from the accepted record. Exhaustively handle completion verdicts. Check accepted position, rejection, empty feedback, additional work and cancellation while saving.
- [ ] **4.3 Bound history work.** Q32, Q33 · [S6](comprehensive-rust-audit.md#s6-name-the-history-view-as-a-captured-bound), [S8](comprehensive-rust-audit.md#s8-give-the-per-turn-history-cache-a-retention-weight), [S11](comprehensive-rust-audit.md#s11-clamp-the-newest-prompt-history-page-to-the-remaining-budget). Name the captured history bound and test that later appends stay invisible. Give retained records a separate byte budget from model tokens. Exercise a small visible reply with large replay data. Verify a final prompt page of 16 after 9,984 records and no read past 10,000.
- [ ] **4.4 Avoid reprocessing call trees.** Q34 · [S2](comprehensive-rust-audit.md#s2-walk-child-calls-without-repeatedly-scanning-the-full-call-list), [S3](comprehensive-rust-audit.md#s3-store-completed-call-ids-as-a-set-and-borrow-incoming-ids). After 4.1, index relationships and completed IDs. Count visits for broad and deep trees. Preserve first-report order, late-report suppression after acceptance and correct behavior on failed acceptance.
- [ ] **4.5 Copy only what each consumer needs.** Q35, Q36 · [S1](comprehensive-rust-audit.md#s1-project-directly-into-the-representation-the-consumer-needs), [F4](comprehensive-rust-audit.md#f4-move-owned-frontend-state-across-event-boundaries). After 4.1, compare saved, model and remote representations field by field. Move owned snapshot, completion and invocation data in a separate frontend PR. Test large child records, same-attempt reattachment and completion cycling.
- [ ] **4.6 Make stream completion final.** Q37, Q38 · [P1](comprehensive-rust-audit.md#p1-use-a-terminal-result-for-end-of-stream), [P4](comprehensive-rust-audit.md#p4-use-membership-sets-for-validated-provider-identities). After 3.7, change decoders and mocks together so EOF cannot return pending. Preserve adapter-specific completion rules and transient early EOF. Then index tool names and call IDs while retaining request order and duplicate diagnostics.
- [ ] **4.7 Give effort and errors one meaning.** Q40, Q41 · [P2](comprehensive-rust-audit.md#p2-encode-effort-route-kind-as-a-variant), [C3](comprehensive-rust-audit.md#c3-make-restored-effort-resolution-infallible-in-the-type-system), [C4](comprehensive-rust-audit.md#c4-use-one-fault-category-and-a-shared-formatter-outside-the-terminal-renderer). Model built-in, configured, Go and unknown routes explicitly. Separate restored defaults from fallible explicit requests. Check every route, unsupported levels and missing configuration. Independently centralize fault categories and short labels, preserving Lua and CLI context.
- [ ] **4.8 Keep catalog work proportional to identities.** Q42 · [H1](comprehensive-rust-audit.md#h1-separate-preferred-order-from-catalogue-membership), [H2](comprehensive-rust-audit.md#h2-keep-latest-route-revocation-watermarks-instead-of-every-logout). Preserve preferred model order and address deduplication. Repeated logout of one identity must have fixed storage cost. Test connection-wide, account-specific and account-less route invalidation.
- [ ] **4.9 Resolve tools and roles once.** Q43 · [T3](comprehensive-rust-audit.md#t3-index-tool-names-during-registry-construction-and-avoid-discarded-schema-work), [E4](comprehensive-rust-audit.md#e4-drop-redundant-role-candidate-deduplication). After 3.1, count schema construction and name lookups. Preserve shadowing, scoped availability, role sorting and conflict diagnostics. Avoid a persistent cache unless invalidation is proven.
- [ ] **4.10 Keep terminal state typed.** Q44 · [F5](comprehensive-rust-audit.md#f5-carry-record-origin-with-the-metadata-that-applies-to-it), [F6](comprehensive-rust-audit.md#f6-keep-frontend-phase-typed-until-formatting-it). Capture record origin and tracker ownership on arrival. Retain the phase enum through formatting. Test live events during paging, history replay, idle with an active turn and exactly-once printing.
- [ ] **4.11 Bound rendering work.** Q45 · [F8](comprehensive-rust-audit.md#f8-apply-extension-row-budgets-during-materialization), [F1](comprehensive-rust-audit.md#f1-style-only-the-displayed-model-picker-window). After 1.3, count constructed rows and spans for huge trees, long rows and large model lists in a small viewport. Verify pointer offsets, selection, hidden-row validation and tool overflow diagnostics. Measure Rust projection separately from Lua conversion.
- [ ] **4.12 Preserve pixels and graphemes.** Q46, Q47 · [F3](comprehensive-rust-audit.md#f3-reuse-the-decoded-image-on-the-ordinary-preview-path), [F7](comprehensive-rust-audit.md#f7-clip-status-footers-at-grapheme-boundaries). After 2.5, verify one decode on ordinary previews and identical orientation and model bytes. Separately test footer clipping across styled spans, combining marks and emoji without adding ellipses.
- [x] **4.13 Verify the semantic token change.** [V1](comprehensive-rust-audit.md#v1-derive-semantic-token-coverage-from-the-accepted-set). [PR #168](https://github.com/Prometheus1400/Mote/pull/168) landed at `02f7666`. Both semantic token unit tests passed, including 42 unique round trips. The merged palette still looks up user-defined names. All 22 theme tests passed with `NO_COLOR` unset. The inherited environment failure is tracked in Q03.
- [ ] **4.14 Keep severity and display choices typed.** Q48, Q49 · [V2](comprehensive-rust-audit.md#v2-carry-notice-severity-from-lua-to-the-terminal), [V3](comprehensive-rust-audit.md#v3-keep-tool-display-hints-distinct-from-arbitrary-tool-names). Coordinate with 4.13 and land each domain separately. Follow notices from Lua through save and replay. Test every legal display hint and verify custom and MCP names still work.
- [ ] **4.15 Keep UI registration and lookup in sync.** Q51 · [V4](comprehensive-rust-audit.md#v4-distinguish-fixed-ui-hooks-from-named-tool-details), [V5](comprehensive-rust-audit.md#v5-give-footer-field-names-one-mapping). Before 5.1 and 5.3, exercise all fixed surfaces, custom tool detail hooks, footer field round trips and unknown fields. Keep raw view areas where reordering depends on their names.
- [ ] **4.16 Make tool routing and reported status agree.** Q52, Q53 · [V6](comprehensive-rust-audit.md#v6-make-file-edits-an-explicit-dispatch-choice), [V7](comprehensive-rust-audit.md#v7-reuse-tool-status-and-scope-spellings). Coordinate with 3.1 and 4.9. Verify every native schema and handler, including async shell and unknown names. Check identical status and scope spellings in traces, Lua, JS and serialized fixtures.
- [ ] **4.17 Identify built-ins and wire protocols once.** Q39, Q50 · [V8](comprehensive-rust-audit.md#v8-separate-built-in-connection-identity-from-input-aliases), [V9](comprehensive-rust-audit.md#v9-select-a-typed-protocol-during-go-model-discovery). Alongside 4.7, test CLI spellings separately from login aliases and configured endpoints. Select Go protocols as typed values, retaining discovery preference order and rejection behavior.
- [ ] **4.18 Keep accepted command names and behavior aligned.** Q54, Q55 · [V10](comprehensive-rust-audit.md#v10-derive-mcp-command-completion-and-usage-from-actions), [V11](comprehensive-rust-audit.md#v11-classify-provider-commands-once-before-dispatch). After 3.5, verify MCP completions and usage against accepted actions. Separately test typed provider dispatch with both built-in and overridden registrations.

### 5. Give each responsibility a home

Move one cohesive responsibility per PR after its local tests are ready. A smaller parent file is useful only if the child can enforce its own invariants. Record a keep-together decision when extraction would require broad visibility, extra locks or a second source of truth.

- [ ] **5.1 Explain host loading in execution order.** Q56, Q57, Q58 · [M1](comprehensive-rust-audit.md#m1-separate-lua-lookup-from-plugin-selection), [M3](comprehensive-rust-audit.md#m3-make-lua-installation-order-easy-to-read). Separate relative lookup and caching from spec expansion and dependency ordering. Keep one visible installer sequence and extract text helpers. Check caller-relative imports, missing dependencies, public Lua examples and rollback. Use the traversal to address repeated parameters.
- [ ] **5.2 Narrow host process access.** Q59 · [M2](comprehensive-rust-audit.md#m2-keep-one-registration-transaction-and-narrow-the-process-api). After 3.2 and 3.6, centralize registration, callback lookup, exit removal and shutdown. Verify failed setup leaves no partial look and retirement releases callbacks. Preserve the single registration transaction.
- [ ] **5.3 Separate terminal state from scheduling.** Q60, Q61, Q62, Q63 · [M4](comprehensive-rust-audit.md#m4-give-notices-and-completions-explicit-owners-inside-terminalcore), [M5](comprehensive-rust-audit.md#m5-keep-terminal-scheduling-visible-and-extract-bounded-work). After 4.5 and 4.10, group notice accounting and completion resets. Extract hook validation and theme transitions separately. Keep scheduling, EOF drain, suspension and cleanup visible. Test save failure, session switching, theme rollback, resize and late replies.
- [ ] **5.4 Separate layout from presentation.** Q64, Q65, Q66, Q67, Q68 · [M6](comprehensive-rust-audit.md#m6-share-geometry-between-composer-editing-and-rendering), [M7](comprehensive-rust-audit.md#m7-isolate-diff-calculation-and-capture-output), [M8](comprehensive-rust-audit.md#m8-separate-view-interpretation-from-focus-and-status-policy). Share composer geometry with caret navigation. Isolate edit-script calculation and capture behavior independently. After 4.11, separate view interpretation and status rendering from focus and cache policy. Compare writer traces, pointer hits on cache reuse and scrollback. Retain upstream attribution.
- [ ] **5.5 Isolate client adapters.** Q69 · [M9](comprehensive-rust-audit.md#m9-separate-client-adapters-from-lifecycle-decisions). After 4.7–4.8, move the headless session port first. Review help, CLI parsing and authentication coordination as separate cuts. Keep VM retirement, route publication and rollback under their existing owners. Test busy switching, failed selection, help and shutdown.
- [ ] **5.6 Separate history, storage and representations.** Q70, Q71, Q72 · [M10](comprehensive-rust-audit.md#m10-separate-history-reads-from-inbox-ordering), [M11](comprehensive-rust-audit.md#m11-give-storage-mechanics-and-wire-representations-a-private-home). After 2.3 and the relevant changes in 4.1–4.5, isolate bound history reads, filesystem storage and data conversions independently. Keep inbox ordering and save barriers together. Check old views, reopen, failed final saves, public imports and serialized fixtures.
- [ ] **5.7 Keep protocol decisions visible.** Q73, Q74 · [M12](comprehensive-rust-audit.md#m12-shorten-provider-completion-validation-within-its-adapter), [M13](comprehensive-rust-audit.md#m13-keep-one-dispatch-path-and-isolate-code-mode-bindings). After 4.6, separate provider completion checks within the adapter. After 3.3–3.4, isolate JS binding setup within the existing context lifetime. Keep dispatch checks shared and child settlement with cleanup. Test malformed envelopes, cancellation and child failure.
- [ ] **5.8 Retain test discovery.** Q75, Q76 · [M14](comprehensive-rust-audit.md#m14-organize-tests-by-behavior-without-losing-discovery). Move oversized test groups alongside their settled owners in separate test-only PRs. Keep shared private fixtures reachable. Compare test names per binary with `cargo test --locked --features bench -- --list` before and after. Account for renames and run the suite layout checks.

## Prevent regressions throughout delivery

The [tested profile](comprehensive-rust-audit.md#clippy-policy) is the source of rule names, counts and thresholds. Keep the current CI warning gate active. Run candidate rules at warning level while resolving their backlog. Fold local cleanup into the owning PR when it serves the same change. Enable each rule in its scheduled policy PR after clearing the remaining diagnostics. Review the resulting diff for hidden costs such as added boxing or lost parallelism.

| Checkpoint | Proposed change | Acceptance |
| --- | --- | --- |
| Start | Add the [exception policy](comprehensive-rust-audit.md#exception-policy) to [AGENTS.md](../../AGENTS.md). Add closed-domain parsing, exhaustive nested decisions, narrow ownership and file growth guidance to [src/AGENTS.md](../../src/AGENTS.md). Enable the seven clean rules in stage 1. | Ask which parser, handler, help entry or test would be missed if one case were added. Derive them from one owner when they represent the same set. Preserve open names and independent flags. Recheck all targets on the current branch. |
| During 1–3 | Stage 2 covers unsafe blocks, lock scope and both exception rules. Review existing allowances by component, then deny `allow_attributes` and `allow_attributes_without_reason`. | Verify bare allowances, reasonless expectations and stale expectations fail. Inspect inner allowances and policy overrides in review. No suppression solely to pass CI. |
| During 3–4 and after moves | Prepare locally during 3–4 and enable via Q79–Q81 once the prerequisites are in the branch history. Stages 3–5 cover types, ownership and async work. Apply the [selective checks](comprehensive-rust-audit.md#rules-to-run-selectively) to touched subsystems, especially remote output, Lua exports and transition matches. | Keep the seven-argument threshold. Investigate futures above 32 KiB. Explain retained ownership, cancellation or API exceptions at the item. |
| Pilot early, enforce last | Q82 can follow Q02. Q83 closes the queue. Stage 6 checks function size at 180 Clippy lines. Pilot an advisory file report using the [ledger methodology](rust-audit-coverage.md#structural-screening). | Report crossings of 1,000 implementation lines, growth above 1,500 and new functions exceeding 200 physical lines. Above 2,500 ask for a split or rationale. Compare both revisions with the same parser and show tests separately. |

## Tracking and completion

### Coordinator state

The coordinator owns [rust-audit-progress.md](rust-audit-progress.md) at `.worktrees/idiomatic-rust-review/docs/research/rust-audit-progress.md` relative to the main checkout. Keep this local file with the plan and out of implementation commits. Preserve both before retiring the planning worktree. Only the coordinator edits progress. Workers receive the current scope, allowed files, invariants and checks, then return their diff summary, test evidence and open questions.

1. **Resume from disk.** Read the resume section and current record. Open the linked brief from the current progress row. Read its queue entry, task, findings, [coordinator instructions](#sonnet-and-haiku) and relevant repository guidance. Load older records only for dependencies or unresolved decisions. Use `git worktree list` to locate the checkout. If it exists, inspect `git status --short --branch`, the diff including staged changes, and `git rev-parse HEAD`. For a tracked stack check `gh stack view`, then confirm the relevant PR bases, heads, checks and merge state on GitHub. Check for a running worker before assigning another.
2. **Resolve discrepancies first.** Git and GitHub establish what actually happened. Preserve unfinished edits, recover missing PR links and update stale entries before proceeding. If the base or head changed, mark affected review and test results stale until reverified. If a worker stopped mid-edit, inspect the changes before resuming. Never infer merge permission from a saved status.
3. **Save before delegation and after each milestone.** Record the ID, owner, worker session, base and head, scope, baseline and exact next action. Update the same record after implementation, independent review, tests, push, CI, rebase, merge or a blocker. Record the parent SHA and changed paths for an uncommitted worker diff. Keep worker results separate from Sonnet’s verification of the committed SHA and GitHub CI. Include commands, selected test counts and actual outcomes. New edits invalidate previous results for the changed tree. Save before a handoff, planned pause or context compaction. Keep the resume section current even when a step fails.
4. **Advance without losing open PRs.** Use `queued`, `working`, `review`, `CI pending`, `awaiting merge` or `blocked` on unchecked rows. After review and passing local and CI checks, link the PR, move its record to the history section and select the next eligible ID in checkpoint order. An open predecessor can satisfy a dependency in the same stack. Keep blocked items visible with the decision or experiment needed to resume.
5. **Check off verified outcomes.** For each merged PR, verify the squash SHA and mark its row `[x]` with the PR link and `merged`. For a reviewed closure without code, use `[x]` with `closed by evidence` and link the rationale. Leave deferred work unchecked. Reopen affected rows and tasks after a revert. Reconcile the task checklist at every checkpoint.

### GitHub tracking and verification

Use one parent tracking issue when the plan is adopted. Publish the checkpoint order, queue dependencies and milestone summaries there. Keep worker sessions, local recovery notes and the next action in the progress file. For each ready task, open one linked issue with the relevant audit evidence, PR boundaries and acceptance cases. Record policy PRs directly on the parent. The research files are local, so include the substance of the task and use source links pinned to the reviewed commit in GitHub issues. Assign a person and link the PRs there. Keep the audit tied to its snapshot. Use symbols to relocate evidence after moves. If a regression appears, revert the smallest affected PR through review, retain the reproducer and reopen the task. The [repository workflow](../../AGENTS.md) governs branch, PR, CI and merge steps.

- **Ready** means someone has confirmed the current source path, dependencies and expected behavior. For a policy choice such as broken pipes or output limits, record the decision and user-visible consequence before implementing it.
- **In review** means the PR shows the pre-change failure or baseline, the new result, affected contracts and remaining risk. For scaling claims include work or retention counts. For mechanical moves compare behavior and test discovery.
- **Done** means each linked item has a merged fix or a reviewed rationale with evidence for keeping the existing behavior. An unconfirmed risk stays open with the next experiment. Track deferred work separately and leave its box unchecked.

### Shared checks

Use the [test guide](../design/testing.md) for the affected suite. Match filters against the test list and confirm the intended tests actually ran. For documentation-only changes check links and whitespace. For Rust and lint changes the implementer runs focused tests and all four checks below on the final working tree, then Sonnet verifies the committed head. After committing, also check whitespace across the layer with `git diff --check HEAD^ HEAD` for a single commit or use the recorded parent and tip for multiple commits. For CI-only changes run the relevant workflow tests and whitespace checks.

```sh
git diff --check
cargo fmt --check
cargo clippy --locked --offline --all-targets --features bench -- -D warnings
cargo test --locked --offline
```

Until Q03 is in the branch history, record the inherited color setting and repeat color-dependent failures with `NO_COLOR` unset. Preserve the original failure in the PR evidence. If the failure is inherited, Sonnet can move Q03 forward after verifying its dependencies. Rerun the blocked PR with the fixture fix in its ancestry. Use scripted models only. Run applicable platform checks and `stylua --check .` when Lua changes. For visible terminal changes include the required screenshots and scenarios. Update design docs, user guidance and public Lua examples when their contracts change.

Close the parent only after reconciling all 78 linked items, all six lint stages, both guidance files and the file-size pilot against merged PRs or explicit decisions. Re-run the candidate profile on the final revision. A clean Clippy run alone cannot establish correct shutdown, durable history or bounded work.

## Implementation briefs

Use the active ID from the [progress file](rust-audit-progress.md#pr-checklist) to jump directly to one brief. The [queue](#pr-queue) owns dependencies and proposed titles. The [task checklist](#task-checklist) owns acceptance criteria. Each brief adds starting files, the implementation boundary and focused commands. Read the matching source finding before choosing which files the worker may edit. Paths refer to the implementation checkout. Follow moved symbols, include affected callers and authorize new private modules explicitly.

The assignment indicates how much design work remains. For a guided PR, include the agreed decision in the prompt. If there is no decision yet, resolve it before delegating. Risk describes the consequences of getting the change wrong. **Low** covers isolated changes, **medium** covers observable behavior or shared callers and **high** covers lifetimes, stored data, shared contracts or workspace-wide effects. Sonnet can take over a worker assignment when the current source reveals a larger risk. Record the reason.

**Run every listed check plus the applicable [shared checks](#shared-checks).** For each Cargo test argument below, prepend `cargo test --locked --offline` and run it as a separate command. For example, `--lib remote::` means `cargo test --locked --offline --lib remote::`. A filter labeled **new** requires adding and discovering that test first. Run the new test against the original behavior before the fix when feasible. Re-list tests after module moves. Keep the cases from the brief even if a filter must change.

- **Inventory** means run `cargo test --locked --offline --features bench --lib --bins --test agent --test ui --test plugins --test bench -- --list` before and after. Compare names by binary and run affected tests separately.
- **Lint probe** means use the [named rules for that stage](comprehensive-rust-audit.md#clippy-policy). Before changing settings, run `cargo clippy --locked --offline --all-targets --features bench -- -W clippy::RULE` with one warning flag per candidate. Inspect every diagnostic and record affected files before approving cleanup. Rerun with the CI warning gate after enabling the rules.
- **Documentation** means check changed local links and anchors, compare the two guides for conflicts and run `git diff --check`. **Size pilot** means run `(cd .github && python3 -B -m unittest test_rust_checks)` plus the new report fixtures against a known base and head.

The offline inventory was checked on audit revision `1b6cb09` and planning baseline `02f7666`. Existing filters matched tests on both revisions when listed with the bench feature. Q26 and Q33 deliberately add new unit filters. Test discovery does not establish that any future change passes.

### Group 1 · JSON delivery

#### Q07

**Close the JSON writer on early exit** · Sonnet · high risk · Task 2.1 · R3

`src/remote.rs` · `tests/json_session.rs`

Give `serve` responsibility for closing the `Outbox`. Wake an idle writer on failed attachment and dropped futures, explicitly close before normal drain, and keep `LAST_WORDS` for blocked external writes. Prove the consumer was waiting before triggering each exit.

Run `--lib remote::` · `--test agent json_session::`

#### Q08

**Report failed JSON delivery** · Sonnet · high risk · Task 2.1 · R1

`src/remote.rs` · `src/main.rs` · `tests/json_session.rs`

Trace `Pump::finish`, writer completion and serve to the one-shot exit status. Decide broken-pipe precedence before edits. Inject write, flush and join errors, retain earlier command failures and never retry a tool after lost output.

Run `--lib remote::` · `--test agent json_session::`

### Group 2 · Guidance and early CI

#### Q01

**Set Rust review and lint exception rules** · Guided Haiku · medium risk · Policy

`AGENTS.md` · `src/AGENTS.md`

Have Sonnet settle merge wording and which guide owns each rule. Add the squash and approval procedure, exhaustive closed-domain dispatch, size review and justified expectations. Forbid suppressions solely to pass CI. Leave lint levels for Q02 and Q77.

Run **Documentation**

#### Q02

**Enable the seven clean Clippy rules** · Haiku · low risk · Stage 1

`Cargo.toml`

In `[lints.clippy]` enable only the seven stage 1 rules from the audit after a clean probe on this parent. Preserve existing groups and priorities. Report any newly triggered rule for review before adding it.

Run **Lint probe**

#### Q82

**Report growth of Rust modules and functions** · Guided Haiku · medium risk · Size pilot

`.github/workflows/rust.yml` · `.github/rust_checks.py` · `.github/test_rust_checks.py`

Sonnet chooses a shared parser and report location. Compare base and head consistently, separating tests and generated code. Report 1,000-line crossings, growth above 1,500, rationale above 2,500 and new functions over 200 physical lines. Test renames and unchanged files. Preserve required CI results.

Run **Size pilot**

### Group 3 · Offline fixtures and benchmark

#### Q03

**Isolate color and editor environment fixtures** · Guided Haiku · medium risk · Task 1.1 · X1 X5

`src/frontend/writer.rs` · `tests/themes.rs` · `tests/external_editor.rs` · `tests/support/loopback.rs` · `tests/running_tool_rows.rs`

Sonnet identifies which fixtures need child processes. Isolate the image and truecolor assertions, quote paths in `Fixture::editor` and related launchers. Run with `NO_COLOR` set and unset and a `TMPDIR` containing an apostrophe. Keep shared process state unchanged.

Run `--lib writer::` · `--test ui themes::` · `--test ui external_editor::` · `--test ui running_tool_rows::`

#### Q04

**Synchronize MCP fixtures on observed events** · Guided Haiku · medium risk · Task 1.2 · X2

`tests/support/mcp.rs` · `tests/nested_tools.rs`

Agree on the notification primitive before editing. In `FakeMcpHandle` subscribe before checking counts, publish after recording calls and cancellation, and retain a deadline. Force both event orders without sleeps or cloning the notification list.

Run `--test agent nested_tools::`

#### Q05

**Shut down loopback provider fixtures** · Guided Haiku · medium risk · Task 1.2 · X3

`tests/support/fixture_provider.rs` · `tests/support/loopback.rs` · `tests/session_launch.rs` · `tests/program_terminal.rs` · `tests/plugin_sessions.rs` · `tests/json_session.rs`

Map `FixtureProvider::start` and `Endpoint::start` owners first. Retain a shutdown handle through the last request, wake idle listeners and join workers without hanging on an active socket. Check early test exit and all remaining callers.

Run `--test agent session_launch::` · `--test agent program_terminal::` · `--test agent plugin_sessions::` · `--test agent json_session::`

#### Q06

**Release redraw benchmark inputs between looks** · Haiku · low risk · Task 1.3 · X4

`tests/tool_row_bench.rs`

In `cost_of_a_redraw` keep the formatted `String` inside each look iteration. Borrow it in the call tuples instead of leaking it. Compare all looks and both tool cases against the parent with identical iteration counts and timing boundaries.

Run `--features bench --test bench tool_row_bench::cost_of_a_redraw -- --ignored --nocapture`

### Group 4 · Plugin updates

#### Q09

**Preserve concurrent plugin updates** · Sonnet · high risk · Task 2.2 · G1

`src/plugins.rs` · `src/extensions/settings.rs` · `src/main.rs` · `src/headless.rs` · `tests/plugin_install.rs`

Guard `Manager::each` and clean from snapshot through publication across processes. Use exclusive per-operation staging and a bounded wait. Verify two writers, cleanup on failure, symlink targets and internal parallelism without touching real checkouts.

Run `--lib plugins::` · `--test agent plugin_install::`

#### Q10

**Dispatch clean explicitly** · Haiku · low risk · Task 2.2 · G2

`src/plugins.rs` · `tests/plugin_install.rs`

Parse command actions once into an enum. Attach the optional repository only to `Update` and explicitly dispatch `Clean`. Keep `ACTIONS`, completion and diagnostics aligned. Prove an unknown verb cannot reach `Manager::clean` using a temporary checkout.

Run `--lib plugins::` · `--test agent plugin_install::`

### Group 5 · Fork and history validation

#### Q11

**Reject duplicate call IDs at fork boundaries** · Sonnet · high risk · Task 2.3 · S10

`src/store.rs` · `src/rewind.rs` · `tests/extensions_storage.rs`

Decide context recovery separately from fork validity. Make `CallTracker::observe_assistant` remember duplicate insertion failure even after one matching result. Exercise `LuaSessionBackend::fork` through rewind and prove no backend write on an invalid cut.

Run `--lib store::` · `--test agent extensions_storage::`

#### Q12

**Index tool call pairing** · Haiku · medium risk · Task 2.3 · S9

`src/prepare.rs`

Index borrowed IDs in `check_call_pairs` and retain original order for missing replies. Reset at the reply boundary. Test out-of-order answers, duplicate calls and results, ID reuse across replies and the first diagnostic on malformed input.

Run `--lib prepare::`

#### Q33

**Respect the prompt search record limit** · Haiku · low risk · Task 4.3 · S11

`src/prompt_history.rs`

Clamp the last `saved_prompts` page to the remaining scan budget. Add a recording backend test showing that only 16 positions are requested after 9,984 of 10,000. Preserve newest-first order, directory scope and early exit on enough matches.

Run **new** `--lib prompt_history::` · `--lib headless::`

### Group 6 · Dispatch and extension retirement

#### Q15

**Route progress to the dispatching turn** · Sonnet · high risk · Task 3.1 · C1

`src/agent_loop.rs` · `src/contracts.rs` · `src/tools.rs` · `src/tools/files.rs` · `src/headless.rs` · `tests/tracing_spans.rs`

Replace shared reporter installation in `run_with` with a dispatch-scoped reporter inherited by `child_context`. Inventory trait implementations and update all callers together. Interleave two sessions sharing `CheckedTools`, drop one run and verify nested progress stays with its turn.

Run `--test agent tracing_spans::` · `--test agent nested_tools::`

#### Q16

**Capture generation and cancellation together** · Guided Haiku · high risk · Task 3.2 · C5

`src/runtime.rs` · `src/prepare.rs` · `src/extensions/host.rs` · `src/headless.rs`

Sonnet specifies the `GenerationState` snapshot API and paired readers. Capture epoch and cancellation token under one lock and release before awaiting. Preserve single-field reads and admission checks. Force retirement between capture and dispatch.

Run `--lib runtime::` · `--test agent extensions_storage::`

#### Q17

**Wake extension waits on retirement** · Sonnet · high risk · Task 3.2 · E2

`src/extensions/host/waits.rs` · `src/runtime.rs` · `src/frontend/loop.rs`

Race `Loaded::wait_changed` against retirement using Q16. Distinguish changed from retired in `telling_waits`, register before checking and ensure an obsolete host cannot rearm a hot loop. Force both notification orders and idle retirement.

Run `--lib runtime::` · `--test agent extensions_storage::`

#### Q18

**Cancel displaced picker loads** · Sonnet · high risk · Task 3.2 · E1

`src/extensions/host/pick.rs` · `src/frontend/core/pick.rs` · `src/frontend/ui.rs` · `src/runtime.rs` · `tests/plugin_picker.rs`

Assign one abort handle per pending tab to the picker owner. Cancel on displacement and close while retaining reply-ID validation. Force a late result, observe callback cancellation and confirm an unrelated tab remains active.

Run `--test ui plugin_picker::` · `--lib runtime::`

#### Q19

**Poll the existing pinned callback** · Haiku · low risk · Task 3.2 · E5

`src/runtime.rs`

In the `OwnerCommand::Invoke` path poll the pinned `Pending` returned by `VmOwner::invoke` directly. Remove only redundant pinning. Preserve tracing, branch priority, cancellation on dropped replies and the existing owned future lifetime.

Run `--lib runtime::`

#### Q24

**Report incomplete process cleanup** · Sonnet · high risk · Task 3.6 · T2

`src/tools/shell.rs` · `src/extensions/process.rs`

Expose `kill_tree` scan exhaustion to async cleanup and preserve bounded `Drop` work. Exercise the exhaustion branch deterministically with an owned fixture tree or fake enumerator. Confirm extension retirement and shell cancellation report incomplete cleanup accurately.

Run `--lib shell::` · `--test agent background_work::`

#### Q26

**Apply the line limit across process reads** · Haiku · medium risk · Task 3.6 · E3

`src/extensions/process.rs`

Use the same UTF-8-safe splitter for complete and partial lines in `read` before emitting any piece. Feed `MAX_LINE` boundaries across chunks, multibyte scalars, CRLF and final unterminated text. Preserve remainder order and empty lines.

Run **new** `--lib extensions::process::` · `--test agent background_work::`

### Group 7 · Provider connections and discovery

#### Q13

**Validate connection settings before publication** · Guided Haiku · medium risk · Task 2.4 · P6

`src/providers/catalog.rs` · `tests/provider_tools.rs`

Agree on staging or a candidate copy. Publish `ConfiguredCatalog::add_connection_config` only after validating against existing and staged entries. A bad last model must leave aliases and earlier entries unchanged and allow a corrected retry.

Run `--lib providers::catalog` · `--test agent provider_tools::`

#### Q27

**Stop response reads at their byte limits** · Guided Haiku · high risk · Task 3.7 · P3 P5

`src/providers.rs` · `src/providers/transport.rs` · `src/providers/opencode_go.rs` · `src/providers/catalog/management.rs`

Sonnet specifies distinct policies. Stop `run_request` at the 64 `KiB` error prefix and keep Retry-After. In `HttpGoDiscovery::fetch` reject oversized declared and streamed bodies beyond 16 `MiB`. Test a pending tail, exact limits, cancellation and no partial publication.

Run `--lib providers::` · `--test agent provider_management::`

#### Q50

**Select Go protocols by variant** · Haiku · low risk · Task 4.17 · V9

`src/providers/opencode_go.rs`

Select an ordered `GoProtocol` directly in `GoModelSpec::from_discovery`. Remove the catch-all Messages choice. Exercise every supported recommendation, unknown preference, unsupported-only responses, fallback order and Chat-specific reasoning fields.

Run `--lib opencode_go::`

#### Q39

**Centralize built-in connection identities** · Guided Haiku · medium risk · Task 4.17 · V8

`src/main.rs` · `src/launcher/runtime.rs` · `src/providers/endpoints.rs`

Sonnet supplies a CLI, login and endpoint acceptance matrix. Unify canonical IDs in `BuiltinConnection` while retaining separate alias parsing at `normalize_provider` and configuration boundaries. Verify spelling variants, configured names, offline reservation and size overrides.

Run `--bin mote` · `--lib endpoints::` · `--test agent custom_endpoints::`

#### Q42

**Index model choices and revocations by identity** · Sonnet · high risk · Task 4.8 · H1 H2

`src/headless.rs` · `src/launcher/runtime.rs`

In `usable_models` separate full-key membership from address deduplication and preserve preference order. Replace `RuntimeState::logout_marks` scans with latest sequences by connection and account. Exercise both wildcard directions, independent accounts and routes captured before and after logout.

Run `--bin mote` · `--test agent provider_management::` · `--lib headless::`

### Group 8 · Terminal output and cleanup

#### Q25

**Reap timed-out tmux probes** · Guided Haiku · medium risk · Task 3.6 · R2

`src/frontend/terminal_modes.rs` · `src/terminal.rs`

Agree on the child owner and deadline path. Keep the `tmux_key_format` child handle across timeout, kill and reap on expiry. Test a local stalled probe, unavailable executable and normal output. Preserve startup fallback and terminal restoration.

Run `--lib terminal_modes::` · `--test ui terminal_controls::`

#### Q14

**Keep colliding image transfers distinct** · Sonnet · high risk · Task 2.5 · F2

`src/frontend/graphics.rs` · `src/frontend/writer.rs`

Separate content identity from terminal key assignment across `graphics::place` and `RatatuiSink::send_images`. Define the live mapping lifetime before allocation. Force collisions, repeat an image and rebuild without overwriting existing scrollback transfers.

Run `--lib graphics::` · `--lib writer::`

#### Q46

**Reuse decoded preview images** · Guided Haiku · medium risk · Task 4.12 · F3

`src/images.rs` · `src/frontend/graphics.rs`

Sonnet defines which prepared results may carry decoded pixels. Reuse the validated decode in `graphics::place` only for unchanged encoded bytes. Compare orientation, resizing and JPEG paths, count decodes, and retain identical model bytes and placed pixels.

Run `--lib images::` · `--lib graphics::`

#### Q66

**Separate the capture sink from terminal output** · Haiku · medium risk · Task 5.4 · M7b

`src/frontend/writer.rs`

Move `CaptureSink` and trace recording to a private writer child. Re-export the existing public path, preserve trait defaults and attribution, and leave `RatatuiSink` diff logic alone. Compare commit and live traces for identical frames.

Run `--lib writer::` · `--test ui terminal_reflow::`

### Group 9 · MCP login and commands

#### Q23

**Keep replacement sign-ins active** · Guided Haiku · high risk · Task 3.5 · T4

`src/tools/mcp/hub.rs` · `src/tools/mcp/oauth.rs`

Sonnet defines registration identity and conditional removal. Scope cleanup in `McpHub::login` to the matching attempt. Start two logins and end the first by success, error and drop. The replacement must remain usable in each case.

Run `--lib mcp::` · `--test agent mcp_startup::`

#### Q54

**Derive help and completion from actions** · Haiku · low risk · Task 4.18 · V10

`src/commands.rs` · `src/tools/mcp/hub.rs` · `src/frontend/core/mcp.rs`

Let `Action` own ordered verb spellings for parsing, help and completion. Keep the login URL form and state-dependent picker separate. Verify all six verbs, error text and completion order. Leave picker presentation alone.

Run `--lib commands::` · `--lib mcp::hub::`

### Group 10 · Code Mode and cancellation

#### Q20

**Settle Code Mode waits when a child exits** · Sonnet · high risk · Task 3.3 · T5

`src/tools/codemode.rs` · `tests/nested_tools.rs`

Trace `ToolBinding::admit` through `invoke_child` and resolver removal. Guarantee exactly one settlement per admitted call on task failure while JS waits. Preserve unknown effects after dispatch, isolate JS handles and drain unawaited children. Force abnormal exit and cancellation.

Run `--lib codemode::` · `--test agent nested_tools::`

#### Q21

**Move collected script output at teardown** · Haiku · low risk · Task 3.4 · T1a

`src/tools/codemode.rs`

At `run_on_blocking_thread` teardown take the collected output once after all callback writers finish. Keep ordering, separators and success and error text byte-identical. Leave output limits untouched.

Run `--lib codemode::` · `--test agent nested_tools::`

#### Q22

**Bound retained Code Mode output** · Sonnet · high risk · Task 3.4 · T1b

`src/tools/codemode.rs` · `tests/nested_tools.rs`

Record the approved byte limit, inclusion of return values and overflow response first. Enforce it in `record_output_value` and final assembly. Test exact limits, multibyte overflow, repeated prints, oversized returns and failure output. Document the user-visible rule.

Run `--lib codemode::` · `--test agent nested_tools::`

#### Q28

**Reuse stable cancellation waits** · Sonnet · high risk · Task 3.8 · C2

`src/contracts.rs` · `src/providers.rs` · `src/providers/shared_crate.rs` · `src/tools/codemode.rs` · `src/extensions/process.rs` · `src/extensions/host.rs`

Inspect each of the five select loops. Only hoist `CancelToken::cancelled` when the token is stable and cancellation exits the loop. Pin once and poll by mutable reference. Count constructions per loop and test simultaneous readiness without changing priority.

Run `--lib providers::` · `--lib codemode::` · `--test agent extensions_storage::`

### Group 11 · Lint exceptions and locks

#### Q77

**Require justified Rust lint exceptions** · Sonnet · high risk · Stage 2

`Cargo.toml`

Review actual unsafe preconditions and existing exceptions at every diagnostic. Enable `undocumented_unsafe_blocks` and deny `allow_attributes` plus `allow_attributes_without_reason`. Exercise bare allowances, missing reasons and stale expectations in a disposable external fixture with warnings denied. Inspect inner attributes separately.

Run **Lint probe**

#### Q78

**Check temporary lock lifetimes in matches** · Sonnet · high risk · Stage 2

`Cargo.toml`

For `significant_drop_in_scrutinee` identify each temporary guard, its required lifetime and lock order. Scope it explicitly only after checking cancellation and wakeups. Force contention and verify no new lock spans an await before enabling the rule.

Run **Lint probe** · `--lib runtime::` · `--lib session::`

### Group 12 · Session state, projections and storage

#### Q29

**Require an outcome on settled calls** · Sonnet · high risk · Task 4.1 · S5

`src/contracts.rs` · `src/session.rs` · `src/frontend/views.rs` · `src/frontend/render.rs` · `tests/tool_row_bench.rs`

Move `Outcome` into the settled `CallState` variant. Trace all `CallActivity` builders, merges, renderers and serialization. Keep preview independent. Test timing, unresolved filtering, malformed records and accepted wire round trips. Compile benchmark constructors too.

Run `--lib contracts::` · `--lib session::` · `--test agent json_session::`

#### Q30

**Make held input specific to follow-ups** · Guided Haiku · high risk · Task 4.1 · S7

`src/contracts.rs` · `src/session.rs` · `src/remote.rs` · `src/frontend/program_status.rs` · `src/frontend/ui.rs`

Sonnet fixes the `PendingInput` representation and external projection. Only follow-ups can be held. Derive readiness once for `pending_snapshot` consumers. Compare steering, released and held follow-ups across Lua, status and remote settlement with unchanged field names.

Run `--lib session::` · `--test ui program_status::` · `--test agent json_session::`

#### Q31

**Use the accepted reply for completion** · Guided Haiku · medium risk · Task 4.2 · S4 A1

`src/agent_loop.rs` · `src/contracts.rs` · `src/session.rs`

Confirm `ActiveTurn::record` returns an accepted assistant entry. Destructure that record in `run_inner`, retain its position, move calls and use proposal text only when needed. Match Done and both Feedback paths exhaustively. Verify save rejection and pre-accept trace counts.

Run `--lib agent_loop::` · `--test agent turn_events::`

#### Q32

**Bound retained history independently of prompt cost** · Sonnet · high risk · Task 4.3 · S6 S8

`src/session.rs` · `src/headless.rs` · `src/prepare.rs` · `src/contracts.rs`

Clarify the fixed bound of `Session::live_view` and audit refresh callers. Set a retained-byte policy for `RecordCache` separately from prompt estimation. Include thinking and replay without serializing every entry. Measure repeated reads, oversized records, eviction and old views.

Run `--lib prepare::` · `--lib session::` · `--test agent context_usage::`

#### Q34

**Index child calls and completed parents** · Guided Haiku · medium risk · Task 4.4 · S2 S3

`src/session.rs`

Sonnet defines ordering and cycle behavior for `InboxState::descendant_ids` and `attach_children`. Use a borrowed parent index and visited set, then preserve first-report order. Use borrowed membership against `recorded_parents`. Count visits on deep and wide trees and reject late reports.

Run `--lib session::` · `--test agent tracing_spans::`

#### Q35

**Project records directly for consumers** · Sonnet · high risk · Task 4.5 · S1

`src/contracts.rs` · `src/remote.rs`

Write a field matrix for store, model and remote first. Project `MessageData` and `shown_record` directly and borrow `saved_user_text` on serialization. Preserve shell projection, store replay, model replay and existing omission of private fields per consumer. Compare exact fixtures.

Run `--lib contracts::` · `--test agent tail_message_wire::` · `--test agent json_session::`

#### Q70

**Isolate captured history reads** · Guided Haiku · high risk · Task 5.6 · M10

`src/session.rs`

Sonnet fixes the capture and read interface before extraction. Move `AcceptedHistory` and `BoundView` into a private child. Retain acceptance, acknowledgements, held replies, final drain and dispatch in `inbox_task`. Verify fixed old views after appends and a failed final save.

Run `--lib session::` · `--test agent extensions_storage::`

#### Q71

**Isolate filesystem byte storage** · Haiku · medium risk · Task 5.6 · M11a

`src/store.rs`

Move `FileByteStore`, append locking and counters behind `ByteStore` into `store/file.rs`. Preserve public paths. Keep fork validation and Lua policy in the parent. Test concurrent append, failed fork, reopen and counter continuity.

Run `--lib store::` · `--test agent extensions_storage::`

### Group 13 · Provider response handling

#### Q37

**Make stream finalization terminal** · Sonnet · high risk · Task 4.6 · P1

`src/providers.rs` · `src/providers/chat_completions.rs` · `src/providers/openai.rs` · `src/providers/shared_crate.rs` · `src/launcher/runtime.rs`

Inventory decoder impls and mocks. Make `DecodeSession::finish` and `AnthropicStreamTranslator::finish` terminal and share the final delivery path with push. Exercise valid and premature EOF per adapter, preserving Chat Completions behavior, `early_eof` classification and single delivery.

Run `--lib providers::` · `--test agent provider_tools::` · `--bin mote`

#### Q38

**Index validated names and call IDs** · Haiku · low risk · Task 4.6 · P4

`src/providers/openai.rs` · `src/providers/chat_completions.rs`

Use membership sets for tool names and completed call IDs in both encoders and validators. Borrow fragment identifiers where valid. Keep output vectors ordered, preserve diagnostic precedence and avoid a common wire encoder. Test duplicates and normal declaration order.

Run `--lib openai::` · `--lib chat_completions::`

#### Q40

**Encode effort routes and restored defaults** · Sonnet · high risk · Task 4.7 · P2 C3

`src/providers.rs` · `src/effort.rs` · `src/prepare.rs` · `src/headless.rs` · `src/runtime.rs`

Replace `EffortRoute` tag combinations with data-bearing cases. Keep configured identity and Go catalog data. Separate fallible explicit resolution from infallible restored resolution across all callers. Verify warnings, unknown support and fallback order against each route.

Run `--test agent effort_contract::` · `--test agent effort_routes::` · `--test agent reasoning_effort::`

#### Q73

**Separate OpenAI completion checks** · Guided Haiku · medium risk · Task 5.7 · M12

`src/providers/openai.rs`

Sonnet fixes validation order and ownership in `OpenAiSession::on_completed`. Extract fragment and completed-call checks using borrows. Preserve empty-output fallback, authoritative replay, diagnostic order and terminal transition. Test malformed envelopes and duplicate IDs.

Run `--lib openai::` · `--test agent provider_tools::`

### Group 14 · Tool lookup and dispatch

#### Q43

**Resolve names without duplicate registry work** · Guided Haiku · medium risk · Task 4.9 · T3 E4

`src/tools.rs` · `src/tools/mcp.rs` · `src/extensions.rs`

Agree on one precedence table. Index claimed names in `CheckedTools::resolved_tools`, avoid rebuilding schemas just for availability and drop redundant dedup after the set in `resolve_role`. Compare listing with dispatch, fresh discovery, replacement order and conflicts.

Run `--lib tools::` · `--test agent provider_roles::` · `--test agent nested_tools::`

#### Q49

**Parse display kinds once** · Guided Haiku · medium risk · Task 4.14 · V3

`src/extensions/host.rs` · `src/frontend/tool_presentation.rs`

Sonnet specifies the five `DisplayKind` variants and `ToolKind` conversion. Validate closed hints once. Keep generic names, qualified MCP calls and role resolution independent. Cover each hint, partial arguments and the unmasked unknown-tool behavior from PR #169.

Run `--test ui tool_display::` · `--test ui tool_presentation::` · `--test ui tool_describe::`

#### Q52

**Dispatch file edits explicitly** · Guided Haiku · medium risk · Task 4.16 · V6

`src/tools/files.rs`

Agree on a small native operation enum. Use it for `NativeTools::dispatch`, schema choice and explicit edit routing. Preserve listing order and the asynchronous shell path. Test every operation and prove unknown input cannot change a temporary file.

Run `--lib files::` · `--lib shell::`

### Group 15 · Terminal state and scheduling

#### Q36

**Move owned snapshots and completion data** · Haiku · medium risk · Task 4.5 · F4

`src/frontend/core.rs`

Move owned `Snapshot` fields after identity checks in `TerminalCore::attach_with`. Borrow the first candidate before moving `apply_completion` data and take only a matching pending invocation. Test a newer same-attempt preview, stale completion and missing arguments.

Run `--lib core::` · `--test ui stream_position::`

#### Q44

**Keep record origin and phase typed** · Guided Haiku · medium risk · Task 4.10 · F5 F6

`src/frontend/core.rs` · `src/frontend/ui.rs`

Sonnet specifies the `RecordOrigin` and `Phase` mapping. Store only live tracker metadata in buffered records. Pass history explicitly to `print_record_styled` and format phase at display time. Preserve paging, arrival-time ownership and the active-turn working label.

Run `--lib core::` · `--test ui transcript_replay::` · `--test ui program_status::`

#### Q48

**Carry typed notice levels through replay** · Guided Haiku · high risk · Task 4.14 · V2

`src/extensions/host/ui.rs` · `src/extensions/host.rs` · `src/frontend/ui.rs` · `src/frontend/core.rs` · `src/frontend/core/reflow.rs`

Sonnet places `NoticeLevel` at the shared boundary and defines malformed replay handling. Parse Lua levels once, carry typed `PendingNotice` values and reuse the same wire spelling through persistence. Test invalid levels, native warnings and reopened history.

Run `--test ui notices::` · `--test ui transcript_replay::` · `--lib host::`

#### Q51

**Derive fixed hook and footer names from typed values** · Guided Haiku · medium risk · Task 4.15 · V4 V5

`src/extensions/host.rs` · `src/extensions/host/ui.rs` · `src/frontend/loop.rs` · `src/frontend/ui.rs`

Sonnet separates fixed `UI_SURFACES` from open tool-detail keys. Derive registration and lookup from the fixed set. Give `StatusField` one spelling map. Cover precedence, replacement, custom detail names, raw view areas, footer round trips and diagnostics without changing default layout.

Run `--test ui ui_hooks::` · `--test ui program_status::` · `--lib host::`

#### Q55

**Classify provider commands before dispatch** · Haiku · medium risk · Task 4.18 · V11

`src/frontend/core.rs` · `src/commands.rs`

Use existing command constants for one provider-command parser. Replace `is_provider_command` and duplicate fallback lists with exhaustive `submit_provider_command` dispatch. Test all built-ins, empty arguments, registered overrides, main-session restrictions and unknown names.

Run `--lib core::` · `--lib commands::`

#### Q60

**Give notice retention one owner** · Sonnet · high risk · Task 5.3 · M4a

`src/frontend/core.rs` · `src/frontend/core/reflow.rs`

Group `record_notice`, `trim_replay_notices`, acknowledgements, undrawn IDs and retained-byte accounting. Reconcile attachment and persistence together without changing queue order. Exercise bursts, failed saves, redraw, session switch and replay with pending notices.

Run `--test ui notices::` · `--test ui transcript_replay::` · `--lib core::`

#### Q61

**Centralize completion resets** · Guided Haiku · medium risk · Task 5.3 · M4b

`src/frontend/core.rs`

Map the valid completion states with Sonnet. Share the repeated reset logic used by draft edits and `apply_completion`. Keep simultaneously valid states representable. Test late replies after edits, selection changes and clearing the draft.

Run `--lib core::` · `--test ui composer_editing::`

#### Q62

**Separate hook loading from terminal scheduling** · Haiku · medium risk · Task 5.3 · M5a

`src/frontend/loop.rs`

Group `invoke_ui_callback`, `apply_ui_load` and style validation in one private helper module. Preserve owner-specific failure context and callback order. Leave the event selection and cleanup in `run_terminal_with_editor`. Exercise failed hooks, theme reload and resize.

Run `--lib loop_::` · `--test ui ui_hooks::` · `--test ui themes::`

#### Q63

**Group theme preview and rollback** · Guided Haiku · high risk · Task 5.3 · M5b

`src/frontend/loop.rs`

Sonnet maps theme preview, cancel and confirm transitions in `run_terminal_with_editor`. Extract the shared state and effects while keeping suspension, selection, EOF drain and cleanup in the outer loop. Test rollback during resize and editor return.

Run `--test ui themes::` · `--test ui external_editor::` · `--lib loop_::`

### Group 16 · Contract adapters and consumers

#### Q41

**Share fault categories and short labels** · Guided Haiku · medium risk · Task 4.7 · C4

`src/contracts.rs` · `src/extensions/host/failure.rs` · `src/frontend/render.rs` · `src/headless/connect.rs` · `src/remote/client.rs`

Choose the shared formatter location with Sonnet. Reuse `Fault::category` for Lua and move `fault_label` out of the renderer. Test all categories, plain labels, cause formatting, redaction and unchanged styled output. Keep presentation-specific context local.

Run `--lib contracts::` · `--lib render::` · `--test agent json_session::`

#### Q53

**Share tool status and scope spellings** · Haiku · low risk · Task 4.16 · V7

`src/contracts.rs` · `src/tools.rs` · `src/tools/codemode.rs` · `src/headless.rs`

Centralize `Status` and `ToolScope` spellings with exhaustive borrowed labels. Reuse them in traces, Lua filters, listings, listener output and token estimates. Compare every status with Serde output and keep the narrower child summary intact.

Run `--lib contracts::` · `--test agent tracing_spans::` · `--test agent nested_tools::`

#### Q72

**Isolate wire data conversions** · Guided Haiku · high risk · Task 5.6 · M11b

`src/contracts.rs`

Sonnet identifies the minimum visibility needed for `EntryData` through `ItemData`. Group conversions in one private child and retain explicit public paths. Compare wire fixtures and imports for all consumers. Stop if the move needs broad new visibility or a format change.

Run `--lib contracts::` · `--test agent tail_message_wire::` · `--test agent json_session::`

#### Q69

**Isolate the session port adapter** · Guided Haiku · medium risk · Task 5.5 · M9

`src/headless.rs` · `src/commands.rs` · `src/main.rs` · `src/launcher/runtime.rs`

Sonnet records separate keep or split recommendations for help, CLI and auth. Move only the `PersistentHeadless` `SessionPort` implementation into `headless/port.rs`. Preserve attachment, operation guard, rollback and publication order. Exercise failed route changes and mid-turn switching.

Run `--lib headless::` · `--test agent session_launch::` · `--test agent json_session::`

#### Q74

**Isolate JS binding installation** · Guided Haiku · high risk · Task 5.7 · M13

`src/tools/codemode.rs`

Sonnet sets the JS context and handle lifetime boundary in `run_on_blocking_thread`. Extract catalog and binding installation only. Keep resolver removal, cancellation and child joins together. Recheck failed and unawaited calls and output limits without additional shared ownership.

Run `--lib codemode::` · `--test agent nested_tools::`

### Group 17 · Lua host and its tests

#### Q56

**Isolate Lua module lookup and caching** · Guided Haiku · medium risk · Task 5.1 · M1a

`src/extensions/host.rs`

Sonnet fixes the private loader interface. Move `make_module_loader`, `install_mote_searcher` and `install_relative_cache` to `host/loader.rs`. Keep `load_inner` in control of setup. Test embedded and relative imports, package cache identity and tail calls. Leave `Spec` traversal in place.

Run `--lib host::` · `--test agent extensions_storage::`

#### Q57

**Group plugin spec traversal** · Guided Haiku · medium risk · Task 5.1 · M1b

`src/extensions/host.rs`

Agree on the resolved `Spec` interface. Move `process_spec_value`, `process_import` and `order_by_needs` to `host/spec.rs`. Keep expansion order, merged options, missing dependency diagnostics and failed setup isolation. Keep the dependency walk private.

Run `--lib host::` · `--test agent extensions_storage::`

#### Q58

**Separate text bindings from UI installation** · Haiku · medium risk · Task 5.1 · M3

`src/extensions/host.rs` · `src/extensions/host/ui.rs`

Extract only text and span bindings from `ui::install` into a private installer taking Lua and the target table. Preserve `make_mote_table` order and owner-sensitive closures. Verify public extension examples and invalid callback diagnostics.

Run `--lib host::` · `--test ui writing_extensions::`

#### Q59

**Narrow process registration access** · Sonnet · high risk · Task 5.2 · M2

`src/extensions/host.rs` · `src/extensions/process.rs`

Trace `spawn_process` through `process_listener`, removal and retirement. Give registration operations a narrow private owner without a new lock or strong cycle. Keep `PluginCtx` rollback and `apply_pending` atomic. If the child needs unrestricted `Shared` access, limit the move to listener and handle code.

Run `--test agent background_work::` · `--lib host::`

#### Q75

**Organize host and storage tests by behavior** · Guided Haiku · medium risk · Task 5.8 · M14a

`src/extensions/host.rs` · `tests/extensions_storage.rs` · `tests/suites/agent.rs`

Agree on a test-name map. Move host loading, looks, timers and storage cases by behavior. Preserve shared fixture visibility and register each new integration file once. Diff per-binary test lists against the parent, account for every rename and run moved cases.

Run **Inventory** · `--lib host::` · `--test agent extensions_storage::` · `--test agent suite_layout::`

### Group 18 · Rendering, layout and UI tests

#### Q47

**Clip footer text at grapheme boundaries** · Haiku · low risk · Task 4.12 · F7

`src/frontend/ui.rs` · `src/frontend/styled.rs`

Reuse `styled::truncate_spans` in `clip_footer_line` with no ellipsis and original alignment. Prefer changing the caller alone. Test joined emoji across styled spans, control sanitization and widths zero and one with right-aligned status present.

Run `--lib frontend::ui::` · `--lib styled::` · `--test ui program_status::`

#### Q45

**Limit row construction to visible output** · Sonnet · high risk · Task 4.11 · F8 F1

`src/frontend/views.rs` · `src/frontend/tool_presentation.rs` · `src/frontend/picker.rs`

Bound materialization in interpret, `lay_out` and `drawn_rows` while still validating hidden nodes. In `ModelPicker::styled_frame` compute the window before styling grouped rows. Compare narrow wrapping, action targets, selection and total counts. Measure constructed rows at fixed viewport size.

Run `--test ui view_layout::` · `--test ui tool_presentation::` · `--lib picker::`

#### Q64

**Share geometry between motion and painting** · Guided Haiku · medium risk · Task 5.4 · M6

`src/frontend/composer.rs` · `src/frontend/styled.rs`

Define one private `Layout` and viewport interface for cursor motion and `styled_frame`. Retain draft mutation and undo in Composer. Test wide and combining glyphs, multiline clipping, menus and round trips between click position and caret.

Run `--lib composer::` · `--test ui composer_appearance::` · `--test ui composer_editing::`

#### Q65

**Isolate edit script calculation** · Haiku · low risk · Task 5.4 · M7a

`src/frontend/tool_presentation.rs`

Move `line_diff`, `myers_ops` and their edit types to a private child. Preserve exports and leave record pairing, clipping and styles with presentation. Compare repeated lines, empty edits and bounded windows using identical inputs.

Run `--lib tool_presentation::` · `--test ui tool_presentation::`

#### Q67

**Separate tree layout from focus management** · Guided Haiku · medium risk · Task 5.4 · M8a

`src/frontend/views.rs` · `tests/view_layout.rs`

Have Sonnet fix the coordinate contract for interpret and `lay_out`. Move tree layout and target calculation together. Keep final offsets, focus repair, action dispatch and caching in `ViewManager::update`. Test cache hits and misses with leading gaps and hidden rows.

Run `--lib views::` · `--test ui view_layout::`

#### Q68

**Separate status formatting from the UI bridge** · Haiku · medium risk · Task 5.4 · M8b

`src/frontend/ui.rs`

Move `StatusPresentation` parsing, `render_status_frame` and `clip_footer_line` into a private child with existing exports. Keep `UiBridge` state in the parent and reuse Q47 and Q51 behavior. Exercise narrow graphemes, status hook failures and both field forms.

Run `--lib frontend::ui::` · `--test ui program_status::` · `--test ui ui_hooks::`

#### Q76

**Organize terminal tests by behavior** · Guided Haiku · medium risk · Task 5.8 · M14b

`src/frontend/core.rs` · `tests/terminal_geometry.rs` · `tests/suites/ui.rs`

Agree on a test-name map for `TerminalCore` and geometry. Preserve fixture sharing and register each new integration file once. Compare names by binary, check intentional renames and run moved cases. Leave assertions on user-visible behavior intact.

Run **Inventory** · `--lib core::` · `--test ui terminal_geometry::` · `--test agent suite_layout::`

### Group 19 · Remaining lint stages

#### Q79

**Check type complexity and exhaustive choices** · Sonnet · high risk · Stage 3

`Cargo.toml`

Recount `type_complexity`, `too_many_arguments`, `option_option` and `match_wildcard_for_single_variants`. Resolve by owner with named domain cases or explicit arms. Keep the threshold at seven. Reject cosmetic aliases and parameter bags that hide dependencies.

Run **Lint probe**

#### Q80

**Check unnecessary copying and ownership transfers** · Sonnet · high risk · Stage 4

`Cargo.toml`

Audit `redundant_clone`, `needless_pass_by_ref_mut`, `ref_option` and `needless_pass_by_value` at callers and callees. Check thread and task boundaries, stored ownership and fixture concurrency. Reject extra allocations or serialization introduced only to silence diagnostics.

Run **Lint probe**

#### Q81

**Check async work and return shapes** · Sonnet · high risk · Stage 5

`Cargo.toml` · `clippy.toml` (create if absent)

Set `future-size-threshold` to 32768 in `clippy.toml`. Review `unused_async`, `unnecessary_wraps` and `large_futures` against actual future sizes, trait signatures, cancellation and error semantics. Recheck containing futures before approving indirection.

Run **Lint probe**

#### Q83

**Check long functions and verify the Rust profile** · Sonnet · high risk · Stage 6

`Cargo.toml` · `clippy.toml` (create if absent)

Set `too-many-lines-threshold` to 180 in `clippy.toml`. Review `too_many_lines` by responsibility, retaining coherent ordered loops. Recount all 23 rules and compare the final module inventory with the audit. Reconcile every open finding, exception and size decision before closure.

Run **Lint probe** · **Inventory**
