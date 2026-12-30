# mote.paste

Collapses a large paste to a chip in the composer, so that a log or a file doesn't bury what you write around it.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.paste" } }
```

```text
› why does this fail? [Pasted text #1, 312 lines]
```

The chip is one character in the composer: the cursor steps over it, one deletion takes all of it, and undo brings it back. When you send, the model gets the whole text, and the transcript shows it too; with `keep_chip`, the transcript and the queue show the chip. Ctrl+G in the composer opens it in your editor.

A paste of up to 10 lines and 1,000 characters goes in as it is. Without this plugin, every paste does. [`mote.image`](../image/README.md) is asked first, so that dropped image files stay its own.

## Options

These are the defaults. Give only what you want to change.

```lua
{ "mote.paste", opts = {
    lines = 10,               -- collapse a paste with more lines
    chars = 1000,             -- or more characters
    label = "Pasted text",    -- what the chip is called
    words = { lines = "lines", chars = "characters" },
    format = nil,             -- such as "[{label} #{n} +{detail}]"
    keep_chip = false,        -- show the chip in the sent message too
    render = nil,             -- function(paste, default) draws it yourself
} }
```

`format` writes the whole chip: `{label}`, `{n}` (Mote's number for it) and `{detail}` (the size) are filled in, and without it the chip is `[{label} #{n}, {detail}]`. `render` gets `{ text, lines, chars }` and the chip that would be drawn, and returns a chip, a text to insert in its place, or nil to keep the paste as text. The chip has the colour of the composer's `element` token.

A look can set these with [`ui.options`](../README.md#restyle-a-plugin-from-a-look), and those of [`mote.ui.presets`](../presets/README.md) do. Your options win.
