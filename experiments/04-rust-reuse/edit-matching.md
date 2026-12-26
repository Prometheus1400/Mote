# Do Pi and Codex pick the same edit target?

**Reference check completed 2026-12-20** · [Tool research](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/coding-tools.md) · [Source comparison](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/coding-tools.md)

The [script](check-edits.sh) calls Pi’s installed `createEditTool` on a temporary file and runs the same inputs through Codex’s [line matcher](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/apply-patch/src/seek_sequence.rs#L12-L111) with start index zero and no end-of-file anchor. Each test file ends with a newline. Pi tries to replace the requested text with `X`. The Codex helper only locates a sequence of lines.

| File contents | Requested text | Pi coding-agent 1.10.0 | Codex matcher at `16dc7ef` |
| --- | --- | --- | --- |
| Two lines containing `A` | `A` | Rejected as ambiguous. File unchanged. | First line |
| `A` then `B` | Both lines | Replaced | First line |
| `A` with two trailing spaces, then `B` | Both lines without the spaces | Replaced | First line |
| `“A”` | `"A"` | Replaced | First line |

All four Pi cases passed. Rust ran four upstream tests and one comparison test covering all four rows. The full Codex patch engine can supply additional context and a different starting position. This check does not exercise its file writes, Mote, or performance.

## Reproduce

Run from the Mote root. Pass the directory containing the installed Pi packages. The script downloads one pinned Rust file, verifies its digest, compiles it in a temporary directory and removes the fixtures on exit.

```sh
bash experiments/04-rust-reuse/check-edits.sh ~/dotfiles/.pi
```

Recorded on macOS 27.2.1 arm64 with Node v26.11.1, `@earendil-works/pi-coding-agent` 1.10.0 and rustc 1.97.0-nightly (`d7f14d3d8`). The Pi runtime observation applies to the installed package. The separate source walkthrough uses pinned upstream revisions.
