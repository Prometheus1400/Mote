# 0087. Add newline keys, line editing and an external editor

Status: Accepted
Date: 2026-12-26
Decision maker: Kaleb (requested the features; delegated the details below)

## Context

Most terminals send the same byte for Enter and Shift+Enter, so multi-line prompts depended on Ctrl+J. Long drafts had no way into a real editor, and the default editor lacked common word and line keys. The design has to respect [input precedence](0052-input-precedence.md), a [replaceable editor](0026-composer-editing-behavior.md) and [native scrollback](0081-rebuildable-terminal-output.md).

## Decision

**Newlines.** Ctrl+J and Shift+Enter insert one. So does Enter directly after an unescaped `\`, replacing that backslash in one undo step; this works in every terminal. An odd run of backslashes ends in an unescaped one. An even run, an active selection or a cursor elsewhere submits. These are default behavior, so a selected editor, an open menu's selected match and global shortcuts see the key first.

**Keyboard protocol.** Push kitty flags `disambiguate` and `alternate keys` without a support query, as [Codex does](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/terminal_capabilities/keyboard_modes.rs). Terminals without the protocol ignore the push. crossterm's query can wait two seconds. Each screen has its own flag stack, so the viewer pushes and pops its own entry. Request xterm `modifyOtherKeys` only when tmux reports `extended-keys-format csi-u`: crossterm 0.29 cannot parse the default `CSI 27;…~` form. Chords that legacy encodings merge with Tab, Escape, Backspace or Enter keep those meanings. `MOTE_DISABLE_KEYBOARD_ENHANCEMENT=1` opts out.

**External editor.** Ctrl+G or `/editor` opens the draft in `$VISUAL`, `$EDITOR` or `vi`. Words are split with shell quoting and never expanded. The draft is a `0600` Markdown file in a private directory that is always removed. Success replaces the draft in one undo step. Any failure keeps it and shows a notice.

The action is wired like [Interrupt](0051-interrupt-shortcut.md): a global action named `external-editor` opens the editor after its Lua callback. Registering one moves the binding, so the Ctrl+G default stops. Without a host, the default still works. A bundled Lua action would have failed that last requirement.

**Terminal handoff.** Input stops, the live region is removed, then modes are left in reverse order. The event loop keeps running and the sink holds its output, as it does behind the viewer. Live events are applied as they arrive, so overflow recovery works as usual. A terminal resized meanwhile is measured on return. Leaving Mote waits for the editor.

## Consequences

Ctrl+Y inserts only the last deletion; there is no kill ring. Tmux needs `extended-keys on` and `extended-keys-format csi-u` for Shift+Enter. An editor that prints to the main screen leaves that text in scrollback.

crossterm discards the base-layout key, so Ctrl chords typed on a non-Latin layout may not match under the kitty protocol. The opt-out restores the legacy encoding. A fatal session error while the editor is open loses that edit, as it loses any unsent draft.

Checks: `tests/composer_editing.rs`, `tests/external_editor.rs` and the unit tests in `input.rs`, `terminal_modes.rs` and `external_editor.rs`.
