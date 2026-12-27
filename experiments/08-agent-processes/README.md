# Agents as processes

**Measured 2026-12-27** on `d167ad9` plus the uncommitted `mote.stash` change · Apple M3, 24 GB, macOS 27.2.1 · rustc 1.97.0-nightly, release build

Every agent of [`mote.subagents`](../../plugins/subagents/README.md) is a Mote process of its own. What does that cost?

```sh
cargo build --release --locked
python3 -I experiments/08-agent-processes/measure.py
```

[The script](measure.py) starts `mote --headless --json` with the options the plugin uses, and serves the model itself. No real model is called. It takes about 4 seconds.

## Results

Medians of 15 runs, after 2 to warm up. The script ran three times in a row and its medians differed by at most 0.3 ms for one agent and 2 ms for four.

| | No plugins | 6 plugins |
| --- | --- | --- |
| Start to the first request to the model | 11 ms | 16 ms |
| Four started together | 12–14 ms | 17–19 ms |
| End, once its input is closed | 0.7 ms | 1.0 ms |
| Memory of one, waiting for its first answer | 5.7 MiB | 6.7 MiB |
| Memory of four together | 23 MiB | 27 MiB |

Memory is the physical footprint, as Activity Monitor shows it. Resident memory is 20 and 21 MiB, but most of that is the program file, which all of them share.

**On a busy machine it is slower.** Two runs a few minutes earlier, with other builds going, had medians of 27–57 ms for one agent and 32–89 ms for four.

So a process per agent is not what makes an agent slow or large: a model takes far longer to answer.

## Not measured

- Memory during a long conversation, or while tools run
- MCP servers. Each agent starts its own, which can cost more than Mote itself
- The first start after a build or a restart, and Linux
- The work of the main Mote while it follows several agents
