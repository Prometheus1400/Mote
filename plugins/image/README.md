# mote.image

Shows an image file that you paste or drop on the terminal as a chip in the composer, in place of its path, and shows the pictures the model looked at under the tool call.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.image" } }
```

```text
› what is wrong in [Image #1, login.png] and [Image #2, signup.png]?
```

The chip is one character in the composer: the cursor steps over it, one deletion takes all of it, and undo brings it back. When you send, the model gets the full path, quoted if it has spaces, and opens the file with `read`. The transcript and the queue keep the chip. With `keep_chip = false` they show the path, as Ctrl+G in the composer does.

A paste becomes chips only when all of it names image files: PNG, JPEG, GIF or WebP files that exist, told by their content. Paths may be escaped or quoted as terminals do with dropped files, start with `~/` or `file://`, or be relative to the session's directory.

These stay text:

- A path that you type, or take from the `@` menu.
- A paste into a `!` shell command.
- An image copied to the clipboard rather than a file. The terminal does not pass it on to Mote.

A model in `connections.json` is sent images only when [its entry says so](../../docs/book/configuration.md).

## Pictures in the transcript

When a tool call gives the model an image, such as `read` of a screenshot, the picture shows under the call, at most 60 by 12 cells. It scrolls with the text and stays in the terminal's scrollback. An animated GIF shows its first frame.

This needs a terminal with the [Kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/) and its Unicode placeholders: Kitty, Ghostty or Rex. Elsewhere, and inside tmux or screen, nothing is added and the chips still work. `MOTE_IMAGES=off` turns pictures off. `MOTE_IMAGES=kitty` turns them on in a terminal that Mote does not know.

## Options

These are the defaults. Give only what you want to change.

```lua
{ "mote.image", opts = {
    label = "Image",   -- what the chip is called
    name = true,       -- show the file name in it
    keep_chip = true,  -- show the chip in the sent message too
    render = nil,      -- function(file, default) draws it yourself
    preview = {        -- false: no pictures under tool calls
        columns = 60,  -- the widest a picture gets, in cells
        rows = 12,     -- the tallest, at most 30
        indent = 4,
        render = nil,  -- function(image, rows) returns the rows to show
    },
} }
```

`render` gets `{ path, name }` and the chip that would be drawn, `{ label, detail, text }`, and returns a chip, a text to insert in its place, or nil to keep the path as text. The number is Mote's. The chip has the colour of the composer's [`element` token](../../docs/book/writing-extensions.md), which it shares with other chips.

`preview.render` gets `{ path, media_type, width, height }` and the rows of the picture, and returns the rows to show, so it can add a caption.

A look can set these with [`ui.options`](../README.md#restyle-a-plugin-from-a-look). Your options win.
