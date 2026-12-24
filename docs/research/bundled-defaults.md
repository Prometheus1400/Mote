# What changes when you create your first init.luau?

**[Startup policy accepted](../decisions/0056-bundled-defaults.md) · [Packaging accepted](../decisions/0057-embedded-luau-defaults.md) · [Tool defaults amended](../decisions/0070-native-tool-defaults.md) · [Declarative specs accepted](../decisions/0071-plugin-specs.md) · 2026-12-20** · [Source comparison](references/bundled-defaults.md) · [Host contract](../design/extension-host.md#starting-with-bundled-extensions)

You start Mote with no configuration. You have a working indicator, a queue preview, and tools for reading and editing files. Later you add one line to `init.luau` to load your Vim extension. What else changes?

## The first choice

| Startup policy | First launch without a file | A file that loads only Vim |
| --- | --- | --- |
| A. Start with the defaults every time (accepted) | Use the bundled set. | Add Vim. Keep the other defaults. |
| B. Let the user file own the list | Use the bundled set. | Load only Vim. The file must also select defaults or replacements for required roles before a session can open. |

**Why A won.** A user can add a shortcut without restating the bundled defaults. B gives a carefully maintained setup tighter control when a release adds defaults. With A, a new bundled widget can appear after an upgrade. An explicit way to start with an empty set could provide that control later if needed.

## What would ship?

| Responsibility | Starting point | Status |
| --- | --- | --- |
| Conversation and history | Replaceable Lua 5.4 [context manager](../decisions/0044-bundled-compaction.md) and [SQLite-default store](../decisions/0083-bundled-sqlite-session-store.md); JSONL remains an explicit store option. | Implemented design; see [session-resume storage measurements](../../experiments/06-session-resume/README.md) and [interactive startup/resume measurements](../../experiments/06-session-resume/interactive/README.md) for separate workloads. |
| Terminal behavior | Luau [working and queue widgets](../decisions/0025-working-and-queue-widgets.md), [widget ordering](../decisions/0024-widget-ordering.md) and [autocomplete ranking](../decisions/0031-autocomplete-ranking.md). Rust owns the draft, ordinary editing and terminal rendering. | Existing design |
| [Project guidance](project-guidance.md) | Separate Luau extensions contribute project instructions and the skill catalog. The skills extension also contributes autocomplete suggestions. | [Accepted](../decisions/0061-project-guidance.md) |
| [Coding tools](coding-tools.md) | Rust supplies the default tool handlers and definitions. Luau extensions can replace them through the shared registry. | [Amended](../decisions/0070-native-tool-defaults.md) |
| Execution | Rust owns the session, loop, tool dispatch, model transport and [MCP client](../decisions/0033-native-mcp-client.md). | Existing design |

The inventory describes extension loading. Model selection, credentials and which MCP servers to connect to are separate concerns.

## Disable one thing or replace one role

Suppose you want a custom editor tool and prefer to hide the queue. The names below are illustrative.

```lua
return {
    { "bundled.queue-preview", enabled = false },
    { "./rust-editor.luau", opts = { mode = "safe" } },
}
```

- **Disable** removes an entry before setup. The queue preview registers nothing. The session still delivers queued input and the working indicator remains visible.
- **Replace** selects a different implementation after setup. The sole replacement for `edit` wins. If replacements compete, [Mote warns and keeps the built-in](../decisions/0042-select-replacements.md) until the user selects one. Other tools, checks and listeners stay active. A replacement for a required role still has to satisfy the [session requirements](../decisions/0016-extension-load-failures.md).

This is why I’d give independently removable features separate entry points. They can share an ordinary library.

## How to distribute the defaults

[Decision 0057](../decisions/0057-embedded-luau-defaults.md) follows [Yazi’s packaging approach](references/bundled-defaults.md#yazi). Release builds embed readable Luau source. Development builds load those same files from the repository, so an idle reload picks up edits. The [host](../design/extension-host.md#where-the-host-gets-lua-54-source) applies the same rules to either source.

A separate runtime directory like [Neovim’s](references/bundled-defaults.md#neovim) makes shipped files easier to inspect and edit locally. Embedding keeps the shipped source and executable in sync. Users can still supply their own replacements. A command to export bundled source remains an option.

Packaging is independent of the startup policy. Neither approach establishes whether Mote can meet its [startup target](../brief.md#goals-and-constraints).
