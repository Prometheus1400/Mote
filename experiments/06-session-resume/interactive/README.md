# Interactive resume measurements

Measurements compare opening a confirmed session under the bundled SQLite default with creating an empty fresh session. No model is called, and a request would fail the run. They use the real terminal frontend. They do not start the normal Mote CLI or read user configuration.

## Method and reproduction

The ignored integration test runs in a PTY at 100x30. Fixture generation is outside timing. Resume timing starts at test-process launch and ends when the app's `Write a message` prompt first appears. The driver then sends `Q7`; input echo is the time when that text is rendered by Mote. PTY `ECHO` is disabled, so local terminal echo cannot satisfy this measurement. Resume also records when the marker in the latest assistant entry becomes visible. The fresh-create baseline uses the same test executable and PTY but calls `PersistentHeadless::create` instead of resuming a seeded session; it reports prompt and early echo only.

Bundled SQLite fixtures are made before timing by the `seed_session` entry of the same binary, with [`seeded_store.rs`](../../../tests/support/seeded_store.rs). Bundled SQLite runs do not compile or load the example `lsqlite3` module. The module is compiled only for the optional historical `sqlite-example` backend. Each fixture is temporary. Shutdown sends Ctrl-C twice and Ctrl-D, with a 10-second bound. The driver defaults to a 30-second measurement timeout.

Recorded environment: macOS 27.2.1, arm64; `rustc 1.97.0-nightly (d7f14d3d8 2026-05-15)`; Python 3.15.3. Commands from the repository root:

```sh
python3 -B experiments/06-session-resume/interactive/run.py \
  --sizes 10 --backends sqlite --repeat 3 --fresh-repeat 3
python3 -B experiments/06-session-resume/interactive/run.py \
  --sizes 100 1000 --backends sqlite --repeat 3 --fresh-repeat 0
```

The script builds the release ignored test with the platform's export-dynamic linker flag, or takes it from `--binary`. It prints each trial, and a `MEASURE` line with the samples of each case. Fixture database sizes were 11,661,312 bytes (10 MiB target), 116,236,288 bytes (100 MiB), and 1,163,419,648 bytes (1,000 MiB). Record counts were 2,209, 22,040, and 220,390.

## Current bundled SQLite results

Times are milliseconds from test-process launch. Each target has three resume trials; the 10 MiB first trial was much slower than the next two. “Warm range” excludes that first 10 MiB trial and shows the remaining trials. Fresh-create baseline has three trials.

| Case | Prompt median (range) | Early echo median (range) | Transcript visible median (range) |
| --- | ---: | ---: | ---: |
| Fresh create, empty SQLite store | 13.18 (12.64–16.82) | 13.54 (13.02–17.20) | — |
| Resume, 10 MiB, all trials | 13.22 (13.02–354.97) | 13.48 (13.31–355.46) | 133.60 (129.84–474.66) |
| Resume, 10 MiB, warm trials | 13.12 (13.02–13.22) | 13.40 (13.31–13.48) | 131.72 (129.84–133.60) |
| Resume, 100 MiB | 12.93 (12.81–12.96) | 13.20 (13.06–13.21) | 133.85 (131.24–136.64) |
| Resume, 1,000 MiB | 13.23 (13.06–13.46) | 13.53 (13.32–13.73) | 139.34 (139.25–140.99) |

The 10 MiB first resume trial took 354.97 ms to prompt and 474.66 ms to show the latest transcript; the two following runs took 13.02–13.22 ms and 129.84–133.60 ms, respectively. Those are sequential same-machine runs with no OS page-cache flush. The cold-versus-warm distinction is descriptive, not a controlled cache-state test. The 100 and 1,000 MiB trials followed the 10 MiB warmup and stayed within narrow ranges. Prompt appearance is not the same as full transcript rendering: SQLite can open the session and show the composer before the latest transcript is visible.

## SQLite linkage

`otool -L` on both release test binaries (`interactive_resume_bench` and `session_resume_bench`) showed no dynamic SQLite library dependency. `nm -g` on the interactive binary showed `_sqlite3_open`, `_sqlite3_prepare_v2`, and `_sqlite3_step` in the binary, consistent with SQLite being linked into the Rust test executable. Bundled SQLite therefore needs no runtime `lsqlite3.so`; only the separate example backend compiles that Lua module.

## Historical results (old backends)

These single-run results predate the bundled SQLite default and used PTY-local echo. They are retained for context and are not comparable to the new prompt/early-echo measurements.

| Target | Backend | File bytes | Records | Transcript visible | Key echo |
| ---: | --- | ---: | ---: | ---: | ---: |
| 10 MiB | JSONL | 9,344,538 | 2,209 | 202.73 | 209.59 |
| 10 MiB | SQLite example | 11,333,632 | 2,209 | 253.00 | 259.82 |
| 100 MiB | JSONL | 93,418,832 | 22,040 | 452.04 | 460.78 |
| 100 MiB | SQLite example | 115,904,512 | 22,040 | 182.31 | 189.93 |
| 1,000 MiB | JSONL | 935,113,737 | 220,390 | 4,508.83 | 4,516.79 |
| 1,000 MiB | SQLite example | 1,163,042,816 | 220,390 | 188.48 | 197.88 |

## Launch with many saved sessions

**Status: offline benchmark run · 2026-12-30**

How long does a launch that opens a new session take to an editable prompt, when the store holds many sessions? Each saved session has one prompt and one answer of about 1 KiB. The probe calls `PersistentHeadless::start`, as a launch does. The "fresh create" above calls `create`, which never listed the store.

```sh
python3 -B experiments/06-session-resume/interactive/run.py \
  --saved 0 1000 10000 --backends sqlite jsonl --repeat 15
```

"Before" is commit 54c169a, which listed every saved session at launch, built with this probe. "After" asks the store's `ready` instead. The two binaries (`--binary`) were run on the same stores, one launch of each in turn, 15 launches each, and the whole was run three times. Apple M3, 8 cores, 24 GB, macOS 27.2.1, rustc 1.97.0-nightly (d7f14d3d8 2026-05-15), Python 3.15.3, release build. Another agent was building and testing on the machine: the load average was about 20, 13 and 3.

Milliseconds from process launch to the prompt: the median of all 45 launches, and the range of the three runs' medians.

| Store | Saved sessions | Before | After |
| --- | ---: | ---: | ---: |
| SQLite | 0 | 28 (17–29) | 28 (15–30) |
| SQLite | 1,000 | 35 (23–44) | 22 (16–28) |
| SQLite | 10,000 | 109 (85–144) | 21 (12–28) |
| JSONL | 0 | 25 (14–27) | 25 (13–28) |
| JSONL | 1,000 | 187 (120–353) | 24 (15–33) |
| JSONL | 10,000 | 1,061 (1,012–1,072) | 42 (40–42) |

The gain at 10,000 sessions is far larger than the scatter. Times of one case differ by up to 2 times between runs, so differences of 10 ms or so, such as SQLite at 1,000, are weak evidence. JSONL still reads the names in its directory, which is what is left of the launch at 10,000. A launch after a restart of the machine, with a cold file cache, was not measured.
