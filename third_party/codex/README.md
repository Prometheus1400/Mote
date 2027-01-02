# Codex-derived TUI code

Source: [openai/codex](https://github.com/openai/codex), commit
`16dc7ef1e1e334790a685683969d64c4190d66e7`.

Licensed under Apache-2.0 (`LICENSE`) with the Ratatui MIT notice preserved in
`NOTICE`.

## Imported and adapted paths

- `codex-rs/tui/src/custom_terminal.rs`: `DrawCommand`, `diff_buffers`,
  `ModifierDiff`, and the cell/style drawing portion of `draw`, adapted in
  `src/clients/tui/writer/diff.rs`. Mote omits images/pets and the optional
  color-disable flag, writes OSC 8 hyperlinks from its own spans (its own code,
  in `src/clients/tui/link.rs` and `src/clients/tui/writer/frame.rs`), and emits relative vertical cursor movement
  with column-only horizontal movement so Mote's cursor-relative top-anchored
  inline geometry remains authoritative. Relevant `diff_buffers` unit tests
  from the same file are adapted in the module's test section.
- `codex-rs/tui/src/tui.rs`: the synchronized-update transaction around draws
  and replay clear/invalidation approach, adapted in `src/clients/tui/writer.rs`
  so ordinary live frames, commit-with-live handoff, resize and
  replay/lifecycle changes share one balanced synchronized transaction. Mote
  retains cursor-relative top anchoring, tracked cursor without device-status
  queries, and canonical structured replay, and does not import Codex's
  absolute viewport coordinates, async resize debounce, source-cell transcript
  store or scrollback replay queue. Between draws Mote's cursor is the
  terminal's, on the caret (`src/clients/tui/writer/caret.rs`, Mote's own). It
  returns to the last live row before the adapted draw, which is unchanged.
- `codex-rs/tui/src/insert_history.rs` and
  `codex-rs/tui/src/tui/scrollback.rs`: source for history insertion and
  scrollback growth mechanisms; Mote's writer uses cursor-relative
  sequential output and native terminal reflow.
