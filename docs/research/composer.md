# Can a Luau extension implement Vim motions?

**Draft ownership, autocomplete ranking and menu input accepted · 2026-12-18** · [Source walkthrough](references/composer.md) · [Pi checks](../../experiments/03-inline-terminal-rendering/composer.md)

[Decision 0026](../decisions/0026-composer-editing-behavior.md) lets one Luau extension interpret editing keys over a Rust-owned draft. Separate extensions can add autocomplete and decorate the composer. A Vim plugin can implement commands without rebuilding the editor.

## One edit, one undo

Start with the cursor on the `o` in `run "old" now`. The user wants to change only the quoted words.

| Input | Vim extension | Draft shown by Mote |
| --- | --- | --- |
| `c`, then `i` | Remember a pending change inside a text object. Wait for the delimiter. | `run "old" now` |
| `"` | Find the quoted range, start an undo group, remove the contents and enter Insert mode. | `run "" now` |
| `new` | Let normal text insertion continue the group. | `run "new" now` |
| Escape | End the group and return to Normal mode. | `run "new" now` |
| `u` | Ask the host to undo one group. | `run "old" now` |

The intermediate draft is visible while typing. Grouping determines what one undo restores. In the [Pi check](../../experiments/03-inline-terminal-rendering/composer.md), this works, but pi-vim reaches into the editor’s undo stack. Mote exposes grouped edits through the public contract.

## Compare the boundaries

| Approach | How Vim would work | Main cost |
| --- | --- | --- |
| Replace the entire editor | Luau owns the buffer, rendering, commands and undo. | Each replacement must integrate attachments, completions, recall and other extensions. |
| Decorate a native editor | A plugin intercepts keys around the usual editor. | A visual decorator alone cannot do this. Input hooks need authority to hold a sequence, prevent submission and group changes. Two handlers can claim the same key. |
| **Replace editing behavior and allow decorators** | One selected handler interprets focused editing input. Other extensions contribute hints, completions or mode displays. | Rust must expose enough control for real motions while keeping one consistent draft. A radically different buffer or editor surface may need a wider contract. |

## Responsibilities

- **Rust frontend** keeps draft text, cursor, selection, attachments and undo/redo together. It exposes safe text ranges, movement across displayed characters and wrapped lines, and grouped edits. It owns focus, completion display and prompt recall. Recalling an earlier prompt and undoing an edit are distinct operations.
- **Selected Luau editor** interprets motions, counts, pending operators, text objects, registers and repeat. It can consume a key, request an edit or defer to ordinary input. For `d2w` the extension chooses the range. Rust applies the deletion once. Vim-specific commands stay in Luau.
- **Other extensions** can decorate the composer, supply suggestions or react to [custom events](replaceable-services.md#custom-events-between-extensions). A mode indicator could listen for a Vim mode change. Handling `jj` also requires a focused input mapping that can wait for a second typed character.
- **Session runtime** receives a submitted prompt or steering request. Draft edits, undo and mode changes stay in the frontend.

## Where the contract can fail

**Enter after `d`.** The [isolated Pi test](../../experiments/03-inline-terminal-rendering/composer.md) and a [Codex source test](references/composer.md#codex-integrates-the-editor-and-draft) agree that an unfinished command can consume Enter. If Mote dispatches Submit first, the draft can escape mid-command. [Decision 0052](../decisions/0052-input-precedence.md) lets the focused editor handle the pending sequence before ordinary submission.

**Escape during autocomplete.** [Decision 0050](../decisions/0050-composer-menu-input.md) lets a Vim extension close suggestions and leave Insert mode together, without interrupting the running turn. The [Interrupt shortcut](../decisions/0051-interrupt-shortcut.md) is configurable.

**Focus loss or failure.** A pending delete must never act on a different draft. I’d clear incomplete commands, preserve edits already visible as one undoable change and fall back to native input on plugin failure. [Experiment 03](../../experiments/README.md#03-inline-terminal-rendering) proposes checks.

## Autocomplete hooks

[Decision 0026](../decisions/0026-composer-editing-behavior.md) lets extensions supply suggestions with any active editor. [Pi supports command completions and provider wrappers](references/composer.md#pi-autocomplete-hooks).

[Decision 0031](../decisions/0031-autocomplete-ranking.md) gives one extension responsibility for the final order. An extension can contribute suggestions without taking on that responsibility.

| Role | Example |
| --- | --- |
| Contribute suggestions | Complete `/stash p` with `pop`, or register `#` to suggest issues as the user types `Review #42`. A provider only needs to know about its own matches. |
| Filter or annotate | Hide generated files from `@src/` or add a label to another provider’s result. Several extensions can participate. |
| Rank suggestions | Decide which remaining matches appear first. The bundled default handles this unless replaced. |

For example, Mote could combine built-in file matches with a project plugin’s suggestions. A second plugin could hide generated files across both sources. Disabling that filter would leave both providers working unchanged.

Rust collects suggestions for the current draft and cursor, shows one menu and applies the chosen edit. The same providers work with default editing and Vim. [Experiment 03](../../experiments/README.md#03-inline-terminal-rendering) will also check for stale responses when the draft or cursor changes.

**Why one ranking extension?** You type `@config`. One extension prefers the exact match `config`. Another prefers `config.toml` because you just edited it. Which file comes first?

- **A. Chain ranking extensions.** Each extension can reorder the previous list. Both can participate, but a later sort can undo an earlier one. The order in which extensions run matters.
- **B. Select one ranking extension (accepted).** As with [widget ordering](../decisions/0024-widget-ordering.md), one replaceable extension decides the final order. It can combine exact matches and recency, but installing two independent rankers will not combine their rules.

The ranking extension receives the remaining suggestions and returns their order. It cannot remove a suggestion or rewrite the edit. The default ranking algorithm remains open.
