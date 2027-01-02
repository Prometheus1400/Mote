# Frontend

Code: [`src/clients/tui/`](../../src/clients/tui) · Look: [visual language](visual-language.md) · Plugin UI: [terminal appearance](terminal-appearance.md)

The frontend owns the draft, focus and what has been printed. It shows what the session reports, and never decides whether work succeeded or a turn is over.

## Scrollback and the live area

Mote draws inline, not on a separate screen. The bottom few rows are the **live area**: running tools, the unfinished reply, widgets and the composer. Everything above is ordinary terminal scrollback.

- Finished output is printed once, then belongs to the terminal.
- The wheel scrolls the terminal. Mote captures the mouse only while a view has focus, because a terminal that reports clicks reports the wheel too and stops scrolling. So a click reaches a view only while a view has the keys, and a view needs a key that opens it.
- Routine redraws touch only the live area, and never walk the transcript. A spinner costs the same after ten messages or ten thousand. For an unchanged tool group, the frame takes both its styled rows and its plain text from the same cached rendering. A group is held only while it is open: closing it prints its rows and drops its calls, with their arguments and results.
- A resize, `/reload`, a session switch, a theme change, Ctrl+O and Ctrl+T [rebuild the transcript](../decisions/0081-rebuildable-terminal-output.md) from history. Resizes wait 75 ms to settle. The new output is prepared first. Then Mote clears the screen and scrollback and prints it again. This also removes shell output from before Mote started.

A rebuild prints the newest 4,000 rendered rows, or 8,000 when expanded. It reads history newest to oldest in bounded pages, cuts and renders only at group boundaries (where no group pending call crosses), and releases raw records as segments complete, stopping once the row budget is filled. Large tool outputs that collapse to one-line summaries therefore do not shrink a rebuild's transcript or accumulate between closed groups. One indivisible tool group is never split across segments: its raw records stay in memory while it is being closed and are accounted in replay stats (`peak_open_segment_bytes`). The source-byte budgets (1 MiB collapsed, 4 MiB expanded; 32 MiB prose fit for `/history n`) bound the committed preview and oversized user or assistant prose text, never tool outcomes, extension payloads or tool calls. `/history n` shows the newest `n` records (up to 50,000 rendered rows); `/history all` redraws the entire session without row or record caps. Once the transcript has filled the screen, the live area stays at the bottom through a rebuild: a shorter rebuilt transcript is printed below blank rows so the composer never jumps up.

The [terminal writer](../../src/clients/tui/writer.rs) compares each frame with the last one and sends only the changed cells, inside a synchronized update. A submitted prompt leaves the composer in the frame that prints it, and a queued message leaves the queue the same way; Mote holds the previous frame for up to 100 ms while it waits for the prompt's record. Its cell drawing is [adapted from Codex](../../third_party/codex/README.md). Mote never asks the terminal where the cursor is.

The cursor is the terminal's own, so the terminal and its theme decide its colour, and an input method opens its window at it. The row where text is typed marks a cell: the one the next character goes before, or a blank one after the last. The text keeps its place, and an empty composer has the cursor on the first character of its placeholder. A mark cannot be made from Lua. Of several the lowest row wins, and a mark clipped off the screen is none. Without a mark the cursor is hidden.

Mote's [writer](../../src/clients/tui/writer/caret.rs) moves the cursor there at the end of a frame and goes back to the last live row before it writes again, so a frame that has not changed writes nothing and an idle Mote does not wake to blink anything. After a resize it goes up from the cursor to the top of the live area and clears downward, because a terminal that got shorter may have dropped the rows below the cursor. On leaving, suspending or panicking, the cursor goes below the frame with the user's own shape.

## Streaming replies

Finished paragraphs move into scrollback while the reply is still arriving. A table stays live until it is complete, because a later row can change its columns ([0047](../decisions/0047-streaming-markdown.md)). Mote remembers how much of the source text it has printed, not how many rows, so a resize in the middle of a reply loses nothing.

If an attempt fails after some of it was printed, a notice marks the text as discarded and the retry starts fresh.

**Ctrl+T** shows or hides readable provider thinking in the live area and scrollback. It starts hidden without a placeholder, stays in effect across session switches (including a [shown session](#another-session-on-screen)), and is not saved. It does not expand tools or change [reasoning effort](providers.md#reasoning-effort). The toggle rebuilds from the same history as a resize, without sending a model request or changing the draft, queue or turn.

With thinking shown, an unfinished step stays live until accepted: its provider may send a summary only at completion, and that summary belongs before the answer and calls. The live area renders at most the last 32 KiB of each of the thinking and answer; it keeps only a pane's worth of their rendered rows. At acceptance the whole step prints in order. A retry or cancel drops the unaccepted thinking. Hidden thinking takes no layout work or space in the replay budget, and does not split a tool group.

## Following the session

Connecting returns [a snapshot and a live subscription together](../decisions/0046-frontend-snapshot-and-subscription.md). Older entries load in pages. Records are matched to live activity by call ID, so each result appears once. If the frontend falls too far behind, it connects again and continues after the last entry it printed.

## Program status

Mote reports where it stands with [OSC 7501](https://www.superlogical.com/rex/docs/build/program-status), so that a terminal can show it in its tabs ([what the user sees](../book/usage.md#status-in-your-terminal)). It keeps one record, for the session on screen. Background sessions are not added up and get no records of their own. The first state that applies wins:

| State | When |
| --- | --- |
| `blocked`, `auth` | A secret prompt of `/login` is open |
| `blocked` | A plugin [declares a wait](extension-host.md#running-and-reloading) while the open session is on screen, with the kind of the newest, if it has one |
| `working` | A turn or shell command runs, `/compact` runs, or a follow-up is about to start |
| `done`, `error` | How the last work ended, until a key or a paste |
| `idle` | Otherwise, also after an interrupt |

The [status tracker](../../src/clients/tui/program_status.rs) derives this from the terminal state, and remembers only how work ended and that a compaction runs. The event loop asks it on each pass, so the terminal hears of a change before the loop waits, whether or not a frame is due. A turn ends only with the session's `Completed`, `Failed` or `Interrupted`: a saved record, an empty queue or a missing turn says nothing about success, and history read back after a resume or an overflow gives no `done`. The session [starts the next follow-up](../../src/session/task.rs) after it has announced the end of a turn, so a follow-up that is not held keeps the state `working`.

Waits come from the open session's plugins. While another session is shown in its place, their questions are not drawn and their keys do not work, so the record is about the shown session alone and the wait is told again on return. The loop awaits commands, key actions and picker choices, some of which sign in somewhere, so it reports their waits while it is in them.

The sink writes a report when it differs from the last. It clears the record before the external editor gets the terminal and when Mote ends, also from the [panic hook](../../src/clients/tui/runner.rs), but only one that Mote has set: clearing the root record takes all others with it. After a failure that ends the session, `error` stays.

Reports are fixed words. There is no message, title or progress, and no way for Lua to write the sequence, so no prompt, path or error text reaches a tab bar. They are written to an interactive terminal only, and not to VTE before 0.54, which prints what it does not know. Mote does not ask the terminal whether it takes them: a terminal that does not ignores an unknown sequence, and a query would cost a read of the input.

## Changing session

`/resume` opens a list of this directory's sessions, and Ctrl+A widens it to every directory in the store. `/resume` with an ID or name goes straight there, and shows the list only when several sessions share the name. `/new`, `/name` and `/session` start, name and describe a session. `/resume`, `/new`, `/rewind`, `/fork` and `/reload` refuse while a turn runs or messages are queued, and leave the command in the composer.

`/rewind`, or Escape twice within half a second on an empty composer while idle, lists the session's prompts, newest first. Choosing one [switches to a fork from before it](context-and-session-store.md#resume-and-fork) and puts the prompt back in the composer. Nothing is sent, the original stays in `/resume`, and files on disk are not changed, which both the list and the notice say. An Escape that closes something, stops a turn or clears a draft does not count towards the two, and neither does one before any other key.

A session whose directory is gone is listed but cannot be opened. When Mote quits it prints the command that resumes the session, after the terminal is restored, unless nothing was asked. On SIGTERM, SIGINT or SIGHUP, which a closing terminal sends, it restores the terminal, stops the turn and every command, saves, and exits with status 1.

The list is [`list_picker.rs`](../../src/clients/tui/list_picker.rs), which knows nothing about sessions. It uses the model picker's markers, colors and row limit. `/login` uses it too, to [connect a model](providers.md#choosing-a-model).

## Browsing MCP servers

Bare `/mcp` uses the same list picker as `/login`. It shows one row per
server and moves servers that need approval, sign-in or attention to the
top. The preview shows the source and connection target for the selected
server. Enter opens its actions, with the project entry shown on the
approval action and tool names available under **Tools**. Actions run without
blocking input, and the list refreshes when an action returns. While a server
is connecting, the list also refreshes when its state changes, and an open
menu stays open. Browser
sign-in closes the picker so the user can paste a callback address if needed.
Commands with arguments still go through the command registry.

## Context use

Mote says how full the context is from the token counts providers send with their replies, which history keeps. It never estimates them. The number is what the newest request carried plus its reply, so it is about what the next request starts from, before your next message and any tool results. Reasoning counts although it may not be sent again, so it can run slightly high. [`usage.rs`](../../src/session/usage.rs) holds the rules, the session keeps the current value, and resume and fork read it back from history.

| Situation | What Mote knows |
| --- | --- |
| No reply yet | Only the window |
| The newest reply has no count | Unknown |
| A [summary](context-and-session-store.md) was recorded after the newest reply | Unknown until the next reply |
| The model was switched | The same count against the new window. `/session` names the model that counted |

The window is the one the [request budget](session-runtime-and-agent-loop.md#a-step) uses, and the automatic compaction of the default context manager follows it. What it stands for depends on the [route](providers.md#context-windows):

| Route | Shown |
| --- | --- |
| Any connection, with a `context_window` in `connections.json` | A share of that |
| Built-in connection, and the budget is the model's whole window | A share of that |
| Built-in connection, and the model holds more or its size is not known | A share of Mote's budget, which `/session` says is not the model's own window |
| Configured endpoint without one | The count alone |

It appears in three places:

- `/session`, with the totals of the replies in the session: input, how much of it was cached, and output. A fork counts from the fork. Summaries, failed attempts and requests that plugins make are not in history, so not in the totals.
- The `context` status field of a footer: `42% context`, in the warning color from 80%, and with `· /compact` in the error color from 90%. A color the look chose for the field stays. Hooks get `context_used`, `context_window` and `context_unknown`.
- Without a footer, [one notice](../decisions/0107-context-notice.md) when the context passes 80%, after the turn ends. It is not repeated until the number has been under 80% again. Resuming a session that is past it says it once.

Mote shows no prices.

## Another session on screen

A plugin can put [a session it runs](extension-host.md#sessions-of-a-plugin) in place of the open one, with `session:show()`. [`mote.subagents`](../../plugins/subagents/README.md) opens an agent this way. Its transcript replaces the one on screen, as after `/resume`.

- **Looks different:** a bar over the whole width above the composer has its `title` and `detail`, and so has the first row of its transcript. The prompt, border and placeholder of the composer have the colour of the bar, `token`, and `placeholder` stands in the empty composer. `mote.ui.register_shown` draws the bar in another way.
- **Views:** those of plugins are hidden, since plugins hear of the open session. A view that is about either says so with [`when`](#order-and-visibility), as do the footer items of [`mote.line`](../../plugins/line/README.md).

- **To the shown session:** messages, corrections, follow-ups, their queue, and Ctrl+C.
- **Still the open session's:** plugins, look, keys and the events that plugins hear. It goes on working. A notice that is saved with the session goes to its transcript, not to the one on screen.
- **Refused:** builtin commands that act on the open session, such as `/compact`, `/model` or `/reload`. Those that only change the screen work, and so do commands of plugins.
- **Back:** Escape. It stops nothing. `mote.session.show_main()` and the end of the shown session go back too.
- **Drafts:** each session keeps its unsent text until Mote quits.

The terminal knows sessions only through [`SessionPort`](../../src/clients/port.rs), and [`shown.rs`](../../src/clients/tui/shown.rs) sends each call to one of the two. The shown process stays up while it is on screen, so a resize can read its history again.

## Who gets a key press

The first stage that handles a key ends the search ([0052](../decisions/0052-input-precedence.md)):

1. Shortcuts of the focused view.
2. The focused view itself, or the editor plugin when the composer has focus. An open menu [belongs to the editor](../decisions/0050-composer-menu-input.md) too.
3. Global shortcuts.
4. Mote's defaults.

A shortcut can depend on the state with `when`: `turn_active`, `idle`, `draft_empty`, `draft_present`, `queue_present`, `queue_empty`, `main`, `shown` ([another session is on screen](#another-session-on-screen)) or `view_visible` (the `view` that the action names has rows on screen). All must hold, or the key goes on to the next stage.

```lua
mote.ui.register_action("open", function() return { focus = "jobs" } end,
    { scope = "global", shortcut = "down", when = { "draft_empty" } })
```

An action that returns `focus` hands the keys to one of its own focusable views, or back to `"composer"`. A view that draws no rows gives them back. An action reads the composer's text as `ctx.draft`, and one that returns `draft` replaces it in one step that can be undone. With `submit = "send"` or `"follow_up"`, it then sends the composer's text as Enter or Alt+Enter would. The whole answer is checked first: with another field, a wrong value or a view that cannot have the keys, Mote shows a warning and changes and sends nothing.

A plugin asks the user to choose with `mote.ui.pick`, which opens the list that `/resume` uses, with an optional preview and tabs. It has the keys until it closes. `on_choose` returns what an action returns. A `rows` function that still waits is stopped when its list closes or another replaces it: nothing would show its rows. Anything it must finish therefore belongs in `on_choose` or an action.

```lua
mote.ui.pick({
    title = "Branches",
    rows = function() return branches() end,   -- { { title = "main", detail = "2h ago" }, ... }
    on_choose = function(row) return { draft = "Rebase onto " .. row.title } end,
})
```

So Vim can use Ctrl+F in Normal mode while the same key opens a plugin's search elsewhere.

Escape first closes whatever is open. Then it [stops a running turn and keeps the draft](../decisions/0051-interrupt-shortcut.md). When idle it clears the draft, and twice on an empty one opens `/rewind`. While another session is on screen it goes back instead. Clearing a draft, with Escape or Ctrl+C, is one edit that undo reverts.

**Leaving.** Ctrl+C quits only on a second press within 2 seconds, because the same key stops a turn and clears a draft, so one press too many would otherwise end the program. Ctrl+D and `/quit` are deliberate and quit at once, unless queued messages would be lost: the queue is not saved. Then they ask twice too, and any of the three gestures is the second. The warning takes the placeholder's place so that nothing moves; a composer without one gets a row, and `/quit`, which stays typed, gets a notice. Any other key withdraws it, also a key that a plugin takes. The count is of the session on screen. This is native, not a plugin's choice: Rust owns quitting, and it protects work that cannot be recovered.

## Composer

Rust owns the text, cursor, selection and undo. An [editor plugin](../decisions/0026-composer-editing-behavior.md) can replace what keys do. It learns whether a turn is running and which rows are on screen, and can set the cursor's shape and a mode label ([0093](../decisions/0093-editor-contract.md), [0119](../decisions/0119-terminal-cursor.md)). The shape is `default` (the user's own), `block` (steady) or `bar` (blinking). It can also register the shape and label a new draft starts with. The [Vim plugin](../../plugins/vim/README.md) uses only this. When a footer plugin such as [`mote.line`](../../plugins/line/README.md) exports `shows_line_items`, Vim puts the mode at the start of the footer instead of the composer label. The status hook also gets `draft_epoch`, so that item returns to Insert after a submit without text from the draft.

Composer geometry owns grapheme wrapping, caret placement and viewport clipping. Painting, vertical movement, editor row reporting and prompt recall use that geometry without building each other's output.

A paste can be drawn as a chip, such as `[Pasted text #1, 312 lines]`. In the draft it is one character, from U+10F000 up, so the cursor steps over it, every deletion takes all of it, and undo, Ctrl+Y and an editor plugin's registers carry it without knowing what it is.

Rust keeps what such a character stands for, draws its chip and puts the content back. A plugin's [paste handler](../../types/mote.lua) (`mote.ui.register_paste`) decides which pastes become one and what the chip says: [`mote.paste`](../../plugins/paste/README.md) takes large ones and [`mote.image`](../../plugins/image/README.md) image files. Handlers are asked before the editor sees the key, by priority and then load order, and the first answer wins. Without one a paste goes in as it is: how long is too long, and what the chip says, are choices a look or the user makes. Mote used to collapse large pastes itself, which no plugin could change. The other alternative was an edit operation of the editor plugin, but there is one editor, so it could not be used beside Vim.

- **Sending** puts the text back where it stands. A handler can ask for the chip to be kept (`keep_chip`), as `mote.image` does: the message then records, beside its full text, where each kept chip stands and what it says. The transcript, the queue and the session list draw the chip, and everything that reads the message, a model first, gets the text. It is saved with the session rather than remembered by the composer, so it is still there after a resume. Which chips stay is chosen as the message is sent, so changing the option leaves older messages as they are. A message that comes back to the composer, or an earlier prompt, has its chip again if it was made in this composer.
- **Ctrl+G** opens the full text. A chip you leave unchanged there comes back.
- **Commands** are only what is on screen. A chip that stands for text starting with `/` or `!` is a message, though it can follow a command you typed.
- **Plugins:** an action gets the full text as its `draft`, and may return it. Editors and autocomplete contributors work with positions in the draft, so they see the one character and cannot read what it stands for.

[Default keys](../decisions/0087-composer-editor-and-newline.md), which `/help` also lists. A selected editor or a global shortcut takes any of them first:

| Keys | Action |
| --- | --- |
| Enter, Alt+Enter | Send, or queue as a follow-up |
| Shift+Enter, Ctrl+J, `\` then Enter | New line. Shift+Enter needs a terminal that reports it |
| Up on the first row, Down on the last | Earlier prompts, then back to your draft |
| Ctrl+R | Search earlier prompts |
| Ctrl+A or Home, Ctrl+E or End | Start or end of the line |
| Alt/Ctrl+Left or Alt+B, Alt/Ctrl+Right or Alt+F | Back or forward one word |
| Ctrl+B, Ctrl+F | Left or right one character |
| Ctrl+Home, Ctrl+End | Start or end of the draft |
| Ctrl+W | Delete back to the previous space, so a whole path |
| Alt/Ctrl+Backspace, Alt+D or Alt/Ctrl+Delete | Delete a word back or forward, stopping at punctuation |
| Ctrl+U, Ctrl+K | Delete to the start or end of the line |
| Ctrl+Y | Put back the last deleted word or line |
| Ctrl+D | Delete forward. With an empty draft and no turn running, quit |
| Ctrl+- or Ctrl+_ | Undo |
| Alt+- or Alt+_ | Redo |
| Ctrl+G | Edit in `$VISUAL` or `$EDITOR`. Output is held until you return |

Some keys depend on the terminal. On macOS the Alt keys need its "Option as Meta" setting. tmux uses Ctrl+B as its prefix, so press it twice there. Without a keyboard protocol, Ctrl+Backspace often arrives as Ctrl+H and deletes one character.

Rebind the external editor by registering an action with its name. The same works for `interrupt`, `toggle-expanded`, `toggle-thinking` and `search-history`.

```lua
mote.ui.register_action("external-editor", function() end, { scope = "global", shortcut = "ctrl+x" })
```

## Suggestions

Suggestions come from contributors, pass through filters and are ordered by one ranker. Mote itself suggests slash commands and their arguments, and a plugin suggests [files](#file-mentions). A contributor that only answers to a marker names it as its `trigger`, so other typing never enters Lua.

- Escape closes the menu, and it stays closed for that word. Tab asks again.
- A suggestion can say where accepting leaves the cursor, and ask for the menu to stay open.
- When an answer changes later, because a file walk has found more, the menu is asked again. That happens only while the draft and cursor are unchanged and the menu was not dismissed. A row you moved to stays highlighted.

## File mentions

Typing `@` at the start of a word suggests paths under the session directory. The `bundled.mentions` plugin does this through the public API, so `{ name = "bundled.mentions", enabled = false }` removes it and another plugin can take its place ([0106](../decisions/0106-file-mentions.md)).

| Action | Result |
| --- | --- |
| Enter or Tab on a file | `@src/main.rs ` replaces the word |
| Enter or Tab on a directory | `@src/` with the menu still open on what is inside |
| A name with spaces | `@"my notes/a.md"`. Typing `@"` lets the query hold spaces |
| `me@example.com`, `@~/`, `@../`, `@/` | Nothing is suggested, and the text is sent as typed |

The model receives the mention as text. No file is attached: the model reads it with its `read` tool when it needs to, and one line of prompt guidance tells it to leave out the `@`.

[`mote.fs.search`](../../src/extensions/host/files/index.rs) does the finding, in Rust:

- `.git` and what Git ignores are left out, and hidden files are kept. Outside a repository, only `.gitignore` files inside the directory apply.
- Symbolic links are listed but never walked into, so a search cannot leave the directory or loop. Names with control characters are left out.
- Matches in the file name come first, then shorter names and shallower paths. Letters may be spread out, as in `sctc.rs` for `src/clients/tui/core.rs`. An empty query lists the top level.
- The walk runs in the background, starting with the first search, so startup costs nothing. Only the key that starts it waits, at most 30 ms. After that the menu shows what has been found, says it is still indexing, and fills in. A walk older than five seconds (or ten times as long as it took) is redone behind the old answers. Only suggestions whose contributor passed its `ctx.refresh` to the search are asked for again.
- At most 200,000 entries are indexed. In your home directory or a filesystem root nothing is walked: only the directory the query names is listed.

[Measurements](../../experiments/08-file-mentions/README.md) show the cost in a large tree.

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
- While a command runs, another command, a prompt, and `/compact`, `/fork`, `/new`, `/reload`, `/resume`, `/retry`, `/rewind`, `/followup` and `/resume-followups` are refused and stay in the composer. `/exit` still leaves Mote, which stops the command.
- A command needs no connected model, and `@` suggests no files in one.
- A `!` that did not get to the start of the draft by typing it, such as a paste or an editor's undo, needs a second Enter.
- There is no terminal and no input. Standard input is closed, so `cat` ends at once, and a program that asks `/dev/tty` for a password fails. Full-screen programs such as `vim` cannot be used: `vim` draws nothing you can work with and waits until you press Esc.
- There is no time limit. Output is bounded as for the [shell tool](tool-system.md), and the live view keeps only the last few lines.
- Tool checks, filters and replaced `shell` tools do not apply: you are running the command, not the model.

`!!` blocks, and a `!` run that could not be saved, are redrawn on resize and `/reload` but end with the Mote process. The newest 20 are kept, up to 512 KiB of output. A resumed or forked session does not have them.

## Images

A tool result can hold images, and a plugin can show them: `mote.ui.image_rows` turns a file into rows, and `mote.ui.register_tool_images` puts rows under a call whose result has images, below whatever drew the call. [`mote.image`](../../plugins/image/README.md) joins the two.

The rows are [Kitty's Unicode placeholders](https://sw.kovidgoyal.net/kitty/graphics-protocol/#unicode-placeholders): ordinary characters whose foreground colour names the image. So an image wraps, scrolls, reaches native scrollback and is rebuilt like text, and the cell diff needs to know nothing about it. The [writer](../../src/clients/tui/writer.rs) sends the picture itself before the first row that shows it, and again after a rebuild, because clearing the screen drops the terminal's images. An image's number comes from a hash of the picture and its size in cells, so that another run in the same terminal gives old scrollback no other picture. A second picture that would take a number in use gets a free one, for as long as the process runs; across runs, only such a pair could swap. [`graphics.rs`](../../src/clients/tui/graphics.rs) holds the rest: detection, sizing and the bytes.

Drawing over reserved blank rows, as Pi does with the Kitty and iTerm2 protocols, reaches more terminals. It lost because the writer would have to keep track of where each picture is, so as not to overwrite it, through scrolling, resizing and replay. Placeholders leave out iTerm2, WezTerm and anything behind tmux, which get no rows and so look as before.

Only Rex has been tried: an image drawn this way showed and stayed whole in its scrollback. Kitty and Ghostty document placeholders and are untested with Mote.

## Earlier prompts

Up on the first row shows the previous prompt, and Down on the last row comes back toward the draft you were writing, which returns with its cursor and undo history. An open menu takes Up and Down first, then an editor plugin, then a global shortcut, so recall is only what they leave. An editor can ask for it with the `history_previous` and `history_next` ops, as Vim does for `k` and `j`.

A recalled prompt is an ordinary draft. Editing it ends the walk and leaves one undo step back to your draft. It opens no suggestion menu, or a recalled command would take the next Up. Going up leaves the cursor on the first row and going down at the end, so repeating a key passes prompts of several lines.

Ctrl+R searches the same prompts in the list picker. Enter puts one in the composer without sending it, and Ctrl+A widens the list to every directory in the store. [`mote.history`](../../plugins/history/README.md) opens a richer search from an empty composer, with `mote.history.prompts` in the Lua API.

**What is offered**, newest first and each text once:

1. Whatever was submitted in this run, including slash commands. `/login` and `/logout` are left out, and a key typed at the masked prompt never passes through the composer.
2. The user entries of saved sessions: the open session, then the others from the last used. Those include steering and follow-ups that were delivered.

**Mote keeps no history file** ([0102](../decisions/0102-prompt-history-from-sessions.md)). Saved prompts are read from the [store](context-and-session-store.md#the-store) through its ordinary `list` and `read`, in the background, on the first Up or Ctrl+R of a session. Deleting a session forgets its prompts, and a store that saves nothing remembers nothing. So slash commands and cleared drafts last only as long as the process. A read stops at 500 prompts, 10,000 records or 100 sessions. A store that records no times, such as JSONL, offers the sessions other than the open one in the order it lists them.

## Views from plugins

A view is a function that returns [a description of what to show](../decisions/0049-declarative-extension-views.md). Rust validates the whole description, but builds and caches only the rows and click targets within the view's height. Wrapped lines stop producing rows when they fill the remaining height. Invalid content beyond that cutoff still fails the view.

Tree layout numbers targets from the first content row, before any placement gap. The view manager caches those content rows and adds the current gap to the displayed rows and targets, so a layout change can move a cached view without rerunning its callback.

```lua
local prices = {}

mote.ui.register_view("chart", function(ctx)
    return sparkline(prices, ctx.width)
end)

local function on_prices(new)
    prices = new
    mote.ui.request_refresh("chart")
end
```

Rust calls the function again when the view asks for it, or when its width, theme, focus or data changes. At other times it [reuses the last result](../decisions/0048-reuse-live-views.md). Fetch data outside the render function.

A view names the facts it needs about the session on screen, whatever its own ID is. Any number of views can use the same ones:

| `data = { … }` | `ctx.data` has |
| --- | --- |
| `"turn"` | `active`, `phase`, `step`, `attempt`, `started_ms`, and `retry` while a failed request waits to be sent again |
| `"queue"` | The messages that wait, as [`mote.queue.list`](extension-host.md#the-queue) returns them, with their numbers |
| `"composer"` | `draft_empty` |

They hold times and not durations, on the clock of `ctx.now_ms`, so a running turn does not redraw a view many times a second. One that counts or animates asks for its next frame with `mote.ui.request_refresh`.

### Order and visibility

A view is above the composer, or with `area = "below-composer"` between the composer and the footer. It is drawn while the open session is on screen. With `when = "shown"` it is drawn while [another one](#another-session-on-screen) is, and with `when = "always"` in both cases; `ctx.shown` then says about which. Mote's own rows are views as well: `mote/retry`, the wait before a retry, and `mote/queue`, the messages that wait. Rust draws them. They come first, then the views of plugins in the order they were registered.

`mote.ui.register_layout` chooses another layout. It gets the list and returns the views to draw, each with an optional `gap` to the one above it, a `top` for when it is the first one, and a `max_rows`, which the view gets as `ctx.height`. One that is left out is hidden, Mote's own included: it is not asked to draw and cannot have the keys. Only its place changes, so a view keeps its keys, focus and clicks. [`mote.widgets`](../../plugins/widgets/README.md) makes options of this.

A plugin that shows what another view shows can suggest to hide that one, with `mote.ui.register_hidden_view("mote/queue")`. It claims nothing ([0113](../decisions/0113-one-widget-model.md)): several plugins can suggest the same, the layout sees it as `hidden` and has the last word, and it ends with the plugin or look that made it. Without a layout, or when the hook fails, all views are drawn but those.

With `area = "composer"` a view is drawn in place of the composer while it has rows. [`mote.ask`](../../plugins/ask/README.md) shows its questions so, and [`mote.dock`](../../plugins/dock/README.md) the details of a row.

- The composer keeps the keys. What is typed shows after the row that `input.after` of the view names, in the style that `input` gives. `show_cursor = false` there hides the cursor while the view's keys act on something else. The view can ask for `data = { "composer" }`, and Rust draws the text without asking the view again.
- The draft from before is set aside with its session, and comes back with its cursor when the view has no rows. What was typed meanwhile is dropped, so take it with an action first.
- `ctx.height` is the room there is. Rows beyond it are cut off.
- One view can have the place. Others wait until it has no rows.
- Lists, a masked prompt and the search still come before it.

Give list rows stable keys. Mote passes the selected key to the action, so a row that moves while you press Enter still gets the right action, and one that has gone gets none.

Mote validates styled spans even in rows that do not fit. It reads their text from the callback result and builds owned spans only for view rows with space left or tool rows within both output limits.

If a view throws, Mote warns once, and a row in the view's place names it and the error until it draws again. A view in place of the composer gives that back instead. Nothing that was hidden comes back. Tool results are kept separately, so they are still readable without the plugin.
