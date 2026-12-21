# How Pi, pi-vim and Codex share editor state

**Source walkthrough and local checks · 2026-12-17** · [Composer design](../composer.md)

We read [earendil-works/pi 01ff087](https://github.com/earendil-works/pi/commit/01ff087bc6b839e10ddb984d2d59cb1ded8a0245) and [openai/codex 16dc7ef](https://github.com/openai/codex/commit/16dc7ef1e1e334790a685683969d64c4190d66e7) on 2026-12-17 without building them. For [lajarre/pi-vim 0.16.0](https://github.com/lajarre/pi-vim/blob/3011576e49ef21a60a47ea341619f4e53bbc5672/index.ts), we read the installed package, looked up its npm gitHead and compared the local `index.ts` byte for byte with revision `3011576e49ef21a60a47ea341619f4e53bbc5672`. They matched.

## Pi supplies the editor slot

Pi’s [editor interface](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/tui/src/editor-component.ts#L11-L73) exposes text, input and callbacks. Prompt recall and autocomplete support are optional. [Replacing the editor](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L3103-L3172) copies text, hooks up submission and change handlers, and forwards supported features. That interface gives no general way to group a series of edits for undo. [CustomEditor](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/components/custom-editor.ts#L88-L124) also coordinates shortcuts, completion and interrupt handling.

## Pi autocomplete hooks

An extension command can [supply argument completions](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/types.ts#L1652-L1658). Pi [includes the callback in its slash command list](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L940-L949). The local `.pi/agent/extensions/composer/stash.ts` lines 11 and 93–101 at the dotfiles revision below filter `pop` and `clear` by prefix.

Pi also [accepts provider wrappers](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/types.ts#L273-L274). [Interactive mode](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L972-L987) passes each wrapper the preceding provider, collects trigger characters and installs the result on the default editor and compatible custom editor. A wrapper can decide whether to call the preceding provider. This makes it possible for one plugin to suppress another’s results.

## pi-vim supplies a command interpreter

The plugin [installs a CustomEditor subclass](https://github.com/lajarre/pi-vim/blob/3011576e49ef21a60a47ea341619f4e53bbc5672/index.ts#L4890-L4904) that keeps [mode, pending operators, counts and visual selection state](https://github.com/lajarre/pi-vim/blob/3011576e49ef21a60a47ea341619f4e53bbc5672/index.ts#L278-L294). It [resolves a text object](https://github.com/lajarre/pi-vim/blob/3011576e49ef21a60a47ea341619f4e53bbc5672/index.ts#L2175-L2218) before changing the selected range. To make a change undoable as one command, it [accesses host internals](https://github.com/lajarre/pi-vim/blob/3011576e49ef21a60a47ea341619f4e53bbc5672/index.ts#L240-L253) and [trims the underlying undo stack](https://github.com/lajarre/pi-vim/blob/3011576e49ef21a60a47ea341619f4e53bbc5672/index.ts#L972-L1015). Its [Escape handler](https://github.com/lajarre/pi-vim/blob/3011576e49ef21a60a47ea341619f4e53bbc5672/index.ts#L1738-L1770) distinguishes a pending command, Visual mode, Insert mode and app interruption.

The [isolated Pi check](../../../experiments/03-inline-terminal-rendering/composer.md) covers counted deletes, quoted text, visual edits, repeat, Unicode and Enter. The separate autocomplete comparison shows why it matters whether a popup or the editor receives Escape.

## Local composer additions

The dotfiles checkout at `bb4747e71d1082b91a309bd5cd9b698f41627407` loads pi-vim before the composer package (`.pi/agent/settings.json` lines 15–19). Paths below are relative to `.pi/agent/extensions/composer/`.

- `api.ts` lines 18–73 attach ordered decorators to the current editor, then detach them in reverse order when it changes. A widget with zero rows checks for an editor change while rendering.
- [pi-vim emits `pi-vim:mode-change`](https://github.com/lajarre/pi-vim/blob/3011576e49ef21a60a47ea341619f4e53bbc5672/index.ts#L4886-L4890). The listener in `vim-escape.ts` lines 18–80 tracks mode and focus and holds the first key briefly. `config.ts` lines 31–39 default to `jj` within 250 ms. This runs before the editor. A literal paste must be distinguishable from a sequence of typed keys in Mote.
- `keys.ts` lines 1–13 route Up on an empty prompt to queued input before prompt recall. A visible completion menu changes which handler applies.

From `~/dotfiles/.pi/`, all 13 tests passed on Node v26.11.1 with Pi coding-agent and TUI 1.10.0. These tests use fixtures. The chord test configures `jk` and checks a mismatched second key. It does not exercise a real terminal or the default timeout.

```sh
node --test agent/extensions/composer/test/*.test.ts tests/composer-decorators.test.mjs
```

## Codex integrates the editor and draft

The Rust [composer](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/chat_composer.rs#L674-L731) tracks the draft, popup state, prompt history, attachments and edit history. [TextArea](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/textarea.rs#L151-L179) keeps text, cursor, layout, structured elements and Vim state together. [Undo history](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/chat_composer/edit_history.rs#L36-L57) stores draft snapshots. [Transaction handling](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/chat_composer/edit_history.rs#L359-L390) holds a change open across input events until the command finishes.

[Pending commands receive input](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/chat_composer.rs#L3647-L3653) before ordinary submission. A [source test](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/bottom_pane/chat_composer.rs#L11191-L11214) expects Enter after `d` to leave the draft intact and submit nothing. We read this test and ran only the Pi counterpart. Mote could reuse the idea of draft transactions while letting Luau decide where a command begins and ends.
