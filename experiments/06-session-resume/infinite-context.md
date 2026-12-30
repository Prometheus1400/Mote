# Infinite-context probe (phase 10B)

**Status: offline probe run · 2026-12-24**

`tests/infinite_context_bench.rs` makes a temporary session with the bundled SQLite store and [`seeded_store.rs`](../../tests/support/seeded_store.rs), selects the real opt-in manager, and uses a scripted model only. The init file selects:

```lua
return {{dir=os.getenv('CARGO_MANIFEST_DIR'),plugins={{'mote.infinite-context',opts={preserve_recent_messages=0,preserve_recent_tokens=0,min_range_chars=0,min_summary_chars=0}}}},{name='bundled.store',opts={backend='sqlite'}}}
```

Fixtures contain a checkpoint `{version=1,blocks={{id='b1',first=...,last=...,topic=...,summary=...,children={}}}}` persisted as owner `mote.infinite-context`, kind `checkpoint`. The first archived user record is approximately 1 KiB and contains `UNIQUE_REFRESH_TOKEN_NEEDLE`; the summary omits it. The test asserts that the actual first request contains the summary as a user conversation item and excludes folded archive text. It also checks successful `search-1` and `recall-1` tool outcomes in later model requests, including the unique needle in each result. Seeding is checked to have created the production `extension_keys_lookup` SQLite index and two checkpoint key rows.

## Reproduction

Run one size per invocation to bound disk use:

```sh
for size in 10 100 1000; do
  MOTE_INFINITE_CONTEXT_BENCH_MIB=$size cargo test --locked --offline --features bench --test bench \
    infinite_context_bench::benchmark_infinite_context_resume_sizes -- --ignored --exact --nocapture
done
```

No live model, provider credentials, or network access are used. Measurements below are single samples from the debug test binary on macOS 27.2 arm64 (rustc 1.97.0-nightly; Python 3.15.3). `resume_open` measures `PersistentHeadless::resume`; cold/warm latency is from immediately before `turn` to the scripted `Model::attempt` entry. Search/recall latency is turn start through the next scripted attempt, including tool execution and request preparation after the tool, not an isolated handler duration. Prompt readiness is not measurable through this headless harness. Bytes read are not instrumented; encoded fixture bytes and SQLite file size are reported. Checkpoint growth is not measured because each fixture contains one seeded checkpoint and no compression occurs during the run.

## Results

Times are milliseconds; sizes are bytes. Each is one run, not a statistical sample.

| History target | Fixture bytes | SQLite bytes | Confirmed records | Resume open | Cold turn to attempt | Warm turn to attempt | Search turn to next attempt | Recall turn to next attempt |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10 MiB | 10,495,655 | 10,813,440 | 640 | 21.32 | 2.18 | 1.98 | 34.61 | 7.90 |
| 100 MiB | 104,858,715 | 107,687,936 | 6,367 | 17.80 | 2.03 | 1.93 | 31.30 | 7.38 |
| 1,000 MiB | 1,048,587,301 | 1,076,502,528 | 63,636 | 18.19 | 2.10 | 1.94 | 31.69 | 7.53 |

All three runs passed request, tool outcome, and SQLite index assertions.

## Search interpretation and limitations

The measured search is an **early hit**, not a full-history search: `limit=1` finds the unique needle in the first archived record (about 1 KiB) and stops. It exercises Lua search plus a point history read. SQLite's `(session_id,pos)` primary key serves that point read, and the separately verified `extension_keys_lookup` index indexes checkpoint payload keys; the store does not build a full-text or content-search index. Thus these timings do not measure a full indexed search, absent-query scan, or the phase target for 1,000 MiB indexed search. A full scan could read up to the plugin's configured search cap and would be a distinct probe. Cold OS-cache performance and frontend prompt-readiness latency are also not established here.

## Large unfolded context

**Status: offline probe run · 2026-12-26**

How much does infinite-context add to each step while the visible context is large? `tests/infinite_context_window_bench.rs` seeds coding-shaped turns with no folds or reminders, then times each finished reply to the next scripted request, including one `read` call. That call fails with "No such file" in every manager, so the numbers cover preparation rather than file reading.

```sh
cargo test --locked --offline --release --features bench --test bench --no-run
for manager in default infinite-context; do
  MOTE_WINDOW_TOKENS=150000 MOTE_MANAGER=$manager cargo test --locked --offline --release \
    --features bench --test bench infinite_context_window_bench:: -- --ignored --nocapture
done
```

Release build, macOS 27.2 arm64. Median of 11 steps in milliseconds, two runs each. The last column is from an earlier session the same day, where `bundled.context` measured 1.4, 3.3 and 8.4, so compare it loosely.

| Visible tokens | `bundled.context` | `bundled.memory` | `bundled.memory` before [0091](../../docs/decisions/0091-reply-filters-and-prefixes.md) |
| ---: | ---: | ---: | ---: |
| 50,000 | 1.9, 1.9 | 2.9, 2.8 | 4.4 |
| 150,000 | 4.3, 4.0 | 6.7, 4.3 | 10 |
| 400,000 | 10.2, 10.3 | 8.1, 10.5 | 25 |

Every request in every run began with the full previous request, so the provider's cached prefix stayed usable. Single steps reached 31 ms. These runs do not cover folded blocks, reminders or live providers.

## Preparing a request with the bundled manager

**Status: offline benchmark run · 2026-12-30**

How much of each step is preparation with `bundled.context`, where `context.select` runs? The same probe as above also times the step's `prepare` trace span up to `prepare.finished`: effort, tool list, history, prompt and selection. Selection is not timed by itself.

```sh
cargo test --locked --release --features bench --test bench --no-run
for tokens in 50000 150000 400000; do
  MOTE_WINDOW_TOKENS=$tokens MOTE_MANAGER=default cargo test --locked --release --features bench \
    --test bench infinite_context_window_bench:: -- --ignored --nocapture
done
```

Apple M3, 8 cores, 24 GB, macOS 27.2.1, rustc 1.97.0-nightly (d7f14d3d8 2026-05-15), release build. Each size ran 7 times. The load average was about 3. Milliseconds, median with range. The first step follows a resume (cold); a later one is the median of the 11 steps after it (warm).

| Visible tokens | Records | First step: preparation | Later step: preparation | Later step: reply to next request |
| ---: | ---: | ---: | ---: | ---: |
| 50,000 | 154 | 3.0 (3.0–3.4) | 1.3 (1.2–1.3) | 1.4 |
| 150,000 | 440 | 7.7 (7.6–7.8) | 3.0 (3.0–3.0) | 3.1 |
| 400,000 | 1,166 | 19 (19–20) | 7.5 (7.4–7.7) | 7.6 |

Preparation is nearly all of the time between two requests, grows with the history and stays far below the time a model takes to answer. "Cold" here means the first step after the resume, with the file cache warm. A filled window that makes the manager summarise was not measured.
