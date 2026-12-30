# Cost of a streamed reply

**Status: offline benchmark run · 2026-12-30**

What does one long reply cost on its way to the screen, and does a slow reply filter let previews pile up? `tests/stream_preview_bench.rs` sends a scripted reply in deltas of 100 bytes through the agent loop, the session and the terminal core of the real loop, 120 by 40 cells. As a provider does, the model sends the whole text so far with each delta. The terminal is a sink that only reads how far the reply has been drawn.

```sh
cargo test --locked --release --features bench --test bench --no-run
for kib in 10 100 1000; do
  MOTE_STREAM_KIB=$kib MOTE_STREAM_REPEAT=3 cargo test --locked --release --features bench \
    --test bench stream_preview_bench:: -- --ignored --nocapture
done
```

`MOTE_STREAM_MODE` runs only the cases with that text in their name. The 10 KiB runs were repeated 5 times, the others 3. A run of 1,000 KiB repeated 3 times takes about 3 minutes.

- **In step:** a delta is sent once the one before it is on screen, so its time is what the path costs.
- **Steady:** a delta is sent after a sleep of 1 ms, which took about 2.2 ms. The total is set by that pace.
- **Slow filter:** as steady, with a reply filter in Lua that keeps the processor for 5 ms on each call and returns the text unchanged.

The reply is **prose** in paragraphs of 400 bytes, one fenced **code block**, or **one paragraph**: lines with no blank line between them. Above 100 KiB the single paragraph is sent whole but for its last 100 deltas, which are the ones timed.

Apple M3, 8 cores, 24 GB, macOS 27.2.1, rustc 1.97.0-nightly (d7f14d3d8 2026-05-15), release build. Another agent was building and testing on the machine; the load average was 2 to 8.

## Results

Medians, in milliseconds unless noted. "Last deltas" is the median of the last tenth, or of the last 100 where the reply was sent whole but for those.

| Case | 10 KiB | 100 KiB | 1,000 KiB |
| --- | ---: | ---: | ---: |
| Prose, in step: whole reply | 4.9 | 52 | 911 |
| Prose, in step: a delta, last deltas | 0.039 | 0.058 | 0.14 |
| Code block, in step: whole reply | 16 | 152 | 1,920 |
| Code block, in step: a delta, last deltas | 0.15 | 0.16 | 0.22 |
| One paragraph, in step: whole reply | 66 | 7,023 | not run |
| One paragraph, in step: a delta, last deltas | 1.2 | 13 | 144 |
| Prose, steady: whole reply | 227 | 2,285 | 22,942 |
| Prose, steady: last delta sent to drawn | 0.19 | 0.40 | 0.20 |
| Prose, slow filter: whole reply | 230 | 2,414 | 23,193 |
| Prose, slow filter: last delta sent to drawn | 6.5 | 8.6 | 6.3 |

Previews sent and not yet passed on by the session, at most, and the text they held:

| Case | 10 KiB | 100 KiB | 1,000 KiB |
| --- | ---: | ---: | ---: |
| Prose, steady | 1, 10 KB | 1, 102 KB | 1, 1.0 MB |
| Prose, slow filter | 6, 54 KB | 7, 623 KB | 25, 25 MB |

Peak resident memory of the process, one run of each, by `/usr/bin/time -l` with `MOTE_STREAM_MODE`:

| Case | 100 KiB | 250 KiB | 1,000 KiB |
| --- | ---: | ---: | ---: |
| Prose, in step | 24 MiB | 26 MiB | 36 MiB |
| One paragraph, in step | 608 MiB | 1,491 MiB | 5,839 MiB |

## What it shows

- Paragraphs and code blocks stay cheap: under 0.25 ms a delta at 1,000 KiB. Deltas of a model arrive far slower than that.
- A slow filter did not slow the reply. Waiting text was merged, so the screen was less than 10 ms behind at the end.
- One long paragraph costs more with each delta, in time and in memory. At 10 KiB that is about 1 ms a delta. At 100 KiB it is 13 ms and 600 MiB. Why it takes that much memory was not looked into.

## What it does not show

- No bytes are written to a terminal, so drawing and escape output are not included.
- No provider adapter runs, so parsing its stream is not included.
- Lists, tables, thinking and tool call previews were not measured.
- Waiting previews are counted from outside, as sent by the model and not yet passed on by the session. The terminal keeps only the newest one and is not counted.
