# 0112. Do not migrate old model choices

Status: Accepted (2026-12-27)
Date: 2026-12-27
Decision maker: Kaleb

## Context

[0084](0084-host-owned-model-selection.md) moved the model chosen in a session from the settings file into the session's history. For JSONL sessions from before, it kept a lookup in the settings, by session and store folder, and a write that moved the choice over. It made the host treat one bundled store differently: `store.open` could return `legacy_jsonl`.

Mote is in active development and its rule is not to read old data.

## Decision

Delete the migration, the `legacy_jsonl` field and the per-session choices in the settings file. This replaces the paragraph of 0084 about legacy JSONL sessions. The rest of 0084 stands.

A session opens with the model given at launch, else the one saved in its history, else the default, else none, with every store. Opening it writes no choice. JSONL remains a [supported store](0083-bundled-sqlite-session-store.md).

## Consequences

An old JSONL session whose choice was saved only in the settings opens with the default model. Choose again with `/models` to save it. Old entries in the settings file are ignored, and dropped when Mote next writes the file.
