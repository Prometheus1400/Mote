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
| Up on the first row, Down on the last | Earlier prompts, then back to your draft |
| Ctrl+R | Search earlier prompts |
| Ctrl+A or Home, Ctrl+E or End | Start or end of the line |
| Alt/Ctrl+Left or Alt+B, Alt/Ctrl+Right or Alt+F | Back or forward one word |
| Ctrl+W or Alt+Backspace, Alt+D or Alt+Delete | Delete a word back or forward |
| Ctrl+U, Ctrl+K | Delete to the start or end of the line |
| Ctrl+Y | Put back the last deleted word or line |
| Ctrl+D | Delete forward. With an empty draft and no turn running, quit |
| Ctrl+- or Ctrl+_ | Undo |
| Ctrl+G | Edit in `$VISUAL` or `$EDITOR`. Output is held until you return |

Rebind the external editor by registering an action with its name. The same works for `interrupt`, `toggle-expanded` and `search-history`.

```lua
mote.register_action("external-editor", function() end, { scope = "global", shortcut = "ctrl+x" })
```

Suggestions come from contributors, pass through filters and are ordered by one ranker. Mote itself suggests only slash commands and their arguments. [File mentions are planned](../plans/file-mentions.md).

## Earlier prompts

Up on the first row shows the previous prompt, and Down on the last row comes back toward the draft you were writing, which returns with its cursor and undo history. An open menu takes Up and Down first, then an editor plugin, then a global shortcut, so recall is only what they leave. An editor can ask for it with the `history_previous` and `history_next` ops, as Vim does for `k` and `j`.

A recalled prompt is an ordinary draft. Editing it ends the walk and leaves one undo step back to your draft. It opens no suggestion menu, or a recalled command would take the next Up. Going up leaves the cursor on the first row and going down at the end, so repeating a key passes prompts of several lines.

Ctrl+R searches the same prompts in the list picker. Enter puts one in the composer without sending it, and Ctrl+A widens the list to every directory in the store.

**What is offered**, newest first and each text once:

1. Whatever was submitted in this run, including slash commands. `/login` and `/logout` are left out, and a key typed at the masked prompt never passes through the composer.
2. The user entries of saved sessions: the open session, then the others from the last used. Those include steering and follow-ups that were delivered.

**Mote keeps no history file** ([0102](../decisions/0102-prompt-history-from-sessions.md)). Saved prompts are read from the [store](context-and-session-store.md#the-store) through its ordinary `list` and `read`, in the background, on the first Up or Ctrl+R of a session. Deleting a session forgets its prompts, and a store that saves nothing remembers nothing. So slash commands and cleared drafts last only as long as the process. A read stops at 500 prompts, 10,000 records or 100 sessions. A store that records no times, such as JSONL, offers the sessions other than the open one in the order it lists them.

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
