# Using Mote

This chapter covers the terminal: a first task, keys, queued work, sessions,
context and rewind, files and shell commands, and how to report trouble. The
[providers chapter](providers.md) connects a model and the
[configuration chapter](configuration.md) installs plugins and changes the
look.

## A first session

Open Mote in a project and type a prompt; Enter sends it. The live area at the
bottom shows the running tools, the unfinished reply and your draft. Finished
answers and tool output move into your terminal's ordinary scrollback, so
the terminal's scrolling, search and selection still work. On a resize,
`/reload` or a session switch, Mote can clear the screen and redraw the recent
transcript from history; this also removes older shell output.

Esc stops a running turn. Ctrl+C also stops the turn; when nothing runs it
clears the draft, and twice on an empty draft quits. Ctrl+D quits when empty
and idle. `/help` lists the commands and keys available in this run.

### Send, steer and queue

While a turn runs:

- **Enter** sends a message for the next turn. With the [queue plugin](../../plugins/queue/README.md)
  it queues the message; without that plugin, Enter steers the current turn.
- **Alt+Enter** queues a message for the next turn.
- `/steer TEXT` corrects the current turn. Mote delivers it after the current
  tool batch ends. A correction that cannot be delivered after a stop or failure
  returns to the composer.
- **Esc** stops the turn and leaves queued messages paused. `/resume-followups`
  lets them run again.
- `/interrupt` and the `interrupt` action stop the turn. `Esc` is the default
  binding.

Queued messages are not saved; quitting loses them, so Ctrl+D and `/quit` ask
twice while any wait. `/help` lists every
command. Read [the queue plugin](../../plugins/queue/README.md) for its row, the
empty-composer Enter shortcut, and editing or reordering the queue. The
extension API for queue management is [in the extension host](../../docs/design/extension-host.md#the-queue).

### Keys while editing

| Key | Action |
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
| Esc | Close a menu, stop a running turn and keep the draft, or clear an idle draft |
| Esc Esc | On an empty idle composer, open `/rewind` |
| Ctrl+T | Show or hide readable provider thinking |
| Ctrl+O (or F2) | Expand or collapse tool output |
| Shift+Tab | Change reasoning effort |

Ctrl+C stops a turn; with no turn running it clears the draft; with an empty
draft it asks for a second press within 2 seconds, then quits. Ctrl+D quits
only when nothing runs and the composer is empty. While messages are queued,
Ctrl+D and `/quit` also ask twice. Undo brings back a draft that Esc or Ctrl+C
cleared. Escape closes a menu first; twice on an empty idle composer opens the
[rewind list](#rewind-and-fork). Rebind the external editor, `interrupt`,
`toggle-expanded`, `toggle-thinking` and `search-history` by registering
actions with those names. The Vim plugin adds
[composer editing keys](../../plugins/vim/README.md).

Some keys depend on the terminal. On macOS, Alt keys need "Option as Meta".
tmux uses Ctrl+B as its prefix, so press it twice there. Without a keyboard
protocol, Ctrl+Backspace often arrives as Ctrl+H and deletes one character.
A selected editor plugin or a global plugin shortcut runs before Mote's
defaults. A view that has focus receives keys first. If several shortcuts
match, the first applicable stage wins; see
[input precedence](../../docs/design/frontend.md#who-gets-a-key-press).

Messages from a plugin or an agent's answer are conversation entries, not
your prompt. The terminal labels them with `◇`; Ctrl+O expands their body.
Plugins can draw rows, pickers and whole views above or below the composer.
The [extension guide](writing-extensions.md) shows the hooks.

### Paste and long drafts

A paste goes into the composer as it is. With
[`mote.paste`](../../plugins/paste/README.md), one over 10 lines or 1,000
characters is collapsed to a chip such as `[Pasted text #1, 312 lines]`, and
with [`mote.image`](../../plugins/image/README.md) a pasted or dropped image
file shows as `[Image #1, shot.png]`. In Kitty,
Ghostty and Rex it also shows the pictures the model looks at under the tool
call.

A chip is one character in the composer, so the cursor moves over it and
deletion removes all of it. Ctrl+G opens what it stands for in an external
editor. When a message returns to the composer or a draft is recalled, a chip
made there comes back. Plugins see the whole text through an action's `draft`,
while an editor plugin works with the chip as a position in the draft.

A sent message reaches the model in full. In the transcript and the queue, an
image stays a chip and a large paste is shown in full. The `keep_chip` option
of either plugin changes that for the messages you send from then on.
`mote.ui.register_paste` makes chips of your own.

### File mentions and images

Type `@` at the start of a word to suggest paths under the session directory.
The bundled `mentions` plugin provides this through the public API:

| Action | Result |
| --- | --- |
| Enter or Tab on a file | `@src/main.rs ` replaces the word |
| Enter or Tab on a directory | `@src/` with the menu still open on what is inside |
| A name with spaces | `@"my notes/a.md"`. Typing `@"` lets the query hold spaces |
| `me@example.com`, `@~/`, `@../`, `@/` | Nothing is suggested and the text is sent as typed |

The model receives the mention as text, not as an attachment. It uses `read`
when it needs the file. `.git` and Git-ignored files are excluded from the
suggestion walk; hidden files are kept. Outside a repository only `.gitignore`
files inside the directory apply. Symbolic links are listed but not followed.
Search ranks name matches, shorter names and shallower paths first. The
background walk starts with the first search. A tree with too many entries is
capped rather than indexed forever. See
[file mentions](../../docs/design/frontend.md#file-mentions) for the limits.

To show Mote an image, paste its path, drop the file on the terminal, or use
`@`. The message stays text, and the model reads the path as an image when its
model can see images. Supported formats are PNG, JPEG, GIF and WebP. Images are
kept in the session store, shared by forks, and capped per request. See
[images](../../docs/design/tool-system.md#images) for what is sent and where
the bytes live.

### Shell mode

A draft starting with `!` is a command for your own shell, run in the session
directory. The terminal shows that it is a shell command before Enter.

| Draft | Result |
| --- | --- |
| `!command` | Runs the command. The model sees the command and output with your next prompt; no model turn starts |
| `!!command` | Runs the command, but neither the model nor the saved session sees it |
| `!` or `!!` alone | Does nothing |
| ` !` (leading space) | Sent as an ordinary message |
| Several lines | Run as one script |

While a turn runs, `!` is refused and the draft stays, so you and the agent do
not change files at the same time. While a command runs, other commands and
prompts are refused; `/exit` still leaves Mote and stops the command. Esc,
Ctrl+C and `/interrupt` stop the command and everything it started, keeping
what it printed. There is no terminal or standard input for the command: `cat`
ends at once, programs asking `/dev/tty` fail, and full-screen editors are not
usable. Tool checks, filters and replaced `shell` tools do not apply because
you are running the command. Only the terminal treats `!` this way. Headless
and line mode send the text unchanged. See [shell mode](../../docs/design/frontend.md#shell-mode).

### Status in your terminal

Mote tells your terminal where it stands, with [OSC 7501](https://www.superlogical.com/rex/docs/build/program-status). A terminal that knows it, such as Rex, shows this in its tabs, so you see from another tab when Mote needs you or has finished. There is nothing to set up.

| Status | When |
| --- | --- |
| `working` | A turn, a `!` command or `/compact` runs |
| `blocked` | It waits for you: a [question](../../plugins/ask/README.md), a permission or a sign-in |
| `done` | The work succeeded, and you have not pressed a key or pasted since |
| `error` | The work failed, and you have not pressed a key or pasted since |
| `idle` | Otherwise, also after you stop a turn |

It is about the session on screen. The reports hold these words only: no prompts, paths or errors. Mote removes its status when it exits or opens your editor, and leaves `error` when it ends because the session cannot be saved.

Nothing is reported when the output is not a terminal, in [headless and JSON](automation.md) runs, or in VTE terminals older than 0.54, which would print the sequence.

## Commands, queues and session controls

A prompt is sent to the model. Slash commands such as `/help` run at once
rather than waiting in the queue. `/help` lists them; the important ones are
`/models`, `/effort`, `/theme`, `/compact`, `/session`, `/resume`, `/rewind`,
`/retry`, `/new`, `/name`, `/fork`, `/reload`, `/prompt`, `/mcp` and `/history`.

`/new` starts a fresh session. `/name TEXT` names the current one. `/resume`
lists sessions from this directory; Ctrl+A widens the list to every directory
in the store. `/resume ID` or `/resume NAME` goes straight to it, prompting only
when several sessions share the name. `/session` describes the current route,
directory, budget and token totals. `/history n` shows the newest `n` records
and `/history all` shows the entire session.

A session resumes in its original directory. `/resume`, `/new`, `/rewind`,
`/fork` and `/reload` refuse while a turn is running or messages are queued.
Switching sessions stops plugin processes, reloads Lua, and checks that the
destination exists before closing the current session. If opening fails, Mote
restores the previous session and shows the error. Sessions whose directory is gone remain listed but
cannot be opened. When you quit, Mote prints the command to come back after
restoring the terminal, unless no session was started.

### Saved sessions and the store

Mote saves sessions from all projects in one store, normally
`~/.local/share/mote/sessions` (or `$XDG_DATA_HOME/mote/sessions`). `/session`
shows the exact path. `--store DIR` keeps another store; a relative store path
starts at the process's working directory, even with `--dir`. Image files and
relative databases opened through `mote.sqlite` live under the selected store.

The default store is SQLite, one `sessions.sqlite3` file per store directory.
A file made by an older or newer Mote is refused and left untouched. The
bundled store plugin can use one readable file per session instead:

```lua
return {
    { name = "bundled.store", opts = { backend = "jsonl" } },
}
```

Only the selected store lists and opens sessions, and nothing converts
between backends. A new session is created by its first record. Opening Mote
and closing it without doing anything saves no session. A `!` command, a name,
a model or effort choice, or a plugin record counts too; `!!` saves nothing.
Finding a session prefers a unique ID, then a name. A fork keeps the name and
first prompt, so the list also shows the first prompt each fork added. See
[sessions and storage](../../docs/design/context-and-session-store.md#the-store)
for the store contract and the SQLite example.

Launch flags select or create a session before the terminal opens:

```sh
mote --continue                 # last used session of this directory
mote --resume                   # picker; or --resume NAME / ID
mote --session ID               # open an existing session by ID or name
mote --new my-session           # create it at launch; fail if the ID is taken
```

`--resume` with headless mode requires a name. `--dir PATH` sets the directory
recorded for new sessions without changing where Mote itself starts.

### Retry, stop, interrupt

Mote retries temporary model failures, waiting about 1, 2, 4 and 8 seconds
between attempts (or longer if the provider asks), up to five times in a step.
A silent request is retried once after the read timeout: 60 seconds for a
built-in provider, or ten minutes for a configured endpoint. When retries
give up, the error notice names the cause and a next step such as `/login` or
`/compact`. `/retry` starts a turn on the saved history without adding a
message, and works after a restart. Queued follow-ups stay paused until
`/resume-followups`. Compaction and extension model requests do not retry. See
[retrying](../../docs/design/session-runtime-and-agent-loop.md#retrying).

Stopping a turn does not undo finished tools. Accepted results stay. A call
that never started is cancelled. A call that may have changed something but
never returned is recorded as **unresolved**, and the model is told the
outcome is unknown. So is a shell command stopped while it runs; its output
so far is kept. Calls are never replayed after a crash or cancellation.
A script, or another tool that calls tools, that fails or is stopped also tells
the model which of those calls ran. A stopped one is unresolved if the outcome
of one of them is unknown.
Mote saves a reply before it runs the tools the reply asks for, so a resumed
session shows what was asked even if Mote died during a call. A turn reports
completion only after the store saves its final record. If a save fails, Mote
reports it and exits; changes to files remain.

### Rewind and fork

`/rewind`, or Esc twice quickly on an empty idle composer, lists saved prompts.
Choosing one forks the conversation to just before that prompt and puts the
prompt back in the composer. Nothing is sent, the original stays in `/resume`,
and files on disk are not changed. A fork is a new session with the history up
to the chosen point, including summaries and plugin records saved by then.
Tools already run before the fork point remain on disk. `/fork` creates a fork
at a point where no tool call is open and no prompt is unanswered. Rewinding
to before the first prompt starts a new session. The model and effort carry
over; the old session remains available. See
[resume and fork](../../docs/design/context-and-session-store.md#resume-and-fork).

## Context and long conversations

The context number comes from the token counts providers send with replies,
not an estimate. It shows a share of the request budget when Mote knows the
budget. With a configured endpoint that has no `context_window`, Mote cannot
know the share and shows the count alone. Reasoning counts even when it is not
sent again, so the figure can run slightly high. If a reply has no usage
count, or a summary was just saved, the number is unknown until the next
reply.

The context number appears as a status field in a footer, or as a single notice
when the context passes 80% if there is no footer. A low budget is the place
to `/compact` before a request fails. `/session` shows the totals for the
current session: input, cached input and output. Summaries, failed attempts
and extension requests are not in those totals. The complete rules are under
[context use](../../docs/design/frontend.md#context-use).

The default context manager keeps recent messages word for word and summarises
older ones when the input reaches 85% of the budget net of guidance, or when
you run `/compact`.
Summaries are saved as extension records, so original messages remain
readable. A failed or cancelled summary is not saved. You can change its
threshold and the share of the budget kept as recent work with bundled options:

```lua
return {
    { name = "bundled.context", opts = { compact_at = 0.7, keep_recent = 0.5 } },
}
```

`mote.infinite-context` is an alternative context manager where the model folds
finished stretches and can read the exact originals later; its
[README](../../plugins/infinite-context/README.md) has the commands and options.
Original history stays intact even when a context manager summarises it. See
[building a request](../../docs/design/context-and-session-store.md#building-a-request).

### Project instructions and skills

Mote reads `AGENTS.md` files and `.agents/skills` folders. Instructions load
from the home directory first, then from the project root down to the working
directory. Skill directories are searched in your home and the project, and the
nearest skill wins when two share a name. Skills are listed by name,
description and path. The model opens an applicable `SKILL.md` with its `read`
tool. Instructions are limited to 32 files of 64 KiB each, read once per
session and again after `/reload`. `/prompt` shows what the model will get.
More detail is in [the system prompt](../../docs/design/context-and-session-store.md#the-system-prompt).

## Tools

The built-in tools are `read`, `edit`, `write`, `shell` and `codemode`. `read`
returns UTF-8 files and images. `edit` replaces one exact match and fails if
there are several matches or the file changed since it was read. `write`
creates or replaces a file. `shell` runs in the session directory and keeps the
first and last 32 KiB of each stream; it has no time limit unless the call sets
`timeout_seconds`. `codemode` runs a JavaScript script that can call other
tools, including calls in parallel. Its result keeps at most 128 KiB of what
the script printed and returned, or of its error and output if it failed:
longer text keeps the first and last 64 KiB. Direct calls run one at a time. See
[native tools and Code Mode](../../docs/design/tool-system.md).

A call ends as succeeded, failed, rejected, cancelled or unresolved. A failed
call tells the model what went wrong. A blocked call is rejected with its
reason. Plugins can register checks before tool calls, whether the call comes
from the model, Code Mode or another tool.

MCP servers add their own tools, which the model finds and calls from
`codemode` scripts. [Connect MCP servers](configuration.md#connect-mcp-servers)
says how.

## Troubleshooting

Start with the latest error notice or the `/session` view. If the problem is
in a plugin, run a headless command; Lua errors go to stderr with file and line
and the rest of the plugin index still loads:

```sh
mote --headless --invoke hello
```

This checks Lua loading but does not print what `/hello` said. Use
`mote --init /dev/null` to see whether a problem persists without your plugins.

### Logs and privacy

Mote writes warnings and errors to private log files under
`$XDG_DATA_HOME/mote/logs`, normally `~/.local/share/mote/logs`. Logs are
shared by launches and processes, capped at five files of 5 MiB each. A
large burst can drop records instead of stopping the agent. Logs are not an
audit trail and not a backup. They do not contain prompts, replies, tool
arguments or output, file contents, credentials, endpoints, raw error text
or panic payloads, though IDs, tool names, plugin names and route names remain.
Filters accept levels and targets; third-party targets stay off:

```sh
RUST_LOG=mote=debug mote
RUST_LOG=mote::providers=debug mote
RUST_LOG=off mote
```

Debug records add lifecycle events and timings. An invalid filter falls back
to the default warnings and errors. See
[diagnostics](../../docs/design/diagnostics.md) for correlation, limits and
privacy.

To report a problem, [open an issue](https://github.com/Prometheus1400/Mote/issues)
with what you did, expected and saw; `mote --version`, system and terminal; the
provider and model without keys; whether `mote --init /dev/null` also shows it;
and the relevant `RUST_LOG=mote=debug` log from `mote.log`. Read the log before
posting it.
