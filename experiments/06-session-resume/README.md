# Session storage resume benchmark

**Status: release-mode storage runs complete · 2026-12-24**

## Question and boundary

Compare Mote's bundled JSONL store, `examples/sqlite-store/sqlite-store.lua`, and an experiment-only SQLite wrapper that indexes latest model selections and compaction checkpoints. Storage operations only: no model, terminal, frontend first frame, or input latency is measured. The separate PTY/startup/key-echo probe is documented in [interactive resume measurements](interactive/README.md).

Each implementation is reached through Mote's production Lua host and `LuaSessionBackend`. The test uses the production store source for JSONL and the public SQLite example; the prototype wraps that example and adds side tables. Dataset construction and bulk seeding are outside timed operations. There is no user config, network access, or model call.

## Dataset

The generator emits complete exchange boundaries: user, assistant tool call, matching tool result, assistant answer, user follow-up, assistant answer; sparse model-selection and context-summary extension records are interspersed. Payload target buckets are 1, 2, 10, and 32 KiB with 55%, 25%, 15%, and 5% weights. Model selection occurs about once per 50 exchanges; summaries about once per 24. The same deterministic JSONL fixture seeds both SQLite databases in one Python transaction.

| Target | Records | Encoded record bytes | Mean bytes/record |
| ---: | ---: | ---: | ---: |
| 10 MiB | 2,080 | 10,553,933 | 5,074 |
| 100 MiB | 20,732 | 105,169,854 | 5,072 |
| 1,000 MiB | 207,219 | 1,051,688,531 | 5,075 |

## Reproduce

From the repository root on macOS, build with exported symbols for the test-only dynamically loaded `lsqlite3` fixture, then run the ignored benchmark executable:

```sh
cargo rustc --release --locked --features bench --test bench -- -C link-arg=-Wl,-export_dynamic
MOTE_RESUME_MIB=10,100,1000 ./target/release/deps/bench-<hash> --ignored --exact --nocapture \
  session_resume_bench::benchmark_session_resume_sizes
```

`MOTE_RESUME_MIB` lists the sizes, and is 10 when left out. The smoke test can be run separately by replacing `benchmark_session_resume_sizes` with `benchmark_session_resume_storage`. Requires `cc`, SQLite development headers/library, `sqlite3`, and Python 3. The benchmark builds temporary transcript and database fixtures under `TempDir`; test cleanup removes them.

## Method and cache boundary

For each store and size, three fresh Lua hosts open the already-seeded session, read its last ten records, and perform backwards-page lookups. “Fresh open” therefore means a fresh process-local Lua/session index, with the OS page cache warm; it is not an OS-cold measurement. Fixture generation, file copying, and Python bulk seeding also warm filesystem cache. A separately stated OS-cold number is not available portably on this machine.

- `latest_recent`: backwards paging from the end, matching against the most recent selection.
- `latest_early_boundary`: backwards paging only through position 20. This is an early-prefix hit, **not** a distant hit measured from the transcript tail.
- `latest_absent`: backwards paging the entire transcript looking for `absent-model`.
- `append`: one confirmed append through the selected store API after seeding.
- `fork`: one fork through the final complete boundary, using the selected store API.
- `indexed SQL`: direct query timing on one already-open Python SQLite connection, 101 executions per case, median reported. It excludes process/connection setup and Lua host dispatch; do not compare it as an end-to-end latency with the store API scan.

All appends returned the expected next position. Forked descriptors confirmed the requested position. The prototype index included both sparse model-selection rows and context-summary checkpoints.

## Results

Environment: macOS 27.2.1 arm64; rustc 1.97.0-nightly (`d7f14d3d8`), Cargo 1.97.0-nightly (`a343accce`), SQLite 3.54.0, embedded Mote Lua 5.4. The release benchmark binary ran under the normal interactive machine workload; no competing benchmark was intentionally started. Results are 3 fresh-host samples for open/page/backwards lookups, shown as median (min–max); append and fork are one sample each. Times include Lua host dispatch and backend work for store API operations.

| Size | Store | Open | Recent 10 page | Recent hit | Early-boundary hit | Absent scan | Confirmed append | Fork |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10 MiB | JSONL | 31.78 ms (30.51–33.54) | 189 µs (165–189) | 4.94 ms (4.86–5.30) | 264 µs (254–274) | 26.76 ms (26.09–34.72) | 2.89 ms | 1.502 s |
| 10 MiB | SQLite example | 424 µs (403–509) | 237 µs (232–243) | 3.25 ms (3.23–3.28) | 232 µs (229–236) | 15.01 ms (14.79–15.82) | 565 µs | 45.93 ms |
| 10 MiB | Indexed SQLite | 427 µs (410–1,306) | 211 µs (211–235) | 2.94 ms (2.90–3.23) | 226 µs (221–245) | 14.50 ms (14.49–15.23) | 478 µs | 39.58 ms |
| 100 MiB | JSONL | 333.1 ms (325.6–334.0) | 166 µs (159–177) | 2.28 ms (2.21–2.75) | 283 µs (248–293) | 275.7 ms (270.9–297.7) | 3.54 ms | 15.217 s |
| 100 MiB | SQLite example | 545 µs (475–4,658) | 222 µs (206–275) | 1.06 ms (1.01–1.15) | 247 µs (230–254) | 142.3 ms (140.4–145.5) | 514 µs | 389.5 ms |
| 100 MiB | Indexed SQLite | 525 µs (524–9,921) | 215 µs (198–218) | 985 µs (938–1,006) | 179 µs (171–185) | 141.7 ms (139.6–142.5) | 508 µs | 394.7 ms |
| 1,000 MiB | JSONL | 4.226 s (4.121–4.242) | 136 µs (136–299) | 2.94 ms (2.91–3.37) | 272 µs (255–276) | 3.196 s (3.181–3.235) | 12.75 ms | 125.904 s |
| 1,000 MiB | SQLite example | 715 µs (573–93,842) | 163 µs (159–215) | 2.16 ms (1.99–2.27) | 238 µs (210–248) | 1.407 s (1.403–1.408) | 638 µs | 5.229 s |
| 1,000 MiB | Indexed SQLite | 625 µs (516–97,167) | 201 µs (175–843) | 2.17 ms (1.89–2.25) | 178 µs (173–222) | 1.409 s (1.405–1.410) | 663 µs | 5.230 s |

The wide open ranges on SQLite's first sample are one-time access effects; subsequent fresh-host samples ran with warmed OS cache. JSONL `open` builds its in-memory position index by scanning the transcript. Both SQLite stores use indexed `(session_id,pos)` record access. The backwards lookup measures scan cost, not the indexed prototype's selection-query path.

Prototype-only hot-query medians (µs; Python connection already open, 101 repetitions):

| Size | Recent model | Early model | Absent session | Latest checkpoint |
| ---: | ---: | ---: | ---: | ---: |
| 10 MiB | 4.17 | 4.13 | 3.63 | 3.92 |
| 100 MiB | 4.33 | 4.29 | 3.71 | 4.04 |
| 1,000 MiB | 4.25 | 4.33 | 3.75 | 4.00 |

“Absent session” exercises the indexed SQL no-row path; the app-level absent-model scan above traverses the entire transcript. The indexed SQL results are not equivalent API boundaries.

## Prototype and limitations

`indexed-sqlite-store.lua` wraps the example store's six public methods and adds `mote_model_selections` with `(session_id,pos DESC)` lookup plus `mote_compaction_checkpoints` keyed by covered position. The wrapper records index rows after the base store append returns, so the record transaction and side-table update are **not atomic**. This is a query/index experiment, not a crash-safe accepted store design. The ordinary store fork copies records but does not copy the prototype side-table rows; fork timings are the underlying example/JSONL behavior, not index-aware fork behavior. Model/checkpoint SQL timings run directly against the prototype database, not via Lua extension dispatch.

The early-boundary case is not a tail-to-old-position search. Checkpoint baseline recovery cost is not measured against a JSONL/SQLite checkpoint scan; only prototype indexed checkpoint query time is shown. Full frontend startup, first interactive frame, and input are out of scope. Do not extrapolate this synthetic workload to provider settings or terminal responsiveness.

## Bundled SQLite default and indexed API

The current bundled SQLite store was added as a fourth backend, whose fixtures come from [`seeded_store.rs`](../../tests/support/seeded_store.rs): the store itself makes the database and the session, the records and extension keys are inserted in bulk by column name, and the result is read back through the store. `bench_fixtures` checks in every test run that such a session equals one that the store wrote. The measurement calls `LuaSessionBackend::latest` with `with_latest(true)` and checks the returned record, so the timing includes actual Lua host dispatch, SQLite lookup, and record decode. It is distinct from the backwards-page scan timings above.

Reproduce on macOS with the release test binary:

```sh
cargo rustc --release --locked --features bench --test bench -- -C link-arg=-Wl,-export_dynamic
MOTE_RESUME_MIB=10,100,1000 ./target/release/deps/bench-<hash> --ignored --exact --nocapture \
  session_resume_bench::benchmark_session_resume_sizes
```

Environment: macOS 27.2.1 arm64; rustc 1.97.0-nightly (`d7f14d3d8`); Python 3.15.3. Each bundled API timing is one operation in each of three fresh Lua hosts; fixture creation and bulk seeding are outside timing, and OS page cache is warm. Times below are median (min–max), in microseconds.

| Fixture | Bundled `latest` API (`with_latest(true)`) |
| ---: | ---: |
| 10 MiB | 87.75 (59.88–101.04) |
| 100 MiB | 65.75 (61.42–71.67) |
| 1,000 MiB | 73.04 (65.75–74.75) |

The indexed API result is stable across these fixture sizes and is not comparable to the backwards-page `latest_recent` scan: the latter reads pages through the public session API, while `latest` uses the store's searchable extension-key table.
