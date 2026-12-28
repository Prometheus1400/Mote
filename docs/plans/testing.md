# Testing Mote, its Lua plugins and GitHub CI

**Being implemented on `feat/testing` · 2026-12-27** · `b0af240` · [Architecture](../design/architecture.md) · [Extension host](../design/extension-host.md) · [Offline tests](../decisions/0080-offline-model-tests.md)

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
- [x] Replace readiness sleeps around `/reload` and Escape in [startup_dashboard.rs](../../tests/startup_dashboard.rs) with a new frame showing the expected menu or draft state. Use controlled time for the guard in [ask.lua](../../plugins/ask/tests/ask.lua) and pending callbacks in [view_layout.rs](../../tests/view_layout.rs). A timeout diagnoses a stall, not success.
- [x] [Subagent silence](../../tests/subagents_plugin.rs): without a terminal, on a clock the test moves, there is no warning after 50 of 60 s, one after the last sign of life, none while nothing changes and none after the agent ends.

**Done.** Six more "drained, then yield once" waits in the reflow scheduler had the same weakness and use the same acknowledgement. Setting the scheduler to 75 ms, the ask guard to 600 ms, the widget wait to 50 ms, a second `partial` and a retained attempt in place of the evicted one each make their test fail. The dashboard's 100 ms sleep had also covered a turn that was still ending, which the test now waits for. It passed 40 repeats. The silence test fails when the plugin warns twice or too early. That a timer ends with a reload is a contract of the host (`runtime_timers_end_with_their_generation`).

**Verify:** run the affected modules serially and in parallel. Delay the producer deliberately and check that a stale frame can't satisfy the wait. Remove the corresponding [open test gaps](../open-work.md#tests-and-platforms) only after verification.

### 3. Reproduce the split tool row

- [x] Gate the initial history page in the real terminal loop. Put a call in history, deliver its accepted result while the page is held, then release it. Compare with a result delivered after replay. Assert one named native row, no orphan `tool` row and no duplicate after resize. Start at `ReplayKind::Initial` in [loop.rs](../../src/frontend/loop.rs) and `adopt_replayed_transcript` in [core.rs](../../src/frontend/core.rs).

**Done. Reproduced and fixed.** `a_result_that_arrives_during_the_first_replay_joins_its_call` holds the first page and compares four orders. Before the fix, three of them drew the result as its own `tool` row. The proposed cause was right: records accepted during the read never reached the tool tracker. The ordinary order lost the call's argument until a resize, which is fixed too.

The defect was seen once in 4,084 runs. The proposed cause is unconfirmed. [The look switch test](../../tests/looks.rs) attaches first and should keep testing that different ordering. If the gate doesn't reproduce it, record the ordering tested and leave the defect open.

**Found on GitHub:** plugins hear of an event a moment after the session goes on, so a test that looked at a plugin right after a turn could see the time before it ended. `Session::heard` sends an event of its own behind the others and waits until that arrives. Holding each event up by 10 ms then showed a fault in Mote: a call could run, and `tool_result_accepted` reach a plugin, before `turn_started` or `reply_accepted`. A turn now lets plugins hear those first, unless a listener waits for something itself. [`event_order`](../../tests/event_order.rs) covers both, and the plugin suite passes with each event held up by 100 ms.

`a_first_prompt_is_kept…` in [provider management](../../tests/provider_management.rs) failed once on GitHub and once here on the original code. It sent a prompt while a shell command was still ending, which Mote holds back. Run 400 times, 16 at a time, it failed 12 times before and never after.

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
- [x] Infinite context: policy, ledger, echo, blocks, projection, presentation and manager are tested in Lua. Modules that need `mote` run as `mote.infinite-context` in a session. No Rust test embeds a plugin's source.
- [x] Sessions use SQLite unless a test asks for JSONL. Todo, stash and infinite context run on both.
- [x] A write that fails, a busy session and a closed one: [`plugin_saves`](../../tests/plugin_saves.rs) for todo and stash, Lua for infinite context.
- [x] Every plugin has behaviour tests. [`plugin_manifest`](../../tests/plugin_manifest.rs) loads each entry alone.
- [x] The rules of `mote.widgets` are Lua cases. The rest of `widgets_plugin.rs` tested the layout hook, hidden views and native rows of Mote itself, so it is [`view_layout`](../../tests/view_layout.rs) in the core suite and loads no plugin. What is left of subagents and tools in Rust needs real agent processes or every look.

**Found:** a file that lists its cases with `pairs` has them in another order in each Lua state. The runner picked cases by position, so one could run twice and another never. It picks them by name now, and a test covers it. A reload also reported what the old plugins were drawing as their failure, which is fixed.

`/infinite-context` showed nothing. The command returned its text, which Mote ignores for session commands, and the old test called the function through a table that stood in for `mote`. It posts a notice now.

What each plugin's Lua tests cover, and what stays in Rust:

| Plugin | Cases | Lua | Rust |
| --- | --- | --- | --- |
| activity | 3 | Working row, summary, narrow widths, own drawing | Turn events and the countdown of a retry |
| ask | 13 | Choosing, own words, several questions, previews, guard, use by another plugin | |
| dock | 1 | Lists, opens and stops processes | Agents in the dock (`subagents_plugin`) |
| history | 4 | Search, scopes, both stores, beside the queue | |
| line | 8 | Facts, items, widths, failures, looks | |
| infinite-context | 55 | All rules above, bounds of a search, tools on both stores, guidance | Provider wires, compaction, overflow, forks |
| presets | 8 | The command, saved choices, added looks | What each look draws |
| processes | 6 | Messages, limits, shell check, `notify` | |
| queue | 15 | Queue, steer, stop, edit, looks | |
| stash | 6 | Key, command, large paste, both stores | |
| subagents | 4 | Agent files and what is wrong with them | Real agent processes and their screen |
| todo | 21 | List, tool, reminder, widget, both stores | |
| tools | 8 | Text and layout arithmetic | Rows in every look |
| vim | 290 | Keys | The composer contract (`composer_editor_contract`) |
| web-search | 4 | Sources, no search, failures, another service | |
| widgets | 22 | Order, gaps, sizes, hidden views, keys, looks, one margin for dock and line | |

### 7. Reduce repeated builds and duplicate coverage

- [x] Each [suite](../../tests/suites/ui.rs) declares its helpers once, and test files use them from there (`9bd6023`).
- [x] Session tests share one strict queue in [scripted.rs](../../tests/support/scripted.rs), with gates and a resolver. 16 of 28 `impl Model for` are left. Those outside `scripted.rs` measure (`bench`, `context_usage`), check provider wiring (`release_contracts`, `reasoning_effort`, `provider_management`, `provider_startup`), run in another process (`json_session`), answer by content (`infinite_context`), refuse everything (`plugin_sessions`) or belong to item 8 (`transcript_spacing`).
- [x] One `plugins` suite. [`suite_layout`](../../tests/suite_layout.rs) checks that every test file, nested module and helper is part of a suite, and that the core suites name no first-party plugin.
- [x] `bench` needs the `bench` feature, so `cargo test --locked` neither builds nor runs it. Its tests stay ignored.

Consolidate only checks that call the same code and prove the same thing:

| Overlap | Keep |
| --- | --- |
| [Terminal appearance](../../tests/terminal_appearance.rs) repeats indentation, spaces, URL and padding vectors in [styled.rs](../../src/frontend/styled.rs) | Break positions in units, palette and typed-cell projection in integration |
| [Keyboard appearance](../../tests/keyboard_appearance.rs) and [core.rs](../../src/frontend/core.rs) both call `TerminalCore::on_input` for idle Escape | Idle clearing in units, multiline input and picker cancellation in integration. Name the idle condition explicitly. |
| `anthropic_conversion_and_translation_are_exact` in [release contracts](../../tests/release_contracts.rs) repeats [provider fixtures](../../src/providers/shared_crate.rs) | Add unique user text and exact argument checks to typed units. Drop debug-string matching. Keep real terminal and headless wiring. |

- [x] Apply those consolidations. Keep [picker arithmetic](../../src/frontend/picker.rs) and [asynchronous rendered selection](../../tests/terminal_controls/picker.rs) separate. Breaking the padding of wrapped rows, idle Escape, the converted user text and the argument string each still fails a unit test.

**Measured** on one M3 Mac, the original code (`88c6638`) and this branch (`202cdd2`) in turns, while other programs ran (load 6 to 8):

| | Before | After |
| --- | ---: | ---: |
| `cargo test --locked`, nothing to build, 4 runs | 29.5–34.0 s, and one that failed after 41.6 s | 21.2–22.1 s |
| Tests alone, summed over the targets | 28.6–29.1 s | 20.3–20.8 s |
| Build from nothing, 2 runs | 73.4, 77.5 s | 76.1, 77.8 s |
| Build after a change to one UI test, 3 runs | 1.8–1.9 s | 1.5–2.7 s |
| Build after a change to `src/lib.rs`, 3 runs | 4.9–6.8 s | 6.9–7.2 s |
| Tests that passed | 1,695 | 1,626, of which one runs 471 Lua cases |

Running the tests got faster. Building did not, and after a change to the core it is a little slower. The failure before was a timeout in `provider_management`.

### 8. Keep the spacing matrix without 1,800 terminal runs

- [x] [Transcript spacing](../../tests/transcript_spacing.rs) waits for a signal instead of 200 quiet yields. The loop takes live events before input, so a draft typed after a turn is drawn only when the turn is.
- [x] One session has all 25 ordered pairs of blocks, for each look, width and mode. That is 72 terminal runs instead of 1,800, with the same checks on live, replayed and resumed rows, and now also between the pairs. Sessions that end with a tool call or an unanswered prompt are separate, because replay draws a last group elsewhere. Notices, stopped turns and records without rows have a test of their own.
- [ ] **Decision for Kaleb:** the composer test skips a reply without text in the quiet and codex looks, where the composer moves up a row when the turn ends. Should it move, or keep two blank rows?

**Done.** Both matrices ran side by side on three changes to the code: a row too many after a tool group, no gap before a prompt, and a group that differs only in replay. Each change failed the same looks in both. The file took 13.5 s before and 5.1–5.7 s after (debug build, same Mac, three runs). The composer test went from 9.6 to 2.2–2.9 s.

**Verify:** compare old and new outputs on the same inputs before retiring a path. Deliberately introduce a bad gap and a resume-only difference. Both must fail the default suite. Report wall time and summed durations separately.

## P2: End-to-end tests and CI

### 9. Exercise the built program from Rust and Lua

Done. [`program.rs`](../../tests/support/program.rs) runs the built program in a pseudo terminal and is shared by Rust and Lua (`launch`). [Testing](../design/testing.md#the-built-program) describes it.

- [x] Rust: prompt → stream → interrupt → resume. Checks the rows, that the provider's connection is closed, the messages of the next request, the exit status and the terminal's modes.
- [x] Lua: queue → steer → resize → release, in [`plugins/queue/tests/program.lua`](../../plugins/queue/tests/program.lua). Checks that Mote redraws a streaming answer at the new width, and what was sent in which order.
- [x] A scenario that stops halfway leaves no process behind, including a command that Mote runs. A failure prints the input, the sizes and the terminal's whole content. The CI log keeps that, so there are no separate files.

Checked: 480 runs, 24 at a time, without a failure. The scenarios take 0.2 s each. Leaving bracketed paste on, skipping the redraw after a resize and losing the streamed text in that redraw each fail a scenario. Not yet run on Linux.

Found, for Kaleb: in the terminal, SIGHUP and SIGTERM end Mote at once and a command it was running carries on. Headless mode stops it. No test expects either.

### 10. Use Rex for actual terminal behaviour

Done. `MOTE_TEST_TERMINAL=rex` runs the scenarios of item 9 in disposable Rex sessions. [Testing](../design/testing.md#in-rex) has the commands.

- [x] One driver for both terminals, so there is no second set of scenarios. Rex encodes the keys, breaks the lines, keeps the scrollback, and reports the modes and the exit code.
- [x] Long output is in the scrollback once after a resize and `/reload`, in both terminals.
- [x] A missing `rex` or an unknown terminal name fails with a clear message.

Checked on macOS with the Rex installed there: six rounds without a failure and no session left. Leaving the old scrollback in place fails the scenario in both terminals. New here: keys typed while Lua is busy (`plugins/vim/tests/program.lua`) and a draft typed during `/reload` (`plugins/vim/tests/session.lua`), which no test covered. The other cases the plan listed were not repeated in the built program, because sessions cover them: ask with the queue, history and Vim (`ask.lua`), a look switch during a call (`running_tool_rows`), todo and stash across a restart (their Lua tests) and a view that fails (`view_layout`).

### 11. Make GitHub CI show which contract failed

- [x] **Run required checks once.** One `cargo test --locked --no-fail-fast` in the offline container, and a [summary](../../.github/test_summary.py) by target and Lua case with the command to rerun each failure. Seen on GitHub: in [one run](https://github.com/Prometheus1400/Mote/actions/runs/52213269344) a Lua case failed, `ui` still ran after it and the job failed. [Another](https://github.com/Prometheus1400/Mote/actions/runs/52213470594) of the same commit passed: 147 s to build and 51 s to run, with cached dependencies.
- [ ] **Measure before splitting jobs.** The summary shows the build and test times. GitHub shows those of the other steps. The cache still holds dependencies only. Compare a cold and a warm run of one revision before changing the setup.
- [ ] **Bound and diagnose failures.** 20 minutes per run and 60 at night. Runs took about 3 to 6 minutes, and the nightly one 19. A failed run keeps its output, as two did. **Still to show:** a new push ends the older run of the same pull request. Pushes to a branch still run beside its pull request.
- [x] **Roll out coverage.** Every run has all suites, with the plugins and the terminal scenarios. At night, tests that depend on timing are repeated and both stores are used. Seen in Actions: a failure [only in a Lua case](https://github.com/Prometheus1400/Mote/actions/runs/52213269344), one [only in the core](https://github.com/Prometheus1400/Mote/actions/runs/52215137901), a clean run and a clean [nightly run](https://github.com/Prometheus1400/Mote/actions/runs/52216934227), started by hand.
- [ ] **Decision for Kaleb:** should `main` require a green check and PRs? Confirm the merge workflow and stable check name before changing repository settings. Separately decide whether to fund macOS CI for native tests. Rex stays opt-in. Windows support was not evaluated.

### 12. Run benchmarks and extended coverage on GitHub

Keep the local correctness suite fast. GitHub runs it too, then provides additional coverage. Don't move regression tests out of the default suite to improve its timings.

| Trigger | Additional work |
| --- | --- |
| Local `cargo test --locked` | None. No benchmark target, release build, large fixtures or Rex dependency. |
| Pull request and push to `main` | Separate release job. Run file mentions on a fixed tree, infinite-context window latency and 10 MiB infinite-context resume. Report results even for Lua-only changes. |
| Nightly on `main` | Run all [bench probes](../../tests/suites/bench.rs), including both PTY drivers. Run the full spacing parity matrix from item 8, both stores and repeated race checks in a separate correctness step. |
| Manual GitHub `workflow_dispatch` | Select a named workload for investigation or request the 1,000 MiB stress cases. Bound time, disk and memory separately from nightly runs. |

- [x] **Repair the fixtures first.** The current store makes the database and the session, records are inserted in bulk by column name, and the result is read back through the store ([seeded_store.rs](../../tests/support/seeded_store.rs)). [`bench_fixtures`](../../tests/bench_fixtures.rs) compares such a session with one that the store wrote, row by row, in the normal suite. Both terminal drivers get their session from the same code, through the bench binary. The startup driver could not have worked: it wrote JSONL while the probe opened SQLite. The models of both probes refuse any request. `MOTE_RESUME_MIB` chooses the storage sizes. Checked here: both drivers' fixtures are made, and records out of order are refused. No benchmark was run.
- [x] **Run an explicit list.** [`run_benchmarks.py`](../../experiments/run_benchmarks.py) names every workload with its size, timeout and expected results, and [`benchmarks.yml`](../../.github/workflows/benchmarks.yml) runs a list offline with a release cache of its own. The short list takes about 2 minutes and the nightly one 8. The `stress` list has not run.
- [x] **Cover measurements outside `bench`.** They are in the nightly list. [The first run](https://github.com/Prometheus1400/Mote/actions/runs/52216937605) showed that the look switch still loaded the looks from the folder they had left. [Repaired](https://github.com/Prometheus1400/Mote/actions/runs/52218183747), it passes. `suite_layout` fails for an ignored test that the runner doesn't name. The interactive appearance preview stays manual.
- [ ] **Publish comparable results.** `results.json` has the raw samples, commit, compiler and machine. The summary compares with the last good run on `main`, and says when there is none or it ran elsewhere. The short list has a baseline since the first run on `main`, the nightly one not yet. **Still to show:** a comparison. Kaleb decides on a regression threshold once repeated runs show the variance.

The [first run](https://github.com/Prometheus1400/Mote/actions/runs/52213470678) on GitHub measured mentions and the infinite-context resume, and failed for the window, whose new check expected 13 requests where the script makes 12. The [second](https://github.com/Prometheus1400/Mote/actions/runs/52215143224) passed with all three.

**Verify in Actions:** show a small run, a full scheduled-equivalent run via manual dispatch and a failure from a missing fixture. Confirm a PR reports results without updating the trusted baseline. Record job duration and artifact links before deciding whether to expand the PR workload. No benchmark was run during this audit.

## Finishing a change

Before merging each change, run the narrow module checks and the full offline suite. Check local Markdown links and `git diff --check` after doc edits. When the work ships, put lasting commands in the [working instructions](../../AGENTS.md), update the affected [design docs](../README.md) and remove this plan and its index links.
