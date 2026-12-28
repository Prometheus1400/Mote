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
| Infinite-context search, recall and resume | [Infinite-context probe](../experiments/06-session-resume/infinite-context.md) |
| Agents as processes: start and memory | [Agent processes](../experiments/09-agent-processes/README.md) |
| Cost of a key press with the Vim plugin | [Vim editor contract](../experiments/07-vim-editor-contract/README.md) |
| Indexing and typing in a large tree | [File mentions](../experiments/08-file-mentions/README.md) |

Each report gives its commands. The benchmarks in `tests/suites/bench.rs` are built only with the `bench` feature, and each is ignored unless asked for:

```sh
cargo test --release --locked --features bench --test bench -- --list
```

## On GitHub

[`benchmarks.yml`](../.github/workflows/benchmarks.yml) runs the lists in [`run_benchmarks.py`](../experiments/run_benchmarks.py), one workload at a time, on a release build without a network. The first [nightly run](https://github.com/Prometheus1400/Mote/actions/runs/52216937605) has numbers from Linux for all but the look switch, which has [its own](https://github.com/Prometheus1400/Mote/actions/runs/52218183747). Runners differ, so don't compare them with the table above.

| When | List | What |
| --- | --- | --- |
| Pull request, push to `main` | `pr` | Mentions in 20,000 files, a large context with infinite-context, resume of 10 MiB with infinite-context |
| Each night | `nightly` | Those, larger sizes, storage up to 100 MiB, resume and start in a terminal, notices, Ctrl+O, looks and saved prompts |
| By hand | any, or `stress` | `stress` resumes 1,000 MiB. `only` picks workloads by name |

The run's summary compares each median with the last good run of the same list on `main`, and says so when there is none or it ran on another machine or compiler. A change in time never fails the job. A crash, a wrong or missing result and a workload that never ends do. The samples and logs are kept as an artifact for 90 days.

A new measurement prints its samples with [`measure.rs`](../tests/support/measure.rs) and gets a line in `run_benchmarks.py`. `suite_layout` fails for an ignored test that isn't there.

## Keeping it fast

- Do nothing on a routine frame that grows with the transcript.
- Show the first prompt before network requests, sign-in or model lists.
- Run slow file and database work off the UI and session tasks.
- Measure before adding an index or a cache, and record the command you used.

[Open work](open-work.md#performance) lists what has not been measured.
