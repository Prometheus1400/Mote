# Differential live rendering

**Implemented and independently verified · 2026-12-23**

Remove visible live-area flicker by adapting Codex's differential terminal drawing and synchronized frame transaction. Keep Mote's native scrollback, top-anchored composer and no-cursor-query startup. This is a rendering correction, not a layout redesign.

## Evidence and scope

Read-only inspection of `openai/codex` revision `16dc7ef1e1e334790a685683969d64c4190d66e7` found:

- [`custom_terminal.rs`](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/custom_terminal.rs#L740-L984) derives its terminal from Ratatui and computes cell updates, including wide-glyph overlap and blank-tail clearing.
- [`tui.rs`](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/tui.rs#L1706-L1811) wraps viewport changes, pending history insertion and live drawing in one synchronized update.
- [`custom_terminal.rs`](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/custom_terminal.rs#L657-L701) invalidates retained buffers when raw terminal operations change their contents.

Codex is the reference implementation for TUI mechanisms. Reuse compatible Rust code and tests with pinned attribution and license notices. Do not import its image rendering, pets, bottom-docked layout or cursor-position-query startup. Mote's source-backed replay remains governed by [Decision 0081](../decisions/0081-rebuildable-terminal-output.md).

## Delivery

| Milestone | Exit criterion | Status |
|---|---|---|
| Adapt drawing | Codex-derived cell diffs update ordinary live frames; unchanged frames do not rewrite rows. Raw terminal operations invalidate affected buffers. | Implemented |
| Atomic handoff | Live drawing and transcript insertion share balanced synchronized transactions, including cleanup after errors. | Implemented |
| Regression verification | Offline traces cover spinner/blink-only changes, backgrounds, wide glyphs, removed tails, resize/replay, viewer return and streaming acceptance without duplication. | Verified |
| Release verification | Full locked offline suite, formatting/build checks, and terminal probes pass. Record results below. | Verified |

Implementation owner: writer worker. Astra reviews the adaptation against the pinned source and independently verifies it. Composer blinking and theme matching proceed separately; their frame updates exercise the same diff path.

## Checks

```sh
cargo fmt --check
cargo check --locked --all-targets
CARGO_NET_OFFLINE=true CARGO_INCREMENTAL=0 sandbox-exec \
  -p '(version 1)(allow default)(deny network-outbound)' \
  cargo test --locked --no-fail-fast
cargo build --release --locked
```

Run the [terminal appearance probe](../../experiments/03-inline-terminal-rendering/appearance_probe.py) and targeted geometry/stream tests against the integrated build. Use only deterministic scripted model requests. Synchronized-output support varies by terminal; cell diffing must limit writes even where atomic output is unsupported.

## Results

Imported paths, license attribution and local adaptations are recorded in [Codex source notes](../../third_party/codex/README.md).

An isolated Rex capture with scripted offline replies (`/tmp/mote-rex-diff-gQGurV/raw.bin`) contains 50 balanced synchronized transactions, no scrollback purges and no cursor-position queries. Cursor blink transactions contain 58 or 60 bytes between synchronization markers and no line clears. The writer worker observed a running spinner update without a full-frame clear. These are terminal-output observations, not a measurement of perceived flicker. The session was cleaned up.

Independent final gate: **923 offline tests passed, 2 opt-in tests ignored**; formatting, locked all-target checks and release build passed. The release appearance probe passed **58 assertions**, including resize/scrollback order, exactly one composer separator after transcript, no leading gap on empty startup, theme/menu behavior and terminal restoration. Gate log: `/tmp/mote-codex-verified.M1yOzP/gate.log`; probe report: `/tmp/mote-codex-verified.M1yOzP/probe/report.json`.

Read-only review confirmed the imported diff logic against the pinned Codex source. Terminal I/O failures stop further rendering: a partial write leaves physical cursor state uncertain, so the sink rejects later draws instead of attempting a positional recovery. Best-effort synchronized-update closure and terminal-mode restoration remain available. Tests cover initial and mid-frame failures, Begin/End/flush failures, identical-content retries, same-size resize retries and cleanup.
