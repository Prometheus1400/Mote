# mote.image

Shows an image file that you paste or drop on the terminal as a chip in the composer, in place of its path.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.image" } }
```

```text
› what is wrong in [Image #1, login.png] and [Image #2, signup.png]?
```

The chip is one character in the composer: the cursor steps over it, one deletion takes all of it, and undo brings it back. When you send, the model gets the full path, quoted if it has spaces, and opens the file with `read`. So the transcript shows the path, and Ctrl+G in the composer does too.

A paste becomes chips only when all of it names image files: PNG, JPEG, GIF or WebP files that exist, told by their content. Paths may be escaped or quoted as terminals do with dropped files, start with `~/` or `file://`, or be relative to the session's directory.

These stay text:

- A path that you type, or take from the `@` menu.
- A paste into a `!` shell command.
- An image copied to the clipboard rather than a file. The terminal does not pass it on to Mote.

A model in `connections.json` is sent images only when [its entry says so](../../docs/book/configuration.md).

## Options

These are the defaults. Give only what you want to change.

```lua
{ "mote.image", opts = {
    label = "Image",   -- what the chip is called
    name = true,       -- show the file name in it
    render = nil,      -- function(file, default) draws it yourself
} }
```

`render` gets `{ path, name }` and the chip that would be drawn, `{ label, detail, text }`, and returns a chip, a text to insert in its place, or nil to keep the path as text. The number is Mote's. The chip has the colour of the composer's [`element` token](../../docs/book/writing-extensions.md), which it shares with other chips.

A look can set these with [`ui.options`](../README.md#restyle-a-plugin-from-a-look). Your options win.
