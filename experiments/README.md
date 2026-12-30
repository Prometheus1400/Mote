# Experiments

Prototypes and benchmarks, with what they showed. Measurements describe the version they were run on. The [performance summary and targets](#performance) are below.

**Active benchmarks:** 06 (storage, interactive resume and launch, infinite-context), 08 (file mentions), 09 (agent processes), 10 (streamed replies), 03 and 07 where tests and latency probes still use them, and the runner `run_benchmarks.py` with its workload tiers. The rest are **historical prototypes**: they answered a design question and their result led to a decision or shipped code. Scripts from 03 and 06 are still used by tests and benchmarks, so do not delete them without checking `tests/`.

| Experiment | Question | Result |
| --- | --- | --- |
| [02 Replaceable services](02-replaceable-services/README.md) | Can a Pi event reliably answer a question? What happens to an aborted edit? | Pi fixtures only. They showed late and competing replies, and edits that land after an abort |
| [03 Inline rendering](03-inline-terminal-rendering/README.md) | What does one changing row cost? | Pi visits every retained component. Mote's own [startup and resize results](03-inline-terminal-rendering/release-reflow.md) are here too |
| [04 Rust reuse](04-rust-reuse/README.md) | Do the chosen crates and two Codex utilities build together? | Yes, in isolation. [Edit matching](04-rust-reuse/edit-matching.md) compares ways to find text |
| [05 Session loop](05-session-loop/README.md) | Can one task order steering, saving and closing a turn? | Yes, with scripted reports. Mote's session works this way |
| [06 Session resume](06-session-resume/README.md) | How do SQLite and JSONL compare as sessions grow? | Led to SQLite as the default. Also [interactive resume](06-session-resume/interactive/README.md) and [infinite-context](06-session-resume/infinite-context.md) |
| [07 Vim editor contract](07-vim-editor-contract/README.md) | Can a Lua editor support Vim motions? | Partly at first. The gaps led to [decision 0093](../docs/decisions/0093-editor-contract.md) |
| [08 File mentions](08-file-mentions/README.md) | Does `@` stay quick in a large tree, without an MPL matcher? | A few milliseconds a key at 200,000 files, and close to `nucleo-matcher` on 20 queries |
| [09 Agent processes](09-agent-processes/README.md) | What does a process per agent cost? | About 16 ms to start and 7 MiB each, with six plugins and no MCP servers |
| [10 Streamed replies](10-streaming-preview/README.md) | What does a long reply cost on its way to the screen? | Under 0.25 ms a delta for paragraphs and code blocks. One very long paragraph gets costly |

Tests and benchmarks use scripts from 03 and 06, so check `tests/` before moving them.

## Performance

**Updated 2026-12-30.** Numbers are from an Apple M3 Mac, release builds and an offline scripted model, unless noted. They measure terminal output, not when pixels change. How to run and add benchmarks is in [Testing](../docs/design/testing.md#benchmarks).

| What | Target | Measured |
| --- | --- | --- |
| Start to an editable prompt, short session | 50 ms | 24 ms median. The first run of a new binary took about 215–295 ms |
| Start to an editable prompt, 10,000 entries | 50 ms | **Missed**: 50–66 ms |
| Start a new session, 10,000 saved | 50 ms | 21 ms SQLite, 42 ms JSONL (medians) |
| Resize to stable output, 10,000 entries | | Within 104 ms, including the 75 ms wait |
| Ctrl+O | | Under 10 ms, without tool groups or Lua hooks |
| Key press in an `@` mention, 200,000 files | 50 ms | 7.6 ms at most once walked; 33 ms for the first `@` |
| Resume a 10 MiB session: prompt, then transcript | | 13 ms, then 134 ms (medians). One cold run took 355 ms |
| Start an [agent](../plugins/subagents/README.md) to its first model request, six plugins | | 16 ms median, 7 MiB. Up to 57 ms on a busy machine |

### Where the evidence is

| Question | Report |
| --- | --- |
| First frame, resize and terminal compatibility | [Release and resize measurements](03-inline-terminal-rendering/release-reflow.md) |
| SQLite against JSONL as sessions grow | [Session storage](06-session-resume/README.md) |
| Resume, as seen in the terminal | [Interactive resume](06-session-resume/interactive/README.md) |
| Launch with many saved sessions | [Interactive resume](06-session-resume/interactive/README.md#launch-with-many-saved-sessions) |
| Preparing a request from a large history | [Bundled manager](06-session-resume/infinite-context.md#preparing-a-request-with-the-bundled-manager) |
| A long streamed reply | [Streamed replies](10-streaming-preview/README.md) |
| Infinite-context search, recall and resume | [Infinite-context probe](06-session-resume/infinite-context.md) |
| Agents as processes: start and memory | [Agent processes](09-agent-processes/README.md) |
| Cost of a key press with the Vim plugin | [Vim editor contract](07-vim-editor-contract/README.md) |
| Indexing and typing in a large tree | [File mentions](08-file-mentions/README.md) |

### On GitHub

[`benchmarks.yml`](../.github/workflows/benchmarks.yml) runs the lists in [`run_benchmarks.py`](run_benchmarks.py), one workload at a time, on a release build without a network. The first [nightly run](https://github.com/Prometheus1400/Mote/actions/runs/52216937605) has numbers from Linux for all but the look switch, which has [its own](https://github.com/Prometheus1400/Mote/actions/runs/52218183747). Runners differ, so don't compare them with the table above.

| When | List | What |
| --- | --- | --- |
| Pull request or push to `main` changing the program, plugins, tests or benchmark inputs | `pr` | Mentions in 20,000 files, a large context with infinite-context, resume of 10 MiB with infinite-context |
| Each night | `nightly` | Those, larger sizes, storage up to 100 MiB, resume and start in a terminal, notices, Ctrl+O, looks and saved prompts |
| By hand | any, or `stress` | `stress` resumes 1,000 MiB. `only` picks workloads by name |

The run's summary compares each median with the last good run of the same list on `main`, and says so when there is none or it ran on another machine or compiler. A change in time never fails the job. A crash, a wrong or missing result and a workload that never ends do. The samples and logs are kept as an artifact for 90 days.

## Adding one

Create a numbered directory with a README that gives the question, the commands, the environment and versions, the results, and what they do not show. Keep small fixtures beside it and leave out bulky output. Never call a [real model](../docs/decisions/0080-offline-model-tests.md).
