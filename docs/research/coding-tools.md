# How much of an edit belongs in Luau?

**Native defaults and responsibilities accepted** · [Decision 0070](../decisions/0070-native-tool-defaults.md) · 2026-12-20 · [Reference walkthrough](references/coding-tools.md) · [Rust reuse](../design/source-map.md#tool-system)

The model asks to replace `timeout = 5` with `timeout = 10`. The file contains that line under both `[client]` and `[server]`. Should the tool ask for more context, or can it identify the intended section?

In our [isolated checks](../../experiments/04-rust-reuse/edit-matching.md), Pi rejected a repeated target. Codex’s line matcher picked the first occurrence within its search range. A patch can narrow that range with context. Both accepted curly quotes where the request used straight quotes. An extension author may reasonably want stricter matching or a tool that understands configuration sections.

## Who handles an edit?

**The selected implementation picks the change.** Native Rust defaults and Luau replacements can use the same public checked write: Rust reads and writes the file. A plain text editor could ask for more context on duplicate matches. A TOML-aware replacement could select `[client]` by name. Neither needs a new Rust editing algorithm.

One possible interface is a checked write. Give Rust the path, original text and updated text. If the file has changed since the read, report a conflict. Otherwise write the updated text. Keep the read and write inside the original tool call. This simple approach passes the whole file across the boundary and cannot prevent an outside process racing the final write.

A complete Rust patch engine would make sense if Mote chose a specific patch format. I’d leave that out for now.

## Tools on first launch

| Tool | Default Rust behavior | Replacement boundary |
| --- | --- | --- |
| `read` | Define range and result behavior. | Rust provides bounded file reads; Luau may replace the tool. |
| `write` | Define creation and overwrite behavior. | Rust writes content; Luau may replace the tool. |
| `edit` | Select targets, explain ambiguity and report the change. | Rust exposes checked write; Luau may replace the tool. |
| `shell` | Define command interface and result. | Rust runs one process per call; Luau may replace the tool. |
| `codemode` | Define script interface and result. | Rust runs JavaScript and dispatches child calls; Luau may replace the tool. |

The shell can run tests and search with installed commands. A dedicated `grep` tool could later give Code Mode structured matches without parsing shell output. [Fuzzy file lookup for the composer](references/coding-tools.md#search-and-navigation) serves a different purpose.

All five have native Rust defaults and can each be replaced by Luau without a mandatory wrapper ([Decision 0070](../decisions/0070-native-tool-defaults.md)). Replacement conflicts follow [Decision 0071](../decisions/0071-plugin-specs.md). Precise matching rules and schemas remain open. [Tool availability](../decisions/0012-tool-availability.md), replacement, checks and nested visibility apply equally to bundled and user tools.
