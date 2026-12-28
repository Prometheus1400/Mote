# 0119. Use the terminal's own cursor

Status: Proposed
Date: 2026-12-28
Decision maker: Kaleb (chose the real cursor after trying a build of it; this record waits for his acceptance)

## Context

Mote drew its own cursor and hid the terminal's: a thin `▏` in a column of its own, blinking on a timer, and a reverse-video block when an [editor plugin](0093-editor-contract.md) asked for one. The drawn marker pushed the text after it along by a column, could not look like the cursor the user had set up, and needed Mote to wake twice a second while idle. The terminal can draw both shapes itself.

## Decision

- **The cursor is the terminal's.** Every place with text input marks a cell, and Mote's writer puts the cursor there. Without a mark the cursor is hidden. Mote draws no caret of its own.
- **An editor picks a shape, not a drawing.** `presentation.cursor` is `default` (the user's own shape), `block` (a steady block) or `bar` (a blinking bar). Blinking is the terminal's.
- **An editor registers what a new draft starts with.** `mote.ui.register_editor` takes an optional `presentation`, which is what a reset returns to. Without it, the reset after each submitted draft would leave an editor's insert mode with the wrong shape until the next key. A failed editor still falls back to the default.
- **A look can only hide it.** The composer options `cursor` and `cursor_blink`, the `cursor` colour tokens and the picker's `query_cursor` are gone, with no replacement. `show_cursor = false` hides the cursor while keys act on something else, as in the list of a question from [`mote.ask`](../../plugins/ask/README.md).

Alternatives:

- **A hidden cursor at the caret and a drawn block**, as Pi does. An input method would still find the caret, but Mote would still choose the shape and colour, and a bar could not be drawn without a column of its own.
- **Keep the `▏` marker.** It looks the same in every terminal. It keeps the shifting text and the idle timer.

## Consequences

- A theme no longer colours the cursor, and a look cannot change its glyph or its blinking. The terminal and the user's settings decide.
- Text keeps its column when the cursor moves through it. In an empty composer the cursor covers the first character of the placeholder.
- An input method's window follows the cursor.
- An idle Mote does not wake to blink.
- A terminal that ignores the request for a shape shows the user's own cursor in every mode. The mode label still tells them apart.
- A composer drawn as lines by `register_composer` cannot say where its caret is, so it has no cursor.
- Another session on screen colours the composer's placeholder with its token, as well as the prompt and border: the native look has neither of those.
- This changes [0093](0093-editor-contract.md): `presentation.cursor` gains `bar`, a block is the terminal's and not a `reverse` cell, and a reset returns to what the editor registered. The rest of that record stands.
- Checks: `tests/terminal_geometry.rs`, `tests/composer_editor_contract.rs`, the cursor tests of [`vim`](../../plugins/vim/tests/session.lua) and [`ask`](../../plugins/ask/tests/ask.lua).
