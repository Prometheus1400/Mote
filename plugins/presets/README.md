# mote.ui.presets

Complete looks for Mote, and `/preset` to switch between them.

```lua
{ "Prometheus1400/Mote", plugins = {
    "mote.line", "mote.tools", "mote.activity", "mote.dashboard",
    { "mote.ui.presets", opts = { preset = "quiet" } },
} }
```

A look is one Lua file: the composer, the messages, and options for the plugins that draw the rest. `mote` is the native look. The others are [`quiet`](looks/quiet.lua), [`codex`](looks/codex.lua), [`claude-code`](looks/claude-code.lua) and [`mote-minimal`](looks/mote-minimal.lua).

A look only styles the plugins you enable. Without `mote.line` there is no footer, without `mote.dashboard` nothing above the composer of a new session, without `mote.activity` no working row, and without `mote.tools` Mote draws tool calls its own way.

`init.lua` lives in `$XDG_CONFIG_HOME/mote` (or `~/.config/mote`), or wherever `--init PATH` points. Pick a look with `opts.preset`, as above.

Without `opts.preset`, the look you last chose with `/preset` is used. With neither, the plugin draws nothing and Mote shows its native look. An unknown name is reported as a warning, and Mote shows its native look.

Use `/preset` to list the looks, with the current one marked, or to switch:

- `/preset` lists them. The one on is marked `(current)`; with no choice made that is `mote`, the native look.
- `/preset codex` switches and remembers the choice for the next start. If the switch fails, the previous look stays.
- `/preset mote` returns to the native look. When it is already on, Mote says so and changes nothing.

To remove the presets altogether, delete the entry, or set `enabled = false`.

## mote-minimal

`mote-minimal` keeps Mote's native look — the composer, messages, thinking label and spacing — and changes only how tool calls draw. It needs `mote.tools`; without it, tool calls draw natively.

Each call folds to one summary line, starting with a status mark (`·` running, `•` done, `×` failed) and then what the tool was given:

```text
 • $ cargo test  test result: ok. 48 passed; 0 failed
 • edit src/agent.rs  let retries = 3;  +3 -1
 × $ cargo clippy  error: 1 error found  exit 101
 • read src/session.rs  420 lines
```

A shell command shows the last line of its output, which is usually the result line of a test run or build; a failure shows its last output line in red along with its exit status. An edit shows the first line it added, or `not applied` when it was cancelled. A write shows how many lines it wrote. Press `ctrl+o` to unfold calls to Mote's native detail — full output, diffs and commands — and `ctrl+o` again to fold them.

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

It returns options for each plugin, under the plugin's full name, or without `mote.` for Mote's own. They are the ones in that plugin's README, and what you set in `init.lua` wins over them: `tools`, `line`, `widgets`, `queue`, `history`, `todo`, `ask`, `activity`, `dock`, `processes` and `subagents`.

Names are lowercase letters, digits and hyphens, starting with a letter. `mote` is reserved for the native look, and a name that is already taken is an error. Another plugin can add a look with `mote.extensions.get("mote.ui.presets", "add")(name, look)`. If that is the one saved by `/preset`, it applies as soon as it is added.

[Restyle a plugin from a look](../README.md#restyle-a-plugin-from-a-look) says how a look reaches a plugin, and [`types.lua`](types.lua) lists the options and exports.
