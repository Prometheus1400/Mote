# Frontend

Code: [`src/frontend/`](../../src/frontend) · Look: [visual language](visual-language.md) · Plugin UI: [terminal appearance](terminal-appearance.md)

The frontend owns the draft, focus and what has been printed. It shows what the session reports, and never decides whether work succeeded or a turn is over.

## Scrollback and the live area

Mote draws inline, not on a separate screen. The bottom few rows are the **live area**: running tools, the unfinished reply, widgets and the composer. Everything above is ordinary terminal scrollback.

- Finished output is printed once, then belongs to the terminal.
- Routine redraws touch only the live area, and never walk the transcript. A spinner costs the same after ten messages or ten thousand.
- A resize, `/reload`, a session switch, a theme change and Ctrl+O [rebuild the transcript](../decisions/0081-rebuildable-terminal-output.md) from history. Resizes wait 75 ms to settle. The new output is prepared first. Then Mote clears the screen and scrollback and prints it again. This also removes shell output from before Mote started.

A rebuild prints the newest 1,000 rows, or 4,000 when expanded. `/history` prints more, up to 20,000 rows.

The [terminal writer](../../src/frontend/writer.rs) compares each frame with the last one and sends only the changed cells, inside a synchronized update. A submitted prompt leaves the composer in the frame that prints it, and a queued message leaves the queue the same way; Mote holds the previous frame for up to 100 ms while it waits for the prompt's record. Its cell drawing is [adapted from Codex](../../third_party/codex/README.md). Mote never asks the terminal where the cursor is.

## Streaming replies

Finished paragraphs move into scrollback while the reply is still arriving. A table stays live until it is complete, because a later row can change its columns ([0047](../decisions/0047-streaming-markdown.md)). Mote remembers how much of the source text it has printed, not how many rows, so a resize in the middle of a reply loses nothing.

If an attempt fails after some of it was printed, a notice marks the text as discarded and the retry starts fresh.

## Following the session

Connecting returns [a snapshot and a live subscription together](../decisions/0046-frontend-snapshot-and-subscription.md). Older entries load in pages. Records are matched to live activity by call ID, so each result appears once. If the frontend falls too far behind, it connects again and continues after the last entry it printed.

## Changing session

`/resume` opens a list of this directory's sessions, and Ctrl+A widens it to every directory in the store. `/resume` with an ID or name goes straight there, and shows the list only when several sessions share the name. `/new`, `/name` and `/session` start, name and describe a session. `/resume` and `/new` refuse while a turn runs or messages are queued, and leave the command in the composer.

A session whose directory is gone is listed but cannot be opened. When Mote quits it prints the command that resumes the session, after the terminal is restored, unless nothing was asked.

The list is [`list_picker.rs`](../../src/frontend/list_picker.rs), which knows nothing about sessions. It uses the model picker's markers, colors and row limit.

## Who gets a key press

The first stage that handles a key ends the search ([0052](../decisions/0052-input-precedence.md)):

1. Shortcuts of the focused view.
2. The focused view itself, or the editor plugin when the composer has focus. An open menu [belongs to the editor](../decisions/0050-composer-menu-input.md) too.
3. Global shortcuts.
4. Mote's defaults.

So Vim can use Ctrl+F in Normal mode while the same key opens a plugin's search elsewhere.

Escape first closes whatever is open. Then it [stops a running turn and keeps the draft](../decisions/0051-interrupt-shortcut.md). When idle it clears the draft.

## Composer

Rust owns the text, cursor, selection and undo. An [editor plugin](../decisions/0026-composer-editing-behavior.md) can replace what keys do. It learns whether a turn is running and which rows are on screen, and can draw a block cursor and a mode label ([0093](../decisions/0093-editor-contract.md)). The [Vim plugin](../../plugins/vim/README.md) uses only this.

[Default keys](../decisions/0087-composer-editor-and-newline.md), which `/help` also lists:

| Keys | Action |
| --- | --- |
| Enter, Alt+Enter | Send, or queue as a follow-up |
| Shift+Enter, Ctrl+J, `\` then Enter | New line. Shift+Enter needs a terminal that reports it |
| Ctrl+A or Home, Ctrl+E or End | Start or end of the line |
| Alt/Ctrl+Left or Alt+B, Alt/Ctrl+Right or Alt+F | Back or forward one word |
| Ctrl+W or Alt+Backspace, Alt+D or Alt+Delete | Delete a word back or forward |
| Ctrl+U, Ctrl+K | Delete to the start or end of the line |
| Ctrl+Y | Put back the last deleted word or line |
| Ctrl+D | Delete forward. With an empty draft and no turn running, quit |
| Ctrl+- or Ctrl+_ | Undo |
| Ctrl+G | Edit in `$VISUAL` or `$EDITOR`. Output is held until you return |

Rebind the external editor by registering an action with its name. The same works for `interrupt` and `toggle-expanded`.

```lua
mote.register_action("external-editor", function() end, { scope = "global", shortcut = "ctrl+x" })
```

Suggestions come from contributors, pass through filters and are ordered by one ranker. Mote itself suggests only slash commands and their arguments. [File mentions are planned](../plans/file-mentions.md).

## Shell mode

A draft that starts with `!` is a command for your shell, not a message ([0109](../decisions/0109-shell-mode.md)). Enter runs it with `sh -c` in the session directory, and a line under the composer says so first. Only the terminal reads `!` this way: headless and line mode send the text as it is.

| Draft | Enter |
| --- | --- |
| `!command` | Runs it. The model sees the command and its output with your next prompt, and no turn starts |
| `!!command` | Runs it. The model never sees either, and neither is saved |
| `!` or `!!` alone | Does nothing |
| A space, then `!` | Sends the text as a message, as with `/` |
| Several lines | Run as one script |

A command shows its newest output lines while it runs, then a block like a `shell` call that Ctrl+O expands. Esc, Ctrl+C, `/interrupt` and the `interrupt` action stop it and everything it started, and what it had printed is kept.

- While a turn runs, `!` is refused and the draft stays, so you and the agent do not change files at once.
- While a command runs, another command, a prompt, and `/compact`, `/fork`, `/new`, `/reload`, `/resume`, `/followup` and `/resume-followups` are refused and stay in the composer. `/exit` still leaves Mote, which stops the command.
- A `!` that did not get to the start of the draft by typing it, such as a paste or an editor's undo, needs a second Enter.
- There is no terminal and no input. Standard input is closed, so `cat` ends at once, and a program that asks `/dev/tty` for a password fails. Full-screen programs such as `vim` cannot be used: `vim` draws nothing you can work with and waits until you press Esc.
- There is no time limit. Output is bounded as for the [shell tool](tool-system.md), and the live view keeps only the last few lines.
- Tool checks, filters and replaced `shell` tools do not apply: you are running the command, not the model.

`!!` blocks, and a `!` run that could not be saved, are redrawn on resize and `/reload` but end with the Mote process. The newest 20 are kept, up to 512 KiB of output. A resumed or forked session does not have them.

## Views from plugins

A view is a function that returns [a description of what to show](../decisions/0049-declarative-extension-views.md). Rust lays it out, clips it and caches it.

```lua
local prices = {}

mote.register_view("chart", function(ctx)
    return sparkline(prices, ctx.width)
end)

local function on_prices(new)
    prices = new
    mote.ui.request_refresh("chart")
end
```

Rust calls the function again when the view asks for it, or when its width, theme or focus changes. At other times it [reuses the last result](../decisions/0048-reuse-live-views.md). Fetch data outside the render function.

Give list rows stable keys. Mote passes the selected key to the action, so a row that moves while you press Enter still gets the right action, and one that has gone gets none.

If a view throws, Mote warns once and keeps the last good version. If it returns something invalid, the view disappears. Tool results are kept separately, so they are still readable without the plugin.
