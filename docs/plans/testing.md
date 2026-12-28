# Testing Mote, its Lua plugins and GitHub CI

**Audit complete · Implementation proposed · 2026-12-27** · `b0af240` · [Architecture](../design/architecture.md) · [Extension host](../design/extension-host.md) · [Offline tests](../decisions/0080-offline-model-tests.md)

A change to an optional look can break a test of provider sign-in. Meanwhile a plugin can make an extra model request and its test still passes. **Separate what the core promises from what each plugin does, and require both to pass in CI.** Start with the tests that can pass for the wrong reason. Keep the existing Cargo grouping until measurements justify changing it.

## Evidence

### Local baseline

macOS arm64, `rustc 1.97.0-nightly (d7f14d3d8 2026-05-15)`, dev profile, cached dependencies. One full run took **80.8 s**. Cargo reported **45.2 s** building 7 dirty units with 401 fresh. Test harnesses reported **29.77 s** of execution in total. These figures measure different parts of the command, not a clean build or a predicted saving.

| Target | Passed | Ignored | Build | Tests |
| --- | ---: | ---: | ---: | ---: |
| Library tests | 891 | 0 | 39.0 s | 3.24 s |
| Binary tests | 28 | 0 | 9.3 s | 1.06 s |
| `agent` | 238 | 1 | 17.8 s | 5.77 s |
| `ui` | 538 | 5 | 25.4 s | 19.70 s |
| `bench` | 0 | 7 | 8.3 s | 0 s |

**1,695 passed, 13 ignored, none failed.** Build times overlap. The [Cargo manifest](../../Cargo.toml) disables automatic integration targets. The 86 top-level test files are modules in [agent](../../tests/suites/agent.rs) (32), [ui](../../tests/suites/ui.rs) (48) and [bench](../../tests/suites/bench.rs) (6). Combining source files won't remove any links.

```sh
cargo test --offline --locked --no-fail-fast --timings --quiet
# Separate profiling run, nightly libtest only. Repeat for agent.
cargo test --offline --locked --test ui -- -Z unstable-options --format json --report-time --show-output
```

In the second run, [transcript spacing](../../tests/transcript_spacing.rs) accounted for **80.99 of 125.58 s** of summed UI test durations (64%). These tests run in parallel. This is not 81 seconds of wall time. One [editor test](../../tests/editor_plugins.rs) ran all 290 [Vim cases](../../plugins/vim/tests/keys.lua) through the host and composer in 1.26 s. No model was needed.

### GitHub Actions

The only [workflow](../../.github/workflows/rust.yml) runs one Ubuntu job on pushes and pull requests. It fetches locked dependencies in a networked preparation container. Formatting and tests run with Docker `--network none`, `CARGO_NET_OFFLINE=true`, `CARGO_INCREMENTAL=0` and executable tmpfs for `/tmp`. Checkout does not persist credentials. Keep these properties. Cargo's `--offline` alone doesn't prevent a test making a network request.

| Observed run | Elapsed from start to last update | What happened |
| --- | ---: | --- |
| [`b0af240`](https://github.com/Prometheus1400/Mote/actions/runs/52182815179) | 2m 46s | Dependency cache hit (~338 MiB). Preparation 34 s, restore 3 s, offline checks 118 s. Same full-suite counts as local. UI took 29.65 s. |
| [`9eb2e08`](https://github.com/Prometheus1400/Mote/actions/runs/52181066748) | 4m 58s | Cache miss. Cargo reported 2m 07s for the first build and 49.88 s for the second. Different revision and test count, not a controlled cache comparison. |

Ten of the twelve latest `main` runs through `b0af240` passed. The failures were a [shell reporting `Terminated`](https://github.com/Prometheus1400/Mote/actions/runs/52178258406) and a [child writer exiting unsuccessfully](https://github.com/Prometheus1400/Mote/actions/runs/51999229291). Both tests have since changed (`de4d314`, `33bff4b`). Keep the platform and subprocess checks. This sample doesn't establish a flake rate.

The workflow runs `readme_turn::` before the full suite. On the cache hit, the first build took 27.93 s, the three tests took 0.00 s and the next build took 36.48 s. The first build also produces artifacts used by the second. Removing it won't necessarily save 28 s. More importantly, a failing `agent` target can prevent `ui` from running, as the shell failure did.

At audit time GitHub reported `main` unprotected, with no required checks or matching branch rules. The pull-request run query returned no runs. CI reports failures but does not enforce a green merge. No workflows, repository settings or Rex sessions were changed to collect this evidence.

## Handoff

Choose the cheapest test that can observe the failure. The layers below are responsibilities, not a request for five new binaries.

| Layer | Author the test in | What a failure means |
| --- | --- | --- |
| Native core | Rust | Engine or terminal behaviour broke without optional plugins |
| Extension contract | Rust and fixture Lua | A public binding or lifecycle guarantee broke |
| Plugin unit | Lua | A rule owned by the plugin broke |
| Plugin compatibility | Lua or Rust against the real host | Mote and a shipped plugin disagree, or plugins interfere |
| End to end | Rust or Lua against the built program | The CLI, terminal or persisted result differs from what the user should get |

Work in a separate worktree from the intended integration base. Each numbered item is a unit of delivery. Add a failing example first for a correctness gap. Check off work only after recording the commit, checks and any changed case counts. For a production defect, land the reproducer with the fix or report it as blocked. Don't make a red test green by ignoring it.

```mermaid
flowchart LR
    A[1 Strict fixtures] --> D[5 Lua runner]
    B[4 Core contracts] --> D
    D --> E[6 Plugin migration]
    A --> F[9 Binary and PTY]
    F --> G[10 Rex]
    H[7 Suite layout] --> I[11 CI]
    E --> I
    F --> I
    H --> J[12 CI benchmarks]
```

Items 2, 3 and 8 can start independently. Capture CI timings before changing the suite layout. Coordinate edits to the suite roots and shared fixtures. Don't wait for Rex to ship the Linux checks.

## P0: Tests that can miss regressions

### 1. Fail on unexpected model traffic

- [x] In [plugin_session.rs](../../tests/support/plugin_session.rs), `Script::attempt` uses `unwrap_or_default()` for ordinary requests. An empty queue produces `ok`. Make `Session::call` script the tool call and its expected closing answer explicitly. Declare expected follow-up turns at the caller. Track unexpected and unused replies, including searches, through teardown. Reuse [strict model checks](../../tests/support/model.rs) or [queue fixtures](../../tests/support/scripted.rs) where they fit.

**Done.** `QueueModel` in [scripted.rs](../../tests/support/scripted.rs) is the one strict queue. It records an unexpected, unused, dropped or wrongly cut-off attempt and fails the test when its handle is dropped, so an error that a background turn swallows still counts. Plugin sessions, the terminal traces and the dashboard use it. Four new cases in `fixtures` cover those failures. Turning it on found one test with undeclared model traffic: `plugin_picker` submitted a prompt that the fallback answered. Process and agent tests now hold their producer until the call has ended, so the number of requests no longer depends on timing.

**Verify:** mirror [fixtures.rs](../../tests/fixtures.rs) with an extra request, an unused answer and a cancelled attempt. Run the plugin consumers in both suites. A missing fixture must fail even if a background task catches the error. No fallback to credentials, a running server or an unlimited echo.

### 2. Make timing and replay assertions prove the event

- [x] [Reflow scheduler](../../tests/reflow_scheduler.rs): `entries_have_tick` accepts a draft already visible before the 70 ms tick. Wait for an acknowledgement after that tick before advancing the clock. Assert no read at 70 ms and one new read at 75 ms for the latest size.
- [x] [Replay source](../../tests/reflow_source.rs): `interrupted_preview_source_is_not_double_rendered` counts the same block twice. Count the partial tail exactly once instead. In `repeated_retries_bound_notices_and_stream_bytes`, replace the `000` or any-attempt check with exact markers for the newest retained attempt and an evicted early attempt. Keep the byte and row bounds.
- [x] Replace readiness sleeps around `/reload` and Escape in [startup_dashboard.rs](../../tests/startup_dashboard.rs) with a new frame showing the expected menu or draft state. Use controlled time for the guard in [ask.lua](../../plugins/ask/tests/ask.lua) and pending callbacks in [widgets_plugin.rs](../../tests/widgets_plugin.rs). A timeout diagnoses a stall, not success.
- [ ] [Subagent silence](../../tests/subagents_plugin.rs) sleeps 1.1 s and manually runs `take_after_requests()`. That proves the callback body, not headless scheduling. [The API](../../types/mote.lua) specifies that `ui.after` needs the frontend. Keep a terminal case. Coordinate a headless case with the runtime timer work for [watch_silence](../../plugins/subagents/init.lua). Drive a held turn without draining UI requests, observe one warning, then none after completion, reload or shutdown. Mark the headless case blocked until the runtime contract is agreed.

**Done, except the silence case.** Six more "drained, then yield once" waits in the reflow scheduler had the same weakness and use the same acknowledgement. Setting the scheduler to 75 ms, the ask guard to 600 ms, the widget wait to 50 ms, a second `partial` and a retained attempt in place of the evicted one each make their test fail. The dashboard's 100 ms sleep had also covered a turn that was still ending, which the test now waits for. It passed 40 repeats. The headless silence case is in `feat/extension-boundary` (`326c640`, runtime timers) and lands with that branch.

**Verify:** run the affected modules serially and in parallel. Delay the producer deliberately and check that a stale frame can't satisfy the wait. Remove the corresponding [open test gaps](../open-work.md#tests-and-platforms) only after verification.

### 3. Reproduce the split tool row

- [x] Gate the initial history page in the real terminal loop. Put a call in history, deliver its accepted result while the page is held, then release it. Compare with a result delivered after replay. Assert one named native row, no orphan `tool` row and no duplicate after resize. Start at `ReplayKind::Initial` in [loop.rs](../../src/frontend/loop.rs) and `adopt_replayed_transcript` in [core.rs](../../src/frontend/core.rs).

**Done. Reproduced and fixed.** `a_result_that_arrives_during_the_first_replay_joins_its_call` holds the first page and compares four orders. Before the fix, three of them drew the result as its own `tool` row. The proposed cause was right: records accepted during the read never reached the tool tracker. The ordinary order lost the call's argument until a resize, which is fixed too.

The defect was seen once in 4,084 runs. The proposed cause is unconfirmed. [The look switch test](../../tests/looks.rs) attaches first and should keep testing that different ordering. If the gate doesn't reproduce it, record the ordering tested and leave the defect open.

## P1: Who owns each assertion

### 4. Separate core behaviour from plugin compatibility

- [x] Use the native look for engine tests and small Lua fixtures for extension contracts.
- [x] Exercise the public [Lua contract](../../types/mote.lua) through [host loading](../../src/extensions/host.rs) with fixture plugins.

**Done.** `agent` and `ui` need nothing from `plugins/`. Everything that does is in the `plugins` suite. [`suite_layout`](../../tests/suite_layout.rs) follows the includes of both core suites and fails on the name or path of a first-party plugin. [`look.lua`](../../tests/fixtures/look.lua) and [`dashboard.lua`](../../tests/fixtures/dashboard.lua) stand in for a look. The preset helper now asserts that its plugins loaded, because the loader only warns about one it can't find and tests of a look had passed without it.

The contract was already covered by unit tests of the host with fixture plugins, so nothing was added: registration and conflicts, `failed_setup_leaks_no_events` (rollback), `cancellation_discards_stale_callbacks`, `exports_discovery_and_cross_plugin_call`, and reload and cleanup in `background_work` and `plugin_sessions`.

**Verified:** without `plugins/`, all unit tests, `agent` and `ui` pass (before: `agent` didn't compile and 140 of 539 `ui` tests failed). With the todo tool's registration broken, core passes and 15 tests in `plugins` fail. With the `register_export` binding broken, 44 unit tests, one `agent` and one `ui` test fail.

### 5. Run plugin-owned Lua tests with the real host

- [x] Discover `plugins/*/tests/*.lua` at run time, report plugin, file and case, and allow a single case to run.

**Done.** [`plugin_tests.rs`](../../tests/plugin_tests.rs) runs them, and [Testing](../design/testing.md#lua-tests) describes how to write one. The runner fails on a plugin without tests, an empty file, a load error, two cases with one name, an empty selection and a diagnostic nobody expected.

**Verified:** after changing a plugin and one of its tests, Cargo has nothing to compile. Each case has its own Lua state and session. A failure names the case and its line. All 290 Vim cases run, also when selected with `MOTE_LUA_TESTS=vim/`.

### 6. Move plugin rules to Lua tests and retain integration coverage

- [x] Todo, stash, web search, line, queue, ask, history, processes and dock: all their tests are Lua now.
- [x] Memory: policy, ledger, echo, blocks, projection, presentation and manager are tested in Lua. Modules that need `mote` run as `mote.memory` in a session. No Rust test embeds a plugin's source.
- [x] Sessions use SQLite unless a test asks for JSONL. Todo, stash and memory run on both.
- [ ] A write that fails is tested for memory only, where the fold is refused and nothing is saved. Todo and stash need a store that can be made to fail.
- [x] Every plugin has behaviour tests. [`plugin_manifest`](../../tests/plugin_manifest.rs) loads each entry alone.
- [ ] After `feat/extension-boundary` lands, move the rules of widgets, subagents and tools that are still tested in Rust. That branch changes those files.

**Found:** `/memory` showed nothing. The command returned its text, which Mote ignores for session commands, and the old test called the function through a table that stood in for `mote`. It posts a notice now.

What each plugin's Lua tests cover, and what stays in Rust:

| Plugin | Cases | Lua | Rust |
| --- | --- | --- | --- |
| activity | 3 | Working row, summary, narrow widths, own drawing | Turn events and the countdown of a retry |
| ask | 13 | Choosing, own words, several questions, previews, guard, use by another plugin | |
| dock | 1 | Lists, opens and stops processes | Agents in the dock (`subagents_plugin`) |
| history | 4 | Search, scopes, both stores, beside the queue | |
| line | 8 | Facts, items, widths, failures, looks | |
| memory | 50 | All rules above, tools on both stores, guidance | Provider wires, compaction, overflow, forks |
| presets | 8 | The command, saved choices, added looks | What each look draws |
| processes | 6 | Messages, limits, shell check, `notify` | |
| queue | 15 | Queue, steer, stop, edit, looks | |
| stash | 6 | Key, command, large paste, both stores | |
| subagents | 4 | Agent files and what is wrong with them | Real agent processes and their screen |
| todo | 21 | List, tool, reminder, widget, both stores | |
| tools | 8 | Text and layout arithmetic | Rows in every look |
| vim | 290 | Keys | The composer contract (`composer_editor_contract`) |
| web-search | 3 | Sources, no search, another service | |
| widgets | 7 | Order, gaps, sizes, looks | The hook, keys, clicks, low terminals |

### 7. Reduce repeated builds and duplicate coverage

- [ ] Declare shared helpers once per [suite](../../tests/suites/ui.rs). UI files directly include `presets` 13 times, `jsonl` 11, `plugin_session` 8, `plugin_terminal` 6 and `scripted` and `wait` 5 each. Agent files include `fixture_provider` 6 times. Move conflicting local `impl Terminal` methods to file-local helpers before sharing the type. Check nested imports and remove [extensions.rs](../../tests/support/extensions.rs) only if still unused. Keep `editor_fixtures.rs`, which the composer imports.
- [ ] Review the 28 `impl Model for` declarations under `tests/`. Share strict queues, gates, resolvers and temporary directories where semantics match. Keep specialised preview, metering and transport doubles. Don't build one configurable replacement for all 28.
- [ ] Start with named plugin modules in existing targets. Measure a single `plugins` target if separate selection or Rust compile dependencies warrant another link. Never create a binary per plugin. Update [suite membership](../../tests/suite_layout.rs), [Cargo.toml](../../Cargo.toml) and [working instructions](../../AGENTS.md) together. Verify nested test discovery as well as top-level files.
- [ ] Keep `bench` out of local `cargo test --locked` builds as well as execution. Give the target a non-default `required-features` entry in [Cargo.toml](../../Cargo.toml). Keep `#[ignore]` so enabling the feature alone never starts a measurement. Update [benchmark instructions](../performance.md) and experiment drivers together. Verify the default build omits the target. GitHub runs the probes in item 12.

Consolidate only checks that call the same code and prove the same thing:

| Overlap | Keep |
| --- | --- |
| [Terminal appearance](../../tests/terminal_appearance.rs) repeats indentation, spaces, URL and padding vectors in [styled.rs](../../src/frontend/styled.rs) | Break positions in units, palette and typed-cell projection in integration |
| [Keyboard appearance](../../tests/keyboard_appearance.rs) and [core.rs](../../src/frontend/core.rs) both call `TerminalCore::on_input` for idle Escape | Idle clearing in units, multiline input and picker cancellation in integration. Name the idle condition explicitly. |
| `anthropic_conversion_and_translation_are_exact` in [release contracts](../../tests/release_contracts.rs) repeats [provider fixtures](../../src/providers/shared_crate.rs) | Add unique user text and exact argument checks to typed units. Drop debug-string matching. Keep real terminal and headless wiring. |

- [ ] Apply those consolidations. Keep [picker arithmetic](../../src/frontend/picker.rs) and [asynchronous rendered selection](../../tests/terminal_controls/picker.rs) separate. Verify equivalent failure detection with a temporary wrong expectation at each retained layer.

**Measure:** compare repeated runs on the same machine and toolchain with warm dependencies, after a Rust test edit and after a Lua edit. Record target count, build and execution time separately. Don't infer savings from module counts or add parallel build times.

### 8. Keep the spacing matrix without 1,800 terminal runs

- [ ] [separation_matrix_failures](../../tests/transcript_spacing.rs) runs four looks × three widths × 25 ordered block pairs × two expansion modes. Each of 600 cases creates a session and drives live, replay and resume. `drive_entries` clones committed rows until 200 quiet yields. First replace this heuristic with an observable completion and final frame. Measure again before reducing full-loop cases.
- [ ] Run exhaustive placement, blank-row and width checks against rendered blocks and loaded looks. Keep representative three-path comparisons for each look and mode, including tool groups, failures, narrow wrapping and turn boundaries. Preserve the full matrix as an explicit parity check while comparing results. Add targeted notice, extension and interrupted-turn boundaries. Resolve the quiet and codex `EmptyReply` skips with Kaleb before fixing the expected composer movement.

**Verify:** compare old and new outputs on the same inputs before retiring a path. Deliberately introduce a bad gap and a resume-only difference. Both must fail the default suite. Report wall time and summed durations separately.

## P2: End-to-end tests and CI

### 9. Exercise the built program from Rust and Lua

- [ ] Keep the existing binary tests for [sessions](../../tests/session_launch.rs) and [JSON](../../tests/json_session.rs). Add a small PTY driver for the built `CARGO_BIN_EXE_mote`, using the [resume probe](../../tests/interactive_resume_bench.rs) for terminal setup ideas. Run with a temporary home, XDG directories, store and working directory, no inherited credentials or user plugins. Extend the strict [loopback provider](../../tests/support/fixture_provider.rs) with held streams and tool replies. Check every expected request, process exit and cleanup.
- [ ] Let Rust scenarios drive the binary directly and Lua scenarios call the same driver through the test runner. Start with native prompt → stream → interrupt → resume in Rust, and queue → steer → resize → release in Lua. Assert visible rows and the exact messages received by the fixture. Keep key decoding and terminal restoration checks here, not in `CaptureSink`, which receives decoded input.

**Verify:** run without a graphical terminal in the network-disabled Linux job. Abort mid-scenario and check that child processes exit. On failure retain the scenario, input sequence, dimensions, bounded terminal output and synthetic requests only.

### 10. Use Rex for actual terminal behaviour

- [ ] Adapt [RexDriver](../../experiments/03-inline-terminal-rendering/replay_probe.py) and the [binary probe](../../experiments/03-inline-terminal-rendering/release_reflow_probe.py). Confirm the installed Rex API first. Launch a disposable session, target its returned IDs, wait for observable output, resize and capture the active screen separately from scrollback. Close only the created session, including on timeout. Rex was inspected, not exercised in this audit.

Run the same scenarios against PTY and Rex where practical. Add streaming Markdown through resize, queue/steer/interrupt, Vim with history and ask while Lua is busy, a look swap during a tool call, reload with a draft, resume without duplicated scrollback, todo/stash across restart and native fallback on plugin failure. Assert the expected text occurs once in the right area, not merely somewhere in an old capture.

**Verify:** publish a local command and prerequisites. An explicitly requested Rex run must fail clearly if unavailable. Keep it out of required Linux checks. Use only a trusted, isolated macOS environment for automation, never unreviewed PR code on a personal Rex session.

### 11. Make GitHub CI show which contract failed

- [ ] **Run required checks once.** In [rust.yml](../../.github/workflows/rust.yml), try `cargo fmt --check` and one `cargo test --locked --no-fail-fast` in the offline container. Keep the three README tests in `agent`. Report results by target and Lua case group, with the exact rerun filter. Verify one deliberately failing target doesn't hide later suites and still fails the job. Preserve all default targets, including binary tests and doctests.
- [ ] **Measure before splitting jobs.** Record preparation, cache restore, build and test times in the job summary. The cache keys on `rustc` and the Cargo files and deliberately drops Mote outputs. Preserve that boundary. Compare cold and warm runs of the same revision. If preparation dominates, measure a pinned prepared image against today's `rust:1-bookworm` setup. Don't duplicate Docker setup and linking for every test group just for separate labels.
- [ ] **Bound and diagnose failures.** Add a job timeout based on cold runs, shorter scenario deadlines and failure-only artifacts from item 9. Cancel superseded PR runs by PR number. Push and PR triggers can overlap for same-repository branches, but no duplicate pair was measured. Check the team's push workflow before restricting branch coverage. Retain Linux process, signal and file-lock tests.
- [ ] **Roll out coverage.** Run plugin compatibility on core changes as well as Lua changes. Add the PTY smoke tests after item 9. Keep release benchmarks in a separate job (item 12). Verify a Lua-only failure, a core-only failure and a clean run in Actions. A missing fixture or zero discovered plugin cases must never report success.
- [ ] **Decision for Kaleb:** should `main` require a green check and PRs? Confirm the merge workflow and stable check name before changing repository settings. Separately decide whether to fund macOS CI for native tests. Rex stays opt-in. Windows support was not evaluated.

### 12. Run benchmarks and extended coverage on GitHub

Keep the local correctness suite fast. GitHub runs it too, then provides additional coverage. Don't move regression tests out of the default suite to improve its timings.

| Trigger | Additional work |
| --- | --- |
| Local `cargo test --locked` | None. No benchmark target, release build, large fixtures or Rex dependency. |
| Pull request and push to `main` | Separate release job. Run file mentions on a fixed tree, memory window latency and 10 MiB memory resume. Report results even for Lua-only changes. |
| Nightly on `main` | Run all seven [bench probes](../../tests/suites/bench.rs), including both PTY drivers. Run the full spacing parity matrix from item 8, both stores and repeated race checks in a separate correctness step. |
| Manual GitHub `workflow_dispatch` | Select a named workload for investigation or request the 1,000 MiB stress cases. Bound time, disk and memory separately from nightly runs. |

- [ ] **Repair the fixtures first.** [The seed script](../../experiments/06-session-resume/seed_bundled_sqlite.py) and [interactive driver](../../experiments/06-session-resume/interactive/run.py) insert five positional values into `sessions`. The [bundled schema](../../bundled/store/sqlite.lua) has seven columns. This is a source finding, not a benchmark result. Initialise the database through the current store, insert by column name and verify the seeded count, latest page and schema version before timing. Don't add a compatibility reader. Parameterise the [storage size loop](../../tests/session_resume_bench.rs), which always includes 1,000 MiB. Start nightly at 10 and 100 MiB. Put large fixtures on disk rather than the acceptance job's tmpfs.
- [ ] **Run an explicit list.** Use the locked, offline Linux environment from item 11 with Python 3, SQLite CLI and headers, a C compiler and the linker flags needed by native Lua modules. Cache release dependencies separately. Build once per configuration, then run one measured workload at a time. Match exact ignored test names and require a result for each. Launch [provider startup](../../experiments/03-inline-terminal-rendering/provider_probe.py) and interactive resume through their PTY drivers, never a blanket `--ignored`. Keep model traffic scripted under [0080](../decisions/0080-offline-model-tests.md).
- [ ] **Cover measurements outside `bench`.** Schedule the existing notice replay, transcript expansion, look switch, tool redraw and prompt recall measurements from `agent` and `ui`. Keep the interactive appearance preview manual. Check the inventory against `--list --ignored` so new probes get an explicit home. Rex remains a separate opt-in check.
- [ ] **Publish comparable results.** Write a GitHub step summary and upload raw samples and machine-readable results with commit, toolchain, runner, fixture size, backend, trial count and units. Separate setup, cold and warm timings. Compare repeated trials with a matching successful `main` baseline, never the [Mac measurements](../performance.md) as Linux limits. Mark missing baselines explicitly. Fail on a crash, timeout, missing result or incorrect output. Flag timing changes for review until repeated runs establish variance and Kaleb agrees a regression threshold.

**Verify in Actions:** show a small run, a full scheduled-equivalent run via manual dispatch and a failure from a missing fixture. Confirm a PR reports results without updating the trusted baseline. Record job duration and artifact links before deciding whether to expand the PR workload. No benchmark was run during this audit.

## Finishing a change

Before merging each change, run the narrow module checks and the full offline suite. Check local Markdown links and `git diff --check` after doc edits. When the work ships, put lasting commands in the [working instructions](../../AGENTS.md), update the affected [design docs](../README.md) and remove this plan and its index links.
