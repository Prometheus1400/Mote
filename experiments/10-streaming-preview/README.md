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

Apple M3, 8 cores, 24 GB, macOS 27.2.1, rustc 1.97.0-nightly (d7f14d3d8 2026-05-15), release build. Other work was running on the machine; the load average was 3 to 6.

## Results

Medians, in milliseconds unless noted. "Last deltas" is the median of the last tenth, or of the last 100 where the reply was sent whole but for those.

| Case | 10 KiB | 100 KiB | 1,000 KiB |
| --- | ---: | ---: | ---: |
| Prose, in step: whole reply | 2.4 | 28 | 661 |
| Prose, in step: a delta, last deltas | 0.022 | 0.032 | 0.11 |
| Code block, in step: whole reply | 15 | 148 | 1,783 |
| Code block, in step: a delta, last deltas | 0.15 | 0.15 | 0.22 |
| One paragraph, in step: whole reply | 18 | 1,471 | not run |
| One paragraph, in step: a delta, last deltas | 0.30 | 2.7 | 29 |
| Prose, steady: whole reply | 229 | 2,316 | 23,780 |
| Prose, steady: last delta sent to drawn | 0.15 | 0.27 | 0.67 |
| Prose, slow filter: whole reply | 233 | 2,271 | 22,731 |
| Prose, slow filter: last delta sent to drawn | 6.6 | 8.9 | 7.8 |

Previews sent and not yet passed on by the session, at most, and the text they held:

| Case | 10 KiB | 100 KiB | 1,000 KiB |
| --- | ---: | ---: | ---: |
| Prose, steady | 1, 10 KB | 1, 102 KB | 1, 1.0 MB |
| Prose, slow filter | 6, 60 KB | 6, 613 KB | 6, 6.1 MB |

Peak resident memory of the process, one run of each, by `/usr/bin/time -l` with `MOTE_STREAM_MODE`:

| Case | 100 KiB | 250 KiB | 1,000 KiB |
| --- | ---: | ---: | ---: |
| Prose, in step | 23 MiB | 25 MiB | 37 MiB |
| One paragraph, in step | 35 MiB | 48 MiB | 128 MiB |

## What it shows

- Paragraphs and code blocks stay cheap: under 0.25 ms a delta at 1,000 KiB. Deltas of a model arrive far slower than that.
- A slow filter did not slow the reply. Waiting text was merged, so the screen was less than 10 ms behind at the end.
- One long paragraph is parsed and wrapped again from its start for each delta, so a delta costs more the longer it is: 2.7 ms at 100 KiB and 29 ms at 1,000 KiB.

## Why one long paragraph took 600 MiB

Before [#165](https://github.com/Prometheus1400/Mote/issues/165), a paragraph of 100 KiB peaked at 607 MiB and cost 13 ms a delta. The same probe at `dd949fc` and with the change, on matched inputs:

| One paragraph | Before | After |
| --- | ---: | ---: |
| Peak resident memory, 100 KiB | 607 MiB | 35 MiB |
| Peak resident memory, 250 KiB | 1,490 MiB | 48 MiB |
| Peak resident memory, 1,000 KiB | 5,842 MiB | 128 MiB |
| A delta at the end, 100 KiB | 12.7 ms | 2.7 ms |
| A delta at the end, 250 KiB | 33 ms | 7.0 ms |
| A delta at the end, 1,000 KiB | 142 ms | 29 ms |

- **Little of it was live.** A counting allocator, added for the investigation and not kept, saw at most 33 MiB allocated at once at 100 KiB, out of 45 GB allocated in the whole run.
- **Wrapping made the churn.** Of the 13 ms of a delta, `wrap_styled_line` took 13 ms, parsing 0.25 ms, and cloning the text and the rows under 0.2 ms. Wrapping made about 557,000 allocations, five or six for each character: an owned copy of its grapheme and of its style, and copies of both for its row.
- **macOS turned the churn into resident memory.** The same build peaked at 94 MiB when the allocator did each `realloc` as an allocation, a copy and a free instead of passing it to the system's.
- **Glyphs now borrow** their text and style from the line, which leaves about 28,000 allocations for the same delta.
- **The glyph array's capacity is rounded up to a power of two.** Without that, peak resident memory at 100 KiB was still about 200 MiB, most of it freed blocks of several MiB that the allocator had kept, one size for each delta.

Two seconds after the reply ended and the client shut down, the physical footprint that `vmmap` reported for a 100 KiB paragraph was 576 MB before and 21 MB after. For 1,000 KiB, sent whole but for the last 100 deltas, it was 13 MB before, when the few very large blocks were given back, and 60 MB after. The check that wrapping allocates less than once for two characters is [`tests/wrap_allocations.rs`](../../tests/wrap_allocations.rs).

## What it does not show

- No bytes are written to a terminal, so drawing and escape output are not included.
- No provider adapter runs, so parsing its stream is not included.
- Lists, tables, thinking and tool call previews were not measured.
- Waiting previews are counted from outside, as sent by the model and not yet passed on by the session. The terminal keeps only the newest one and is not counted.
