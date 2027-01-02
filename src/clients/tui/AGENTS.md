# Working on the terminal

Read the [frontend design](../../../docs/design/frontend.md) first, and the [visual language](../../../docs/design/visual-language.md) before changing how something looks without plugins.

- **Finished output belongs to the terminal.** It is printed once. A routine redraw touches only the live area, never walks the transcript and costs the same however long the session is.
- Release completed tool payloads after printing. Rebuild from history, keeping only what live calls and replay still need.
- Track the source that arrived, how much has been printed and the rows it occupies separately. A resize changes the rows, not the source. Measure streaming from incoming previews through the writer, not just the Markdown parser.
- The frontend shows what the session reports. It never decides whether work succeeded or a turn is over.
- Capture the mouse only while a view has focus, or the wheel stops scrolling.
- Never ask the terminal where the cursor is.
- Text from a model, a tool or a plugin can hold escape sequences. `tests/escape_injection.rs` covers that.
- Keep `core.rs` focused on terminal state transitions. Put other behavior beside its owner. Extract a module when it has a clear responsibility.
- `writer/diff.rs` and parts of `writer.rs` come from Codex. Record changes in [`third_party/codex/`](../../../third_party/codex/README.md).
- A key, view or hook that plugins can use belongs in [`types/mote.lua`](../../../types/mote.lua) too.

Tests are in the `ui` suite: `cargo test --locked --test ui FILE::`. After changing how Mote draws, resizes or reads keys, also run the scenarios [in Rex](../../../docs/design/testing.md#in-rex).
