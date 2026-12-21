# When should streaming text enter scrollback?

**[Decision 0047 accepted](../decisions/0047-streaming-markdown.md) · 2026-12-18** · [Codex and Pi source traces](references/streaming-markdown.md) · [Frontend contract](../design/frontend.md#streaming-a-reply)

**Show text as it arrives. Move finished blocks into native scrollback in order.** This lets you scroll back through a long answer while Mote is still writing it. The cost is that a failed attempt can leave readable text in the terminal.

## Three ways to print the same reply

Suppose Mote reports a test run in a paragraph followed by a table. A late row contains a much longer test name. All three designs can show a live preview immediately.

| Policy | What you see while the table grows | Main tradeoff |
| --- | --- | --- |
| A. Print each completed line | Earlier rows are already in scrollback. | Simple for plain text. Columns can stop lining up when a wider row arrives. |
| **B. Print finished blocks (accepted)** | The paragraph is in scrollback. The table can still resize as a unit. | A long table needs live space. Printing early also leaves earlier blocks visible after an interruption. |
| C. Wait for the full response | The paragraph and table stay live until generation succeeds. | A retry can replace the entire preview cleanly. Earlier parts of a long answer may scroll out of the live area before you can reach them in native scrollback. |

[Decision 0019](../decisions/0019-immutable-scrollback-and-transcript-viewer.md) already protects printed rows. B defines when they become ready. Codex provides a starting point for separating a preview from printed text. Pi illustrates how to reuse unchanged blocks inside a live message.

## What counts as finished under B?

| Content | Rendering rule |
| --- | --- |
| Prose | Show the partial line immediately. Keep the current paragraph live until its boundary is clear. A line of dashes can turn the preceding text into a heading. |
| Table | Hold a possible header for its delimiter. Keep the table live until the enclosing block closes. New rows can change earlier widths. |
| Ordinary fenced code | Allow complete lines to enter scrollback when they are displayed literally and later input cannot change their styling or layout. Hold any possible closing fence until it is clear. |
| Lists, quotes and custom views | Keep the enclosing block live while later content can change earlier indentation, spacing or presentation. |
| Final fragment | On success, flush the remaining text once, even without a trailing newline. |

A reference link can resolve much later. Keep the inline rendering as it appeared when printed. The full transcript viewer can resolve the link from the complete saved message. For a block taller than the live area, preview the newest rows and print the whole block once it closes. This limits what you can scroll back to during a very long table.

## If the model retries

Suppose Mote prints “The tests passed.” and loses the connection halfway through the table. The terminal could show the following sequence.

```text
The tests passed.
↳ Response interrupted. Retrying…

The unit tests passed. Two integration tests were skipped.
```

Drop the unfinished preview, leave the printed paragraph in place and clearly separate the next attempt. If nothing was printed, a live retry indicator is enough. Cancellation or a final failure should identify how the attempt ended without promising a retry.

The [session](../decisions/0036-whole-response-before-dispatch.md) accepts only a successful response. The [retry](../decisions/0037-bounded-model-retries.md) stays within the same step. The detailed viewer can therefore show only the successful answer even when the terminal still contains the first fragment. This difference is the strongest reason to choose C instead.
