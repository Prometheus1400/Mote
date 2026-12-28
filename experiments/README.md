# Experiments

Prototypes and benchmarks, with what they showed. Measurements describe the version they were run on. [Performance](../docs/performance.md) has the current summary.

**Active benchmarks:** 06 (storage, interactive resume, infinite-context), 08 (file mentions), 09 (agent processes), 03 and 07 where tests and latency probes still use them, and the runner `run_benchmarks.py` with its workload tiers. The rest are **historical prototypes**: they answered a design question and their result led to a decision or shipped code. Scripts from 03 and 06 are still used by tests and benchmarks, so do not delete them without checking `tests/`.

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

Tests and benchmarks use scripts from 03 and 06, so check `tests/` before moving them.

## Adding one

Create a numbered directory with a README that gives the question, the commands, the environment and versions, the results, and what they do not show. Keep small fixtures beside it and leave out bulky output. Never call a [real model](../docs/decisions/0080-offline-model-tests.md).
