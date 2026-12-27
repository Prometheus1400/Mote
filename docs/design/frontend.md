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

## Another session on screen

A plugin can put [a session it runs](extension-host.md#sessions-of-a-plugin) in place of the open one, with `session:show()`. [`mote.subagents`](../../plugins/subagents/README.md) opens an agent this way. Its transcript replaces the one on screen, as after `/resume`, and a row above the composer names it. `mote.register_ui_shown` draws that row in another way.

- **To the shown session:** messages, corrections, follow-ups, their queue, and Ctrl+C.
- **Still the open session's:** plugins, look, keys, views and the events that plugins hear. It goes on working. A notice that is saved with the session goes to its transcript, not to the one on screen.
- **Refused:** builtin commands that act on the open session, such as `/compact`, `/model` or `/reload`. Those that only change the screen work, and so do commands of plugins.
- **Back:** Escape. It stops nothing. `mote.session.show_main()` and the end of the shown session go back too.
- **Drafts:** each session keeps its unsent text until Mote quits.

The terminal knows sessions only through [`SessionPort`](../../src/frontend/session_port.rs), and [`shown.rs`](../../src/frontend/shown.rs) sends each call to one of the two. The shown process stays up while it is on screen, so a resize can read its history again.

## Who gets a key press

The first stage that handles a key ends the search ([0052](../decisions/0052-input-precedence.md)):

1. Shortcuts of the focused view.
2. The focused view itself, or the editor plugin when the composer has focus. An open menu [belongs to the editor](../decisions/0050-composer-menu-input.md) too.
3. Global shortcuts.
4. Mote's defaults.

A shortcut can depend on the state with `when`: `turn_active`, `idle`, `draft_empty`, `draft_present`, `queue_present`, `queue_empty`, `main` or `shown` ([another session is on screen](#another-session-on-screen)). All must hold, or the key goes on to the next stage.

```lua
mote.register_action("open", function() return { focus = "jobs" } end,
    { scope = "global", shortcut = "down", when = { "draft_empty" } })
```

An action that returns `focus` hands the keys to one of its own focusable views, or back to `"composer"`. A view that draws no rows gives them back. An action reads the composer's text as `ctx.draft`, and one that returns `draft` replaces it in one step that can be undone.

So Vim can use Ctrl+F in Normal mode while the same key opens a plugin's search elsewhere.

Escape first closes whatever is open. Then it [stops a running turn and keeps the draft](../decisions/0051-interrupt-shortcut.md). When idle it clears the draft. While another session is on screen it goes back instead.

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

Views are drawn in the order they were registered. `mote.register_ui_views` chooses another one: it gets the list and returns the views to draw, each with an optional `gap` above it and a `max_rows`, which the view gets as `ctx.height`. One that is left out is hidden: it is not asked to draw and cannot have the keys. When the hook fails, all are drawn as registered. Only its place changes, so a view keeps its keys, focus and clicks. [`mote.widgets`](../../plugins/widgets/README.md) makes options of this.

Give list rows stable keys. Mote passes the selected key to the action, so a row that moves while you press Enter still gets the right action, and one that has gone gets none.

If a view throws, Mote warns once and keeps the last good version. If it returns something invalid, the view disappears. Tool results are kept separately, so they are still readable without the plugin.
