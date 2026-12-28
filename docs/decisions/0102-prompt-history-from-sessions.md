# 0102. Read earlier prompts from saved sessions

Status: Accepted (2026-12-27); [0114](0114-central-session-storage.md) proposes a different default store location
Date: 2026-12-27
Decision maker: Kaleb

## Context

Up, Down and Ctrl+R need earlier prompts, including those of earlier runs. Every delivered prompt, steering message and follow-up is already saved as a user entry in its session. Codex keeps a [separate history file](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/message-history/src/lib.rs#L1) for all sessions. Pi fills its history from the session's messages. The plan for this feature proposed a file at `<data>/prompt-history.jsonl`.

## Decision

Mote keeps no history file. Saved prompts are read from the selected store through `list` and `read`. What the current process submitted, slash commands included, is kept in memory on top. No store method is added.

- **One copy.** Deleting a session, or a project's store, removes its prompts. A file in the data directory would collect the prompts of every project and keep them after the sessions are gone.
- **The store's policy holds.** A store that keeps nothing, encrypts or keeps data elsewhere would otherwise still leave prompts in a plain file.
- **Less to own.** No file format, permissions, trimming, locking between processes or setting to turn saving off.
- **Every store works**, including a plugin's, without knowing about recall.

Alternatives: the history file, which is fast, orders prompts by time and remembers commands across runs; or an optional `prompts` method on the store, which would let SQLite answer with one query at the price of a larger contract.

## Consequences

- Slash commands, and anything else that is not a user entry, are forgotten when Mote quits.
- Records have no time. Prompts are ordered by session, the open one first, and the search can only show when a session was last used. A store without times, such as JSONL, offers other sessions in the order it lists them.
- There is no way to keep a prompt out of recall short of deleting its session. It is saved there anyway.
- Recall covers the current store, which by default is the current directory's `.mote/store`.
- A read is bounded to 500 prompts, 10,000 records and 100 sessions, and runs in the background on the first Up or Ctrl+R. Startup does not read anything extra.
- Measured on 2026-12-27 (release build, macOS 27.2, Apple M3, a loaded machine, one run each), reading a store where one record in ten is a prompt and the rest are 2 KiB: 10,000 records in one session took 40 ms from SQLite and 150 ms from JSONL; 500 sessions of 20 records took 24 ms and 93 ms. Run it with `cargo test --release --locked --test ui recall::time_reading -- --ignored --nocapture`. Not measured: Linux, a cold disk cache, and tool outputs far larger than 2 KiB.

If reading proves too slow or too narrow, the optional store method can be added without changing what the user sees.
