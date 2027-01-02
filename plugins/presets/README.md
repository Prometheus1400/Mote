# mote.ui.presets

Complete looks for Mote, and `/preset` to switch between them.

```lua
{ "Prometheus1400/Mote", plugins = {
    "mote.line", "mote.tools", "mote.activity", "mote.dashboard",
    { "mote.ui.presets", opts = { preset = "codex" } },
} }
```

A look is one Lua file: the composer, the messages, and options for the plugins that draw the rest. `mote` is the native look. The others are [`codex`](looks/codex.lua), [`claude-code`](looks/claude-code.lua) and [`mote-minimal`](looks/mote-minimal.lua).

A look only styles the plugins you enable. Without `mote.line` there is no footer, without `mote.dashboard` nothing above the composer of a new session, without `mote.activity` no working row, and without `mote.tools` Mote draws tool calls its own way.

`init.lua` lives in `$XDG_CONFIG_HOME/mote` (or `~/.config/mote`), or wherever `--init PATH` points. Pick a look with `opts.preset`, as above.

Without `opts.preset`, the look you last chose with `/preset` is used. With neither, the plugin draws nothing and Mote shows its native look. An unknown name is reported as a warning, and Mote shows its native look.

Use `/preset` to list the looks, with the current one marked, or to switch:

- `/preset` lists them. The one on is marked `(current)`; with no choice made that is `mote`, the native look.
- `/preset codex` switches and remembers the choice for the next start. If the switch fails, the previous look stays.
- `/preset mote` returns to the native look. When it is already on, Mote says so and changes nothing.

To remove the presets altogether, delete the entry, or set `enabled = false`.

## mote-minimal

`mote-minimal` puts a muted prompt on the plain terminal background, with a
blank row above and below the input. Messages use the native look, and
suggestions and pickers use a `›` marker instead of the native bar.
With `mote.dashboard`, a new session shows the particle mark in two rows of braille beside the name and the hints.
With `mote.line`, the footer shows the model and effort, whether thinking is
visible, context when there is room, and then what other plugins add to it.
`mote.activity` shows a quiet working row with elapsed time and the interrupt key, behind a square that grows through the mark's three sizes.
When the turn ends it shows the time it took and the share of input read from
cache, after `failed` or `stopped` if it did not finish. The dashboard, queue,
to-do list and subagent list use fewer headings and rows: widgets sit one blank
row below the transcript, and queued messages drop their heading and line up
with the tool and working rows. The dock shows a count until opened. Notices
and the questions of `mote.ask` use the same marks, without a shaded frame.

Install `mote.tools` to draw tool calls with this look.

Calls fold into quiet lines with a status mark (`·` running, `•` done, `×` failed). A single call draws on its own line, and a finished edit or write keeps its diff beneath it, up to 8 rows (for a write, the lines it added):

```text
 • read src/session/mod.rs
 • edit src/agent/turn_loop.rs  +1 -1
 │ 1 - let retries = 1;
 ╰ 1 + let retries = 3;
 • write notes/plan.md
 │ 1 + # Plan
 ╰ 2 + - ship it
 × $ cargo clippy  error: 1 error found
```

When a diff is longer, it stops after eight rows and `╰ … +N more lines` counts the rest. A failed or cancelled edit or write shows no diff.

Consecutive `read` calls group into one summary line under `explored` and consecutive `shell` calls under `ran`. Edits, writes and other tools (such as MCP calls) draw on their own lines and break up a group:

```text
 • explored 3 files  src/lib.rs, Cargo.toml, README.md
 • ran 2 commands  cargo test
 × ran 2 commands  git switch main: fatal: invalid reference: main
```

Labels and counts stay muted and paths and commands stand out. A group takes its mark from its calls — failed if any failed, running if any is still running — and its detail is the file list for `explored`, or the first command (or the failing command and its error, in red) for `ran`.

A tool that describes its calls can add a detail, such as the topics of a fold. Otherwise, a single call adds nothing beyond its label and subject except a fact the mark cannot tell you: `+3 -1` on an edit, `not applied` on a cancelled edit, or the last error line in red on a failure (its exit status when it printed none). Press `ctrl+o` to unfold calls to Mote's native detail — full output, complete diffs and commands — and `ctrl+o` again to fold them.

## Make your own

Copy one of the files next to your `init.lua`, change it, and add it. It then appears in `/preset`:

```lua
{ "mote.ui.presets", opts = {
    looks = { calm = require("./looks/calm.lua") },
} },
```

```lua
-- looks/calm.lua
return function(mote)
    mote.ui.register_composer({ prompt = "» ", border = false })
    return {
        margin = 1,                             -- blank columns at the sides of every plugin's rows
        tools = { layout = "blocks", blocks = { mark = "* " } },
        line = { items = { model = { token = "accent" } } },
        todo = { widget = { heading = "" } },
    }
end
```

It returns options for each plugin, under the plugin's full name, or without `mote.` for Mote's own. They are the ones in that plugin's README, and what you set in `init.lua` wins over them: `tools`, `line`, `stash`, `widgets`, `queue`, `history`, `todo`, `ask`, `activity`, `dock`, `processes` and `subagents`.

Names are lowercase letters, digits and hyphens, starting with a letter. `mote` is reserved for the native look, and a name that is already taken is an error. Another plugin can add a look with `mote.extensions.get("mote.ui.presets", "add")(name, look)`. If that is the one saved by `/preset`, it applies as soon as it is added.

[Restyle a plugin from a look](../README.md#restyle-a-plugin-from-a-look) says how a look reaches a plugin, and [`types.lua`](types.lua) lists the options and exports.
