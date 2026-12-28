# Performance

**Updated 2026-12-27.** Numbers are from an Apple M3 Mac, release builds and an offline scripted model, unless noted. They measure terminal output, not when pixels change.

| What | Target | Measured |
| --- | --- | --- |
| Start to an editable prompt, short session | 50 ms | 24 ms median. The first run of a new binary took about 215–295 ms |
| Start to an editable prompt, 10,000 entries | 50 ms | **Missed**: 50–66 ms |
| Resize to stable output, 10,000 entries | | Within 104 ms, including the 75 ms wait |
| Ctrl+O | | Under 10 ms, without tool groups or Lua hooks |
| Key press in an `@` mention, 200,000 files | 50 ms | 7.6 ms at most once walked; 33 ms for the first `@` |
| Resume a 10 MiB session: prompt, then transcript | | 13 ms, then 134 ms (medians). One cold run took 355 ms |
| Start an [agent](../plugins/subagents/README.md) to its first model request, six plugins | | 16 ms median, 7 MiB. Up to 57 ms on a busy machine |

## Where the evidence is

| Question | Report |
| --- | --- |
| First frame, resize and terminal compatibility | [Release and resize measurements](../experiments/03-inline-terminal-rendering/release-reflow.md) |
| SQLite against JSONL as sessions grow | [Session storage](../experiments/06-session-resume/README.md) |
| Resume, as seen in the terminal | [Interactive resume](../experiments/06-session-resume/interactive/README.md) |
| Memory search, recall and resume | [Memory probe](../experiments/06-session-resume/memory.md) |
| Agents as processes: start and memory | [Agent processes](../experiments/09-agent-processes/README.md) |
| Cost of a key press with the Vim plugin | [Vim editor contract](../experiments/07-vim-editor-contract/README.md) |
| Indexing and typing in a large tree | [File mentions](../experiments/08-file-mentions/README.md) |

Each report gives its commands. The benchmarks in `tests/suites/bench.rs` are built only with the `bench` feature, and each is ignored unless asked for:

```sh
cargo test --release --locked --features bench --test bench -- --list
```

## Keeping it fast

- Do nothing on a routine frame that grows with the transcript.
- Show the first prompt before network requests, sign-in or model lists.
- Run slow file and database work off the UI and session tasks.
- Measure before adding an index or a cache, and record the command you used.

[Open work](open-work.md#performance) lists what has not been measured.
