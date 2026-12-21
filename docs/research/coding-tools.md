# How much of an edit belongs in Luau?

**[Tool set and responsibilities accepted](../decisions/0058-bundled-coding-tools.md) · 2026-12-20** · [Reference walkthrough](references/coding-tools.md) · [Rust reuse](../design/source-map.md#tool-system)

The model asks to replace `timeout = 5` with `timeout = 10`. The file contains that line under both `[client]` and `[server]`. Should the tool ask for more context, or can it identify the intended section?

In our [isolated checks](../../experiments/04-rust-reuse/edit-matching.md), Pi rejected a repeated target. Codex’s line matcher picked the first occurrence within its search range. A patch can narrow that range with context. Both accepted curly quotes where the request used straight quotes. An extension author may reasonably want stricter matching or a tool that understands configuration sections.

## Who handles an edit?

**Luau picks the change. Rust reads and writes the file.** A plain text editor could ask for more context on duplicate matches. A TOML-aware replacement could select `[client]` by name. Neither needs a new Rust editing algorithm.

One possible interface is a checked write. Give Rust the path, original text and updated text. If the file has changed since the read, report a conflict. Otherwise write the updated text. Keep the read and write inside the original tool call. This simple approach passes the whole file across the boundary and cannot prevent an outside process racing the final write.

A complete Rust patch engine would make sense if Mote chose a specific patch format. I’d leave that out for now.

## Tools on first launch

| Tool | Luau behavior | Rust capability |
| --- | --- | --- |
| `read` | Choose the requested range, result format and guidance for reading more. | Stream a bounded range and report where it ended. |
| `write` | Define creation and overwrite behavior. | Create directories and write the supplied content. Coordinate writes with edits to the same file. |
| `edit` | Select targets, explain ambiguity and report the change. | Check the original text and write the new text. |
| `shell` | Describe commands, working directory and output to the model. | Start one process per call, stream progress, retain bounded output and handle cancellation. |
| `codemode` | Expose the [built-in parallel execution tool](../decisions/0009-code-mode-and-sequential-calls.md). | Run JavaScript and dispatch permitted child calls through the tool system. |

The shell can run tests and search with installed commands. A dedicated `grep` tool could later give Code Mode structured matches without parsing shell output. [Fuzzy file lookup for the composer](references/coding-tools.md#search-and-navigation) serves a different purpose.

The precise matching rules and tool schemas remain open. [Tool availability](../decisions/0012-tool-availability.md), replacement, checks and nested visibility apply equally to bundled and user tools.
