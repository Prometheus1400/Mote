# Release binary reflow probes (9E)

Status: measured 2026-12-23 on Apple M3, macOS 27.2.1 arm64 (Python 3.15.3, Rex 1.0.2-preview.1, tmux 3.8a, WezTerm 20240203-110809-5046fc22). No live provider, account, or network is used.

`release_reflow_probe.py` reuses the offline helpers in `first_frame.py`, `release_probe.py` and `replay_probe.py`. It copies the exact binary outside the repo, checks its SHA-256, gives each run a throwaway `HOME`, store, working directory and no-op Luau init under `HOME`, and wraps launch in `env -i` and `sandbox-exec` with network-outbound denied. Each terminal driver uses only its own private instance and closes it in a `finally` block.

## Commands

Build the release binary, then copy it to a stable path if you need to compare artifacts:

```sh
cargo build --release --locked --offline
mkdir -p /tmp/mote-9e-after-bin
cp target/release/mote /tmp/mote-9e-after-bin/mote
shasum -a 256 target/release/mote /tmp/mote-9e-after-bin/mote
```

Run the pty timing probe (scripted history, fresh pty, sequential width resizes 80 -> 50 -> 80 columns at 30 rows):

```sh
python3 -B experiments/03-inline-terminal-rendering/release_reflow_probe.py timing \
  --binary target/release/mote --output /tmp/mote-9e-after-timing \
  --entries 10,10000 --runs 5 --resize 50,80 --save-raw --require-replay \
  --quiet-ms 300 --startup-timeout 8 --stable-timeout 8 --echo-timeout 3
```

`--require-replay` fails a resize missing the visible clear, saved-line purge or final transcript marker. Omit it for the pre-replay baseline. A run writes `summary.json`, `metadata.json` (binary SHA, git state, versions, options) and `timing-e*-r*.json`.

Run the isolated saved-history matrix on the actual binary (pre-launch shell markers in screen and scrollback, marked temp JSONL session, draft key, shrink and grow):

```sh
python3 -B experiments/03-inline-terminal-rendering/release_reflow_probe.py matrix \
  --binary target/release/mote --output /tmp/mote-9e-after-matrix \
  --terminals rex,tmux,wezterm --entries 10 \
  --resize-sequence 50x30,57x30,80x30 --draft-key Q
```

`--entries` accepts any positive even count, including `10000` (full-scrollback capture of 10,000 entries is much heavier). Each terminal/case writes `01-initial-*`, optional `02-draft-*`, and `03-after-resize-*` / `04-after-resize-*` `.active.txt`, `.full.txt`, `.active.vt`, `.full.vt`, `.meta.json`, plus `metadata.json` and the root `summary.json`. Marker counts are in the full capture (screen plus saved lines) and active capture; pre-launch markers are reported separately from seeded Mote markers so terminal-policy clears are not confused with transcript loss. Use the same command on the saved baseline and the post-9C binary and diff the two `summary.json` files.

## What the timing numbers mean

- `spawn_to_first_editable_ms`: spawn to caret plus placeholder in a stripped pty frame.
- `resize_to_stable_ms`: resize trigger to the last emitted byte, once no new byte arrived for `quiet_ms`; `resize_to_stable_confirmed_ms` additionally includes the quiet confirmation window. `stable` is false if bytes never stopped for the configured budget. For the 10,000-entry pre-9C baseline, startup history is still streaming when the bounded startup wait ends, so the resize output and stability flag include that ongoing history draw.
- `resize_to_key_echo_ms`: resize trigger to the key echoed beside the caret in the draft.
- `debounce_to_replay_ms`: resize trigger to the first screen erase (`ESC[2J` or `ESC[3J`) or, without an erase, to the first transcript tail. This includes the 75 ms debounce, scheduling and preparation before the writer clears the screen.
- `rendering_ms`: first erase/tail to last emitted byte when stable.
- `replay_count`: occurrences of the exact final seeded assistant tail `seed-tail-<entries>` after the resize trigger. `replay_bytes`: bytes from the first erase (or first tail if no erase) to the end of that resize burst. `erase_visible_count` / `erase_scrollback_count` count `ESC[2J` / `ESC[3J`.
- `output_events` counts pty reads, not history reads. Measure the latter separately with the source fixture below.

## Pre-9C baseline measurements

Binary: `/tmp/mote-phase9-baseline/mote-release-pre9`, SHA-256 `627d5399828a8ecad43fa6d8264e63b9e7864aded211a9ea775cb8aff45ff73d`, 28,169,904 bytes (identical to `target/release/mote` at measurement; git HEAD `59fa1344` with dirty worktree). Raw outputs: `/tmp/mote-9e-before-timing/` and `/tmp/mote-9e-before-matrix/`.

Timing (`--entries 10,10000 --runs 1 --resize 50,80 --quiet-ms 300 --startup-timeout 8 --stable-timeout 8 --echo-timeout 3`):

| entries | first editable | startup stable within 8s | pre-resize key echo | resize 50: key echo / stable / output | resize 80 (final): key echo / stable / output | replay count / bytes | erase 2J / 3J |
|---:|---:|---|---:|---|---|---:|---:|
| 10 | 245.2 ms | yes, 246.7 ms | 0.2 ms | 0.4 ms / 0.8 ms / 1,947 B | 0.3 ms / 0.7 ms / 2,001 B | 0 / 0 | 0 / 0 |
| 10,000 | 53.3 ms | no (still streaming) | 151.4 ms | 221.7 ms / not stable in 8 s / 2,093,056 B | 76.2 ms / not stable in 8 s / 1,597,440 B | 0 / 0 | 0 / 0 |

The 10,000-entry baseline had not settled within 8 s after either resize, so no final `resize_to_stable_ms`, debounce, or rendering split is claimed. Its output bytes are dominated by the continuing initial history draw.

Saved-history matrix (`--terminals rex,tmux,wezterm --entries 10 --resize-sequence 50x30,80x30 --draft-key Q`):

| terminal | pre-launch markers present | initial transcript (full) | after 50x30 (full / active) | after 80x30 (full / active) | draft visible after resizes |
|---|---:|---:|---:|---:|---|
| Rex | 7 / 36 | 11 / 11 | 11 / 6 | 11 / 10 | yes |
| tmux | 36 / 36 | 11 / 11 | 11 / 6 | 11 / 10 | yes |
| WezTerm | 7 / 36 | 11 / 11 | 9 / 9, missing `MOTE-A-5`, `MOTE-TAIL-10` | 9 / 9, still missing both | yes |

WezTerm lost the last assistant marker pair on shrink and did not recover it on grow. Shell markers missing at launch are counted separately from transcript loss.

## Release results

Release SHA-256 `844540e5bb3397af779e655041163fd06435b7632b12daf3154b9109f6757466`. Five runs per history, medians in milliseconds except bytes. The 75 ms debounce is included in time to first erase. Separate medians need not sum to the total.

| Entries | Width | First editable | Key echo | First erase | Erase to last byte | Stable | Replay bytes |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10 | 50 | 24.3 | 0.4 | 78.2 | 0.2 | 78.4 | 2,993 |
| 10 | 80 | 24.3 | 0.2 | 78.0 | 0.2 | 78.2 | 3,683 |
| 10,000 | 50 | 56.6 | 0.4 | 86.7 | 7.0 | 93.6 | 74,115 |
| 10,000 | 80 | 56.6 | 0.4 | 85.8 | 13.2 | 99.6 | 92,418 |

The 50 ms startup target was missed on two short launches (including 294.6 ms on first execution of the copy) and all five long launches (55–66 ms). The long history settled within 104 ms after every resize, compared with no stable output within 8 seconds in the baseline. These PTY measurements do not time physical display updates.

The probe sends a key immediately after changing size. With crossterm 0.29’s default Unix event source, four of twelve stages echoed the key but never redrew. Its `src/event/source/unix/mio.rs` can return a key before handling a simultaneous signal. Mote enables `use-dev-tty` so the resize pipe stays readable. All 20 stages then produced exactly one clear, purge and transcript tail.

Repeat the matrix command with `--entries 60`. Across both sizes and all three terminals, each of the 18 post-resize scrollback captures contained the draft and all 11 or 61 transcript markers once, in order, with unchanged padding. No pre-launch markers remained. The [tmux appearance probe](appearance_probe.py) passed all 57 checks.

## Bounded source preparation

`cargo test --release --offline --locked --test ui reflow_source::replay_stats_report_small_and_long_histories -- --nocapture` lays out one-line assistant records (`stat N`) at 80×24 without plugins. This isolates the in-memory source path, not JSONL or terminal I/O. Peak source counts retained payload bytes, not process memory or temporary allocations. The baseline had no equivalent counters.

| Entries | Pages | Records read | Rows emitted | Peak source | Preparation (one run) |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 10 | 1 | 10 | 10 | 61 B | 0.19 ms |
| 10,000 | 16 | 1,024 | 1,000 including the viewer notice | 9,217 B | 6.85 ms |
