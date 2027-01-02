# 08. File mentions

**Measured · 2026-12-27** · [Design](../../docs/design/frontend.md#file-mentions) · [Decision 0106](../../docs/decisions/0106-file-mentions.md)

**Questions:** does typing stay quick after `@` in a very large tree, and is a small matcher of Mote's own good enough to do without `nucleo-matcher` (MPL-2.0)?

**Environment:** Apple M3, 8 cores, 24 GB, macOS 27.2.1, `rustc 1.97.0-nightly (2026-05-15)`, release builds. The machine was busy with other work (load average 6 to 8).

## Typing in a large tree

```sh
MOTE_BENCH_FILES=200000 cargo test --release --locked --features bench --test bench file_mentions_bench:: -- --ignored --nocapture
```

The [benchmark](../../tests/file_mentions_bench.rs) generates empty files across up to 10,240 nested directories under a temporary directory, and removes them afterwards. A key's time runs from the key to a ready menu, through the composer, the Lua plugin, the search and the ranking.

| | 50,000 files | 200,000 files |
| --- | --- | --- |
| First `@`, which starts the walk | 33 ms | 33 ms |
| Walk finished | 151 ms | 158 ms |
| Keys during the walk (10): median / max | 0.6 / 1.5 ms | 1.0 / 2.9 ms |
| Keys after it (71): median / p95 / max | 1.8 / 2.4 / 3.4 ms | 3.8 / 5.7 / 7.6 ms |

At 200,000 files the tree and its directories exceed the 200,000 entry limit, and the menu says so. The first `@` costs the 30 ms a search waits for a walk it started.

## Which matcher

```sh
git ls-files > /tmp/paths
cargo run --release --manifest-path experiments/08-file-mentions/matcher-compare/Cargo.toml -- /tmp/paths
```

The [comparison](matcher-compare/src/main.rs) runs against the current checkout. The results below are from the original 420-file tree and its 20 queries, each with the file a person typing it most plausibly wants. `nucleo-matcher` 0.3.1 ran with its path settings and a length tie break.

| | Mote | `nucleo-matcher` |
| --- | --- | --- |
| Wanted file first | 17 of 20 | 18 of 20 |
| Wanted file second | 2 | 1 |
| Not in the first 20 | 1 | 1 |
| 200,000 paths, `c` | 1.6 ms on up to 4 threads | 14.8 ms on 1 thread |
| 200,000 paths, `core` | 2.4 ms | 15.9 ms |
| 200,000 paths, `vwstr` | 2.6 ms | 5.0 ms |
| 200,000 paths, `zzzz` (no match) | 3.0 ms | 2.3 ms |

In that run the one query they differed on was `exthost`: Mote put `docs/design/extension-host.md` above `src/extensions/host.rs`.

## What this does not show

- Mote's ranking rules were adjusted while looking at these 20 queries, so the count favours Mote. It is not a blind test.
- The times do not compare matching alone on equal threads, and do not include drawing the frame.
- The files had just been written, so the walk read a warm file system cache. A cold cache, a network file system, Linux and a real repository with large ignore files were not measured.
- Memory use was not measured.
