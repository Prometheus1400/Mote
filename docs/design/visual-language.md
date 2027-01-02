# Mote's visual language

This is what Mote draws with no UI plugin loaded. It is Rust
(`src/clients/tui/native.rs`) and needs no Lua. Plugins replace it surface by
surface through the public `mote.ui.register_*` hooks.

## Principles

1. **Tint marks what you typed.** Your messages and the composer sit on
   `message.userBackground`. Everything the agent produces sits on the plain
   terminal background, so scrolling back you find your own turns by shape.
2. **One mote carries state.** Every call starts with a single small glyph:
   `·` waiting or running, `•` done, `×` failed. There are no boxes, no icons
   and no Nerd Font requirement. The glyph differs by state, so the display
   still works without colour.
3. **Colour means state, not decoration.** Labels are bold primary text.
   Arguments are secondary. Metadata is muted. Only failures, warnings and
   diffs use strong colour.
4. **Quiet until it matters.** Reading is one row. Changes, command output and
   failures show a short body. Everything else is one key away (`Ctrl+O`).
5. **The core does not know tool names it was not built with.** A tool added
   tomorrow gets the same treatment as `read`, from its recorded arguments and
   an optional display hint.

## Example

```text
                                                                  (tinted)
  make the client back off when it retries                        (tinted)
                                                                  (tinted)

 I'll look at the client first.

 • read src/client.rs:1-80
 • search retry path=src

 • edit src/client.rs  +1 -1
   1 -    Duration::from_secs(1)
   1 +    Duration::from_secs(1 << n.min(5))

 • $ cargo test retry  2.4s
   … 12 earlier lines (ctrl+o to expand)
   running 3 tests
   test retry::backs_off ... ok
   test retry::caps_at_five ... ok
   test result: ok. 3 passed; 0 failed

 × deploy env=staging  1.1s
   connection refused

 The client now backs off, but the deploy failed.

 · running cargo test · 3s · esc to interrupt

                                                                  (tinted)
  Write a message…                                                (tinted)
                                                                  (tinted)
 ~/src/client (main)                          opus-5.6 · high · 12%
```

## Layout rules

| Rule | Value |
|---|---|
| Gutter | Column 0 is empty. Content starts at column 1. This includes prose, calls, notices and queued messages. The rows of Mote's plugins above and below the composer start at column 0, unless [`margin`](../../plugins/widgets/README.md) is set |
| Tinted bands | Full width, one tinted row above and below, text at column 2 |
| Between blocks | Exactly one blank row |
| Inside a call | The body starts at column 3, under the label, with no blank row between header and body |
| Below 24 columns | Bands lose their vertical padding and bodies lose their indent before any text is dropped |

A **block** is one of: a user message, a run of assistant prose, a run of
adjacent calls that show no body, one call that shows a body, or a notice.
Adjacent notices form one block. So one-row calls stack tightly and anything
with a body gets air around it. Extension records (saved state such as a
policy or a selected model) print no row and leave no gap, so the blocks
around them stack as if they were absent.

The core owns the space between blocks. Blank rows that a hook returns at the
start or end of its output are trimmed, and the gap is inserted in one place
used by live output, replay and resume. Rows that are still live (a streaming
reply, running calls) take the same gap and gutter, so nothing shifts when they
are committed. A preset changes it with
`mote.ui.register_transcript({ gap = 1, gutter = 1 })`; it cannot create a
different gap in one path only.

## Calls

Header: `glyph label argument rest  meta`.

- **label**: the display hint's `label`, the MCP tool name without its server,
  or the registered name. Shell calls show `$` instead of a label.
- **argument**: the `path` of a `read`, `edit` or `write` call and the
  `command` of a `shell` call. No other call has one: Mote does not guess which
  argument matters.
- **rest**: for a call with no such argument, all of them as `key=<JSON>`, in the
  order given, muted. First to be cut: it ends in `…`, and is left out only when
  there is an argument to keep. This is how [pi](../../third_party/pi/README.md)
  shows a tool it knows nothing about. Expanded output of a finished call lists
  them under the header instead, one `key: value` to a line.
  A tool can [describe its calls](terminal-appearance.md#tools-that-describe-their-calls):
  its verb, in lower case, then stands in for the label, its subject for the
  argument, and its detail for the rest, after a `·`.
- **meta**: line range, `+a -r`, `exit N`, elapsed time from 1 s, `denied`,
  `cancelled`, `unresolved`. Never cut before `rest`.

Header text stays on one row when collapsed. Truncating a path keeps its file
name.

| Body | Collapsed | Expanded |
|---|---|---|
| Diff | first 12 rows | every row, up to the replay limit |
| Written or executed code | first 8 rows | every row up to the limits |
| Shell output | last 5 rows | every row up to the limits |
| Any other text output | first 4 rows | every row up to the limits |
| `read` output | none | every row up to the limits |
| Failed Code Mode script | first 8 rows, which start with the error | every row up to the limits |
| Any other failure | last 8 rows | every row up to the limits |

A tool that describes its calls can give a shorter body, or none, for the
collapsed column. Expanded always shows the recorded output.

Diff line numbers count rows within the recorded snippet, not file lines.

A cut is always announced: `… 12 earlier lines (ctrl+o to expand)` before a
tail or `… 12 more lines (ctrl+o to expand)` after a head. Child calls appear
as one-row calls indented under their parent.

**Calls being written.** While the model writes a call, its header holds the
one row the call will take: the tool's name, then each argument once it is
complete. A value still arriving is never drawn. This row uses the native look in every preset. Nothing is drawn for it
under an open group of calls.

**Running calls.** A call gets its row as soon as the model names it, before it
runs: the same header with `·` and no body, one row, cut to fit like a finished
header. Calls in one reply keep their order; a call that is still waiting behind
an earlier one shows `·` too. When the outcome arrives the row turns `•` or `×`
in place, so a call never shows twice and never vanishes. The running row never
grows taller than the finished result, so the composer does not jump. Esc marks
an interrupted call cancelled, or unresolved if it may have taken effect.
Ctrl+O, a resize or a preset switch redraws the same rows. A preset that draws
its own tool groups replaces these rows; they are not drawn twice.

**Where a group ends.** Calls made one after another form a group, across
replies too ([0020](../decisions/0020-live-tool-groups.md)). The next visible
text of the model, a message from you or a plugin, and the end of the turn print
the group above themselves, and a later call starts a new one. A redraw from
history puts the calls in the same order. A notice does not end a group: one
posted while calls are grouped prints above them, and a redraw draws it there.

Arguments are shown as they are, secrets included, as shell commands are. Hiding
them by name missed the ones under other names, and pi does not try.

## Messages from plugins

A plugin's message to the agent, such as the end of a process, is `◇` and a
heading in secondary text, or in the error colour when something failed. Its
text is muted below: the first 4 rows, or the last 5 when the plugin says that
the end matters. `Ctrl+O` shows the rest.

## Expansion

`Ctrl+O` (also `Ctrl+T` and `F2` by default) switches the transcript between
collapsed and expanded and redraws it in place, the same way a resize or
`/reload` does. There is no second screen, so the terminal's own scrolling,
selection and search keep working.

- The redraw covers the newest part of the session within a fixed budget. A
  notice above it says how to see more: `/history <n>` or `/history all`.
- The current turn, the draft, the cursor and the queue are unaffected.
- Like any full redraw, it replaces the terminal's scrollback.

## Activity, queue, status

- **Composer stability.** Mote's own UI never moves the composer up. Idle
  activity rows keep one blank row, so the gap above the composer stays the
  same when a turn starts or ends. Only rows above the blank move. The running
  line takes the place of that blank row, directly under the newest reply or
  call. Only a prompt with no output yet keeps a gap above the line. Live content
  that is discarded leaves blank rows until new output fills them. The one
  exception is a reply with no text in the Codex look, which gives back the
  gap row above the running line.
- **Native look: no activity row, no footer.** With no plugin loaded, the
  native look draws neither a working row nor a footer. [`mote.activity`](../../plugins/activity/README.md)
  draws the working row and a summary of the turn, in every look. [`mote.line`](../../plugins/line/README.md) draws the footer,
  the way the look asks for. Its items share one row by default, so that the
  composer does not move when one appears.
- Queued messages are muted rows, ` ↳ 1. text`, in [a view of their
  own](frontend.md#order-and-visibility). With
  [`mote.queue`](../../plugins/queue/README.md) that plugin draws them, in the
  words and colours the look offers.
- While a failed request waits to be sent again, the native look draws one muted
  row above them ([0101](../decisions/0101-retry-with-backoff.md)).
- **Command outcomes.** A command that succeeds with no message of its own posts
  nothing. A built-in that would otherwise be silent says one thing, such as
  `reloaded`. Errors always post. Notices wrap onto indented rows rather than
  being cut. The list is in [0089](../decisions/0089-minimal-native-look-and-notices.md#command-feedback).
- Notices are the one way Mote tells you about an outcome. They sit in the
  transcript and carry a level: ` ! ` for warnings and errors, ` · ` for
  information, which is muted. A notifier (`mote.ui.register_notice`) can draw them; without
  one they use this native look. Progress text is not shown.
- **Escape** closes the topmost menu, picker or prompt first. Otherwise it
  stops an active turn and keeps your draft. When idle it clears the draft and
  never quits. The `esc to interrupt` hint is true only while a turn runs.
  While another session is on screen, Escape goes back and Ctrl+C interrupts.
