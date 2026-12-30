# Vim editing for the composer

Vim keys for writing prompts. It uses only Mote's public Lua API. Add it to `init.lua`, then run `mote plugins install` and `/reload`:

```lua
return {
    { "Prometheus1400/Mote", plugins = { "mote.vim" } },
}
```

To use your own copy, name the folder instead: `"~/path/to/vim"`. Copy the whole folder, since `init.lua` needs the files beside it.

## Options

Bind two typed characters to an action, by mode:

```lua
{ "Prometheus1400/Mote", plugins = {
    { "mote.vim", opts = { keys = { insert = { jj = "normal_mode" } } } },
} }
```

| Option | Default | Meaning |
| --- | --- | --- |
| `keys` | none | Bindings by mode. Only `insert` can be bound, and its only action is `normal_mode`, which does what Escape does |
| `key_timeout_ms` | `250` | How quickly the second character must follow. |
| `labels` | `{ insert = "INSERT", normal = "NORMAL", visual = "VISUAL", lines = "V-LINE" }` | What each mode is called. `false` shows nothing |

A wrong mode, key pair, action or label is reported at startup, and the plugin does not load.

## Keys

A new prompt starts in Insert mode, where the cursor is a blinking bar. The other modes show a block cursor and their name.

With [`mote.line`](../line/README.md) enabled, the mode is an item in the footer instead of a label in the composer. Another plugin that shows `line_items` can export `shows_line_items` for the same effect, so the two plugins do not need to know each other.

| | |
| --- | --- |
| Modes | `Esc`, `i a I A o O`, `v V` |
| Move | `h j k l`, `0 ^ $`, `w b e W B E`, `gg G`, `f F t T ; ,`, `%`, `{ }`, arrows, Home, End |
| Change | `d c y` with a motion or text object, `dd cc yy D C Y`, `x X s S r ~ J`, `p P` |
| Text objects | `iw aw iW aW`, quotes `" ' \``, brackets `( ) b`, `{ } B`, `[ ]`, `< >` |
| History | `u`, `Ctrl+R`, `.` |
| Visual | motions and text objects, `d c y p r ~ u U J`, `o` |

Counts work on motions, operators and inserts. `j` and `k` move by row as drawn on screen; `dj` and `dk` take whole lines. In Normal mode, `k` on the first row recalls the previous prompt and `j` on the last row comes back toward your draft. Ctrl+R searches earlier prompts from Insert mode; in Normal mode it is redo.

**Escape** leaves Insert or Visual mode, or cancels a half-typed command. In Normal mode it stops a running turn. While idle it does nothing to a draft with text in it. Ctrl+C still stops a turn in one press from any mode.

**Enter** in Normal mode sends the prompt. After `d` or in Visual mode it does not.

## Differences from Vim

- Yanks and deletions stay in one register inside the composer. They do not reach the system clipboard.
- There is no `:` line, `/` search, Replace mode, macros or named registers.
- Insert mode uses Mote's editing keys, so `Ctrl+W` deletes back to the previous space, not one Vim word.
- `~`, `u` and `U` change the case of ASCII letters only.
- Undoing a Visual-mode change puts the cursor where it was when you made it.

## Files

| File | Holds |
| --- | --- |
| `init.lua` | Modes, key parsing and the replies to Mote |
| `commands.lua` | Operators and commands that change the draft |
| `motions.lua`, `textobjects.lua` | What a motion or text object covers |
| `buffer.lua` | The draft as characters, lines and words |
| `tests/keys.lua` | Expected behavior, run by `MOTE_LUA_TESTS=vim/ cargo test --test plugins plugin_tests` |
