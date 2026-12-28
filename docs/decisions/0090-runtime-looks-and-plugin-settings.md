# 0090. Swap a plugin's look at runtime and give plugins a small settings store

Status: Accepted
Date: 2026-12-26
Decision maker: Kaleb

## Context

The UI presets are to become one opt-in plugin with a `/preset` command that lists, switches and remembers a look. That plugin may move to its own repository, so it can use only the public API, and Rust must not know its name. Two things were missing. UI registrations commit only during setup, and a plugin had nowhere to remember a choice. This adds to the plugin model of [0016](0016-extension-load-failures.md) and [0086](0086-required-components-and-plugins.md).

## Decision

### `mote.ui.set_look(build | nil)`

1. `build` calls the ordinary UI registration functions: `register_ui_*`, `register_view`, `register_tool_detail` and `register_tool_display`. What it registers replaces what this owner registered in its previous call. `nil` removes it. Every other `register_*` function, `on`, `ui.set_theme`, `extensions.use` and a nested call raise inside `build`.
2. The swap is all or nothing. If `build` raises, the previous look stays and the caller gets the error.
3. `build` is synchronous and cannot await. No other callback can register in the middle of a swap, and a callback never leaves a look half applied.
4. An owner's look holds one place in the precedence order, set when its setup finishes. It beats the owner's own setup registrations, loses to later owners of the same rank (first-party, user plugin, `init.lua`), and keeps that place however often it changes.
5. The frontend sees a new look revision, drops what the old look had drawn (footer, views, composer style, notifier and tool caches) and replaces the transcript in place, as [Ctrl+O and resize do](0081-rebuildable-terminal-output.md). The turn, streamed text, open calls, draft, queue and notices are session or core state and are not touched.

A swap is not a host reload. A reload reads `init.lua` and every plugin again, resets all Lua state, cancels timers and waits for an idle session ([0014](0014-shared-luau-runtime.md), [0015](0015-idle-only-reload.md)). Switching a look must work during a turn and must not disturb other plugins. It also has no way to say which look to load, short of writing it to disk first.

Rejected: registering every look at load and selecting one by name, which makes Rust own the list of looks and cannot load one later; a handle per registration to remove one at a time, which shows a mixed look between calls; and allowing all registrations, which would need removal rules for tools, hooks and commands that a look does not need.

### `mote.settings.get(key[, default])` and `mote.settings.set(key, value)`

One JSON file per owner in `plugin-settings/`, under the directory that holds `theme.json`. An owner reaches only its own file. The directory is mode 0700 and files are 0600. A write takes a per-owner lock file, reads, changes one key and renames a new file into place, so two processes keep each other's keys and the last write to a key wins. An owner is limited to 64 KiB. The file name is a lowercased, shortened form of the owner plus a hash of the whole of it, so path separators, `..`, long names and case-insensitive file systems are safe. The file also records its owner, and a mismatch is refused.

A missing file is empty. A malformed one is reported once as the owner's diagnostic and is never overwritten; `get` returns the default. `set` returns `true`, or `nil` and a message, so a full disk or a damaged file does not abort a command. It raises only for a bad key or a value that is not JSON. With no settings directory (tests and embedding hosts that set none), `get` returns the default and `set` returns the message.

Rejected: a shared settings file, where one plugin's damage or size affects all; and session records, which are per session while a look is a user preference.

### Related fixes

- **Relative `require`.** `package.loaded` was keyed by the spelling, so two folders that each required `./draw.lua` shared the first one. Relative names are now cached by what they resolve to.
- **Open calls across a redraw.** Ctrl+O, resize or a swap during a tool call lost the call's arguments from its row. The tool tracker now keeps unfinished calls.
- **Replayed notices.** With no notifier, or one that returned `nil`, a redraw dropped the notice instead of using the native look. This affected Ctrl+O and resize too.

## Switch cost

Measured 2026-12-26. From the key press that calls `set_look` to the replaced transcript being written to the in-memory terminal, alternating the Codex and Claude Code presets over a resumed session of 120 turns. The redraw holds the newest 1,000 rows, the [collapsed replay budget](0088-in-place-expansion.md). 41 switches per invocation, three invocations.

| Median | Range |
| --- | --- |
| 12.9 to 13.2 ms | 11.4 to 45.1 ms |

Environment: Apple M3, macOS 27.2.1, rustc 1.97.0-nightly (d7f14d3d8 2026-05-15), release build, one-minute load average 2.4 to 3.8. It excludes a real terminal's drawing time and an expanded transcript, which redraws up to 4,000 rows. Command:

```sh
cargo test --release --locked --test plugins looks::look_switch_cost -- --ignored --nocapture
```

## Consequences

- **Benefit.** A look can be a plugin's runtime choice, and the preset plugin needs nothing private.
- **Cost.** A swap rewrites the visible transcript, so rows older than the replay budget leave it, as with Ctrl+O. View focus is lost.
- **Limits.** Do not call `set_look` from a drawing hook: each redraw would start another. Settings are keyed by owner name; for a path plugin that is the path as written in `init.lua`, so moving the plugin or respelling the path starts empty.
- **Checks.** Host tests cover refused registrations, nesting, failure, precedence, `nil`, settings isolation and damage, and `require`. `src/extensions/settings.rs` covers hostile names, the size limit, file modes and two writing processes. `tests/looks.rs` switches looks in the real loop while idle, while streaming, during a tool call and from a tool, with a scripted model.
