# Frontend and session runtime

**Session handoff, rendering, input and command routing accepted · 2026-12-23** · [Engineering overview](../engineering-spec.md) · [Options and tradeoffs](../research/frontend-session.md)

Under [Decision 0046](../decisions/0046-frontend-snapshot-and-subscription.md), the frontend gets current state and a subscription to later changes in one operation. It requests transcript pages as needed. Only the session decides whether work is running or complete. The frontend decides how to present it.

## An edit finishes while the first page loads

In the [README example](context-and-session-store.md#follow-one-edit), entry 102 requests edit `e1`. The user has also queued “run the tests.” A frontend joins the running session.

| When | Session | Frontend |
| --- | --- | --- |
| The frontend connects | In one pass through its inbox, register the listener and capture the active turn, running `e1`, pending input and history through 102. | Receive that snapshot and the live receiver together. Request recent entries through 102. |
| The edit finishes while the page loads | Accept result 103. Send the new entry with call ID `e1` even if the store is still saving it. | Keep the update until the earlier entries are in place. |
| The page arrives | The page ends at 102, as requested. | Match the request to the existing call by ID and apply 103. Show one completed edit. |
| The agent explains the fix | Stream the explanation, accept the final message and [wait for save confirmation](../decisions/0035-confirm-save-before-completion.md) before reporting normal completion. | Update the live reply. Keep “run the tests” queued until the session starts that turn. |

If the session accepted 103 **before** handling the connection, the reader instead includes 103 and the snapshot has no running edit. The frontend receives the result once in either ordering.

## What crosses the boundary

| Interface | Contract |
| --- | --- |
| Commands and replies | Invoke a [session command](../decisions/0068-shared-command-registry.md) by name and arguments or [submit, steer, queue or cancel](session-runtime-and-agent-loop.md#frontend-to-session). A reply acknowledges that command. The session reports the turn outcome separately. |
| Current state | Session identity, active turn and phase, pending input, partial reply and current tool activity. Include parent and child IDs and any finished child outcomes still awaiting the parent record. |
| History reader | [Request pages](context-and-session-store.md#entries-and-reads) up to the accepted position at connection time, including entries awaiting storage confirmation. Fetch older records through the session independently of model context. |
| Live updates | Deliver later progress, accepted entries, queue changes and turn outcomes in session order. Match live work to accepted records by turn, step and call identity. A headless consumer can follow the same updates. |

A history position alone cannot tell the frontend which progress it missed. Several text fragments can arrive while history stays at 103. The [session task](../decisions/0034-session-task.md) starts the subscription as it captures state, before any slow reads. The receiver holds subsequent changes. No progress log on disk is required.

[Coalesce progress updates](../decisions/0076-implementation-defaults.md) when the frontend falls behind. On overflow, reacquire a snapshot and subscription together. Resume after the last printed entry ID. Keep tool previews provisional until response acceptance and dispatch. Drop failed attempts’ previews.

## From a draft to a command

The composer uses the [selected command registration](../decisions/0069-command-replacements.md) for the description, argument completions and handler. [Input routing](../decisions/0052-input-precedence.md) still runs first. If Enter accepts a suggestion or a Vim action consumes it, the draft stays in the editor.

The terminal gathers missing arguments before invoking the command. Headless callers supply required arguments explicitly.

On submission the terminal separates the command name and arguments. In the [Lua 5.4 examples](../research/command-routing.md#follow-a-command-under-b), `/stash pop` restores a draft locally. A headless caller can invoke `goal` with the argument `fix tests` or send the literal text `/goal fix tests` as a prompt. Only the first path invokes the goal handler.

## Three ways to open a view

- **Reopen tomorrow.** The [selected store](../decisions/0074-session-storage.md) reopens the session using its own backend. The bundled default is SQLite ([Decision 0083](../decisions/0083-bundled-sqlite-session-store.md)). A saved request with no outcome has an unknown result. Do not show it as running or rerun it. The old queue expired with the process.
- **Join a running session.** Use the handoff above. An active Code Mode call can already have a completed read and another still running. The UI can show both, then match them to the [parent’s compact records](../decisions/0038-nested-tool-visibility.md).
- **Expand the transcript.** Ctrl+O requests the recorded entries for an in-place redraw while the frontend continues tracking live updates. On collapse, emit only new stable output in order unless a [rebuild](../decisions/0081-rebuildable-terminal-output.md) is pending. In that case, include those updates once in the replacement.

Scope pages to the active viewer, session and requested boundary. Discard stale replies. Keep the current page on read failure and offer retry. Print a boundary on session switches and track the last printed entry per session. Never use a late page from a previous session to rebuild the current one.

## Rebuilding terminal output

[Phase 9](../implementation/terminal-reflow.md) will rebuild the retained transcript, including native scrollback, when a resize settles, `/reload` installs a new host or a theme choice is confirmed. Use original message content, tool records and frontend-only stream state. Prepare the replacement before clearing. The proposed inline clear-and-replay sequence may also remove earlier shell output from the pane.

The frontend owns its draft, focus, live groups and record of what it already printed. An extension can change the grouping without changing which calls the session reports.

## Streaming a reply

[Decision 0047](../decisions/0047-streaming-markdown.md) lets you read a paragraph as it streams and scroll back through it once its layout is stable. When a table follows, the paragraph can move to native scrollback while the table stays live. If a longer test name arrives, only the live columns need to change.

| Owner | Responsibility |
| --- | --- |
| Session | Report text and the end of each attempt in order. Distinguish attempts within the same step so a retry starts a fresh preview. |
| Rust frontend | Close any [live tool group](../decisions/0020-live-tool-groups.md) before showing assistant text. Keep the current block editable and print finished blocks in order. Track how far the source has been printed independently of terminal width. |
| Expanded replay | Lay out the accepted message from history at the current width. Expanding redraws the transcript in place. |

During a rebuild, lay out stable blocks and the unfinished preview separately at the new width. A line that wrapped to three rows before a resize may occupy two afterward. Using the old row count to skip text could lose the next line. Keep a position in the original source and enough formatting state to continue an open code fence. The [Rust source notes](../research/references/streaming-markdown.md#what-to-adapt-in-rust) identify reusable logic and tests.

On success, finish the remaining text once. Match the accepted message to the existing preview so the final message does not print twice. On an [interrupted attempt](../decisions/0047-streaming-markdown.md), discard the unprinted preview. If any text reached scrollback, mark the interruption below it. Otherwise a live retry indicator is enough. Each retry starts with a fresh preview. Only a successful response supplies a message to history.

## Refreshing live views

Under [Decision 0048](../decisions/0048-reuse-live-views.md), Rust keeps the latest output of each independently registered live view. When a spinner ticks, only the working widget needs new content. Rust still assembles the whole live area in memory and writes only changed terminal cells. Codex's retained-buffer diff and synchronized history-plus-live transaction are the implementation reference; the [delivery plan](../implementation/differential-live-rendering.md) tracks the adaptation and verification. Raw history operations invalidate affected buffers before the next diff. [The comparison](../research/live-rendering.md) explains why this distinction matters.

| Change | Who requests new content? | What can be reused? |
| --- | --- | --- |
| The working indicator advances | The widget requests its own refresh on a timer. | The chart, queue preview and any unrelated tool groups keep their views. |
| Assistant text arrives | Rust updates the streaming block and any view whose supplied data changed. | Other widgets keep their output. Several text updates can share one frame. |
| The chart receives prices | The extension updates its private state and requests a chart refresh. | Other widgets keep their output. The fetch happens outside drawing. |
| The queue grows by a row | Rust supplies the new queue to its widget. | Rust can move other views without asking for new content unless their available space changes. |
| The terminal narrows | Rust supplies new dimensions to affected views. | The chart can use the same prices to draw a shorter line. Rebuild retained summaries at the new width. |

In the [spinner example](../research/live-rendering.md#two-widgets-with-different-clocks), the frontend combines requests that arrive before the next frame. It still processes session updates in order, including each accepted outcome. An idle frontend needs no animation timer when nothing visible is changing.

Rust requests a new view on first display and when a supplied input changes, including available space, theme or focus where relevant. Reordering preserves [widget identity](../decisions/0024-widget-ordering.md). Retiring a view or reloading its extension releases its cached output. Ordinary frame updates never walk committed history.

### When your extension needs a refresh

**If you change private data that affects a visible view, request a refresh for that view.** For example, fetch prices outside the render callback. When the result arrives, save it and request a refresh. Assume `chart` is a registered widget. The Lua 5.4 names below are illustrative.

```lua
local prices = {}

local function on_prices_updated(new_prices)
    prices = new_prices
    chart:refresh()
end

function chart:render(width)
    return sparkline(prices, width)
end
```

Mote supplies the width again when the terminal narrows, so the chart can redraw using the same prices. If the chart only updates after a resize, check that the callback receiving the prices requested a refresh. Another widget’s timer can leave the chart’s cached output untouched.

## What a view returns

[Decision 0049](../decisions/0049-declarative-extension-views.md) keeps widget state and action handlers in Lua 5.4. On refresh, the extension returns one description of the current view to Rust. A composite widget [manages its own children](../research/extension-views.md#a-footer-with-three-sections).

| Moment | What crosses the boundary |
| --- | --- |
| Register | The extension registers the view and its named actions once. Rust tracks the owner and focus target. |
| Refresh | Rust supplies the available space, relevant data and display state. Lua 5.4 can use Rust’s text measurement to choose a layout. |
| Return | Lua 5.4 returns built-in components, custom styled lines and references to registered actions. Rust takes a snapshot of that data, lays it out, clips overflow and caches it. |
| Interact | Rust routes a local shortcut to the focused component’s named action. Lua 5.4 reads its current selection and requests a refresh if the view changes. Rust also handles pointer targeting. |

The [terminal appearance design](terminal-appearance.md) uses this contract for a bundled Lua 5.4 preset and independently selectable color themes. The [work orders](../implementation/terminal-appearance.md) cover styled output in the live region, history viewer and native scrollback.

### Work Dock after a row moves

Suppose the dock shows two jobs. You select **Run tests**. When **Build** finishes, the remaining job moves up a row.

```text
Before                         After
  Build        running         › Run tests    running
› Run tests    running
```

The [dock keeps the selection](../research/references/extension-views.md#work-dock-keeps-selection-across-updates) by provider and job ID. Rust keeps the target ID of the displayed selection and validates it again on invocation. If the selected job has disappeared, refresh without acting on another job. Keep focus on the dock while it exists. If the focused component disappears, restore focus to a surviving parent or the composer. Default typing and submission require composer focus. Here is one possible Lua 5.4 return value after the move. The helper names illustrate the contract.

```lua
return ui.column({
    ui.heading("Work Dock"),
    ui.list({
        selected = dock.selectedKey,
        rows = {
            { key = "ci/tests", label = "Run tests", status = "running" },
        },
        activate = "inspect",
    }),
    ui.line({ ui.dim(inspectShortcut), ui.text(" Inspect job") }),
})
```

The list and heading are built-ins. The last line uses the currently bound shortcut label. When Enter is bound to Inspect and Work Dock has focus, Rust routes Inspect to the dock. The separately registered Lua 5.4 handler reads the same selection the dock uses to highlight the row.

```lua
dock:action("inspect", function()
    local key = dock.selectedKey
    local job = key and dock.jobsByKey[key]
    if job then
        job:inspect()
    end
end)
```

**Inspect never changes the selection.** Here, `ci/tests` remains selected because a different job finished. If the selected job itself disappears, the dock decides how to handle the list update. It can clear the selection, select another job or close. With no current selection, Inspect does nothing.

A resize can request the same view again without starting another inspection. A footer can likewise compose sections from other extensions in one return value while keeping their subscriptions in Lua 5.4. When the owner unloads, the host retires its actions and discards the cached view. Session history retains tool outcomes independently of the live widget.

## Input precedence

[Decision 0052](../decisions/0052-input-precedence.md) gives the Rust frontend one order for each key. Check local shortcuts, offer direct input to the focused component, check global shortcuts, then apply default behavior. Stop when handled. A [shortcut tie](../decisions/0023-shortcut-precedence.md) at either stage stops dispatch without invoking an action.

Suppose `Ctrl+F` opens global search. The same key can have three outcomes.

| Focus and binding | Result |
| --- | --- |
| Work Dock has a local Filter binding | Filter tasks. The dock’s direct handler never sees the key. |
| Composer has no local binding and Vim handles the key in Normal mode | Run the Vim command. Search stays closed. |
| Composer has no local binding and Vim defers in Insert mode with no menu open | Open global search. |

Ordinary submission comes last. If Vim consumes Enter after a pending `d`, the prompt stays in the composer.

## Composer input

[Decision 0050](../decisions/0050-composer-menu-input.md) lets the [selected editor](../decisions/0026-composer-editing-behavior.md) handle autocomplete keys while the composer has focus. Rust reports whether the menu is open and whether a match is selected. The editor can request navigation, acceptance or dismissal. If it defers a key, Rust applies the standard menu controls. [Decision 0093](../decisions/0093-editor-contract.md) adds what a modal editor needs: whether a turn runs, when the draft is replaced, the rows on screen, and a block cursor and label.

In the [Escape example](../research/input-routing.md), Vim ends Insert mode and requests dismissal in one handled input. Rust keeps the typed draft. Dispatch ends there. Only an explicit interrupt action sends `Cancel(turn)` to the session.

An editor can also defer Escape to dismiss only the menu. If Escape is bound to [Interrupt](../decisions/0051-interrupt-shortcut.md), that global binding follows the usual shortcut rules. A local binding can override it. Mote reserves no backup key. The default Interrupt binding remains open.

### Default editing keys

[Decision 0087](../decisions/0087-composer-editor-and-newline.md) adds these to the last stage. Editors, menus and shortcuts can take any of them first. `/help` lists them.

| Keys | Default |
| --- | --- |
| Enter, Alt+Enter | Submit, or submit as a follow-up |
| Shift+Enter, Ctrl+J, `\` then Enter | Insert a newline. Shift+Enter needs a terminal that reports it |
| Ctrl+A or Home, Ctrl+E or End | Start or end of the line |
| Alt/Ctrl+Left or Alt+B, Alt/Ctrl+Right or Alt+F | Back or forward one word |
| Ctrl+W or Alt+Backspace, Alt+D or Alt+Delete | Delete a word back or forward |
| Ctrl+U, Ctrl+K | Delete to the start or end of the line. At that edge, join the lines |
| Ctrl+Y | Insert the last deleted word or line |
| Ctrl+- or Ctrl+_ | Undo |
| Ctrl+G | Edit the draft in `$VISUAL` or `$EDITOR` |

Rebind the external editor by registering a global action with its name. The callback runs first. Ctrl+G is then free.

```lua
mote.register_action("external-editor", function() end, {
    scope = "global",
    shortcut = "ctrl+x",
})
```

While the editor is open the session keeps running. The frontend applies live events but holds its output until the terminal is back, then prints each row once.

## Checks for implementation

Hold the initial history read open and finish the edit on either side of connection. Verify one outcome, no stuck spinner and no need for a second edit. Repeat with partial text and a queued follow-up while the history position stays fixed. Open and close the viewer during streaming and check for duplicated lines.

Split a table header and its delimiter across updates. Widen the last column and resize the terminal before the table closes. Check that earlier prose appears once and the finished table aligns. Repeat with pipes inside literal code and a final line without a newline. Interrupt before and after the first printed block, then retry. Verify that the viewer shows one accepted answer. A spinner tick should visit zero printed blocks.

For the spinner example, count the chart’s Lua 5.4 calls after the first frame. Expect zero on unrelated ticks, a refresh on new data and a new layout on width change. Compare callbacks and terminal writes separately. Send several text fragments before a frame and confirm that all text appears in order.

Select the second job, remove the first and press Inspect once. Verify that the provider receives the selected job’s ID once, including across a resize while inspection is pending. Clear the selection while another job remains and verify that pressing Enter leaves it unselected and calls no provider. Return focus to the composer and verify its Enter binding applies again.

Open suggestions on `@src/ma` during a tool call. Have Vim handle Escape and verify that the menu closes, the draft stays unchanged and the session receives no cancellation. Repeat with the editor deferring Escape. The menu should close while Vim stays in Insert mode.

Try the three `Ctrl+F` cases above and verify exactly one action runs each time. Add a second local Filter binding in Work Dock. Verify a warning and no action, including no direct input or global search.

These checks are unrun. Initial inline history size and buffer limits remain open. [Overflow recovery](../decisions/0076-implementation-defaults.md) uses a fresh snapshot and subscription.
