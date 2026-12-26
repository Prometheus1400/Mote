# What does a Vim motions plugin need from Mote?

**Answered · 2026-12-26** · Closed by [Decision 0093](../decisions/0093-editor-contract.md) · [Reference notes](references/vim-editors.md) · [Probe results](../../experiments/07-vim-editor-contract/README.md) · [Implementation plan](../implementation/vim-motions.md)

[Decision 0026](../decisions/0026-composer-editing-behavior.md) says a Lua extension can implement Vim over the Rust draft. The hook exists: `mote.register_editor` sees every composer key first, returns edit, undo, menu and submit requests, and falls back to default editing when it defers or fails. Operators, motions on logical lines, text objects, counts, registers, repeat and a timed `jj` can all be written against it today.

It was not enough for a plugin that behaves properly. The gaps below are as found before the work; 0093 has what was built, which differs in places.

## Gaps

"Observed" means the [probe](../../experiments/07-vim-editor-contract/README.md) showed it. "Source" means it follows from reading the code. Both were checked on `main` at `ba48585`.

### Blockers

| # | Gap | What a user would see | Evidence | Proposed change |
| --- | --- | --- | --- | --- |
| G1 | Default keys close the editor's undo group | `cw`, type, Backspace, type, Escape. `u` undoes only part of it. Ctrl+W, Ctrl+U, Ctrl+K and backslash-Enter do the same | Observed for Backspace, source for the rest. `apply_default_key` calls `end_undo_group` | Keep an editor-opened group open across deferred editing keys. Only the editor, undo/redo, submit or a draft load ends it |
| G2 | No block cursor, and no way to change the cursor by mode | Normal mode shows a thin bar between characters. You cannot tell which one `x` deletes | Observed. The composer style is read on load and on `set_look`, not per key | Let the editor's response set a presentation: cursor `bar` or `block`, and a short label. Rust draws the block over the character |
| G3 | Suggestions reopen after an editor edit | `x` on `/modz` pops the command menu in Normal mode | Observed | When a response says `menu = "dismiss"`, skip the refresh for that key |
| G4 | The editor cannot tell whether a turn is running | A Normal-mode Escape with text in the draft must either swallow the interrupt or defer. Deferred while idle, it clears the draft and its undo history | Observed (context fields), source (Escape handling) | Add `turn_active` to the editor context |
| G5 | The editor cannot tell the draft was submitted or replaced | After Enter the next prompt starts in Normal mode. Pending operators and repeat survive into a different draft | Observed (context fields). The only lifecycle event is `tool_result_accepted` | Add `draft_epoch`, a counter that changes on submit, restore, load and external edit |

### Needed for parity with the Pi setup

| # | Gap | What a user would see | Proposed change |
| --- | --- | --- | --- |
| G6 | No vertical movement by screen row. The editor has no width and cannot substitute keys | `j` and `k` cannot cross wrapped rows | Add the edit op `move_row` with a `delta`, reusing Rust's vertical movement and sticky column |
| G7 | Offsets count Unicode scalars and Lua has no grapheme rules | `x` on `👍🏽` or a combining accent deletes half of it | Add `mote.text.graphemes(text)` returning boundary offsets |
| G9 | The cursor is tied to the selection head, which is exclusive | Visual mode draws the cursor one character past the selection | Let `set_selection` take an optional `cursor` |

G8, a clock for the `jj` chord, is closed. `mote.ui.after` ([Decision 0089](../decisions/0089-minimal-native-look-and-notices.md)) can be called from the editor handler to expire the pending `j` (observed). Timers run on the frontend's 120 ms tick, so the window can stretch by about one tick (source).

### Ruled out for the mode display

- **`mote.ui.set_look`** could swap the composer style by mode, but it redraws the transcript on each switch and the plugin's style would replace the chosen look's composer.
- **A footer** is absent from the native look, and a status hook from the plugin would replace the look's own footer.
- **Notices** add a transcript row each time.

## Later, not part of the first release

- **`:` commands.** Submitting a slash command replaces the draft. pi-vim restores it. Mote needs a way to run a command and leave the draft alone.
- **System clipboard.** `io.popen("pbcopy")` works but blocks input and is macOS only. A small host copy function would be better.
- **Prompt history on `j`/`k`.** The composer has no prompt recall yet. [Prompt history](../implementation/ux/prompt-history.md) is proposed, and the plugin should use it once it exists.

## Choices made

| Choice | Result |
| --- | --- |
| Where the plugin lives | `plugins/vim/`, loaded by path and not embedded, so Rust never names it |
| Stopping a turn | Escape from Insert enters Normal, and Escape in Normal stops the turn. Ctrl+C is unchanged |
| Mode after submit | Insert, as Codex and pi-vim do |
| Register and system clipboard | Internal register first. Mirroring can follow the host copy function |
| `:` line and `/` search | Leave both out of the first release |

The changes above are additions to the public editor contract, open to any editor extension. None teaches Rust about Vim modes.
