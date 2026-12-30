# mote.processes

Commands that keep running beside the conversation: servers, watchers, long builds. The agent starts one with the `process` tool, ends its turn, and gets a message when the process ends or prints a text it asked for. That message starts a turn if none is running.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.processes", "mote.dock" } }
```

`/ps` lists the processes with their last output, and stops one.

[`mote.dock`](../dock/README.md) is optional. It lists running processes below the composer, and lets you scroll through their output, see how they ended, and stop them. Without it, [`mote.line`](../line/README.md) shows `1 process · /ps` while something runs.

Mote stops every process on `/reload`, when you change session and when it exits. That includes a `--headless` run, which exits after its turn.

## Options

These are the defaults. Give only what you want to change.

```lua
{ "mote.processes", opts = {
    max_running = 8,
    keep_finished = 10,       -- how many ended ones the agent can still list and read
    grace_ms = 1000,          -- `start` waits this long for a command that fails at once
    tail_lines = 10,          -- last lines in a message about the end
    output_lines = 40,
    block_background = true,  -- refuse & and nohup in the shell tool, and say what to do instead
    command = "ps",           -- its name; false: no command
    line = {                  -- the footer item without a dock; false: none
        words = { one = "%d process", many = "%d processes" },
        separator = " · ",
        tokens = { count = "text.secondary", separator = "text.muted", hint = "text.muted" },
    },
    picker = { title = "Processes", empty = "no processes", stop = "Stop", back = "Back" },
    dock = {
        singular = "process", plural = "processes",
        icon = nil,           -- instead of the state's icon in the dock
        tokens = {
            running = "accent", stopping = "warning",
            succeeded = "success", failed = "error", stopped = "text.muted",
        },
        row = nil,            -- function(process, default) changes a row, or drops it by returning nil
    },
} }
```

`notify` decides what the agent hears. Return `false` for nothing, `"quiet"` for a message that does not wake it, or `{ text = ..., wake = ... }`, where the text is also what you see:

```lua
notify = function(process, event)
    if event.kind == "succeeded" and process.name:find("dev") then return "quiet" end
end
```

The tool [describes its calls](../../docs/design/terminal-appearance.md#tools-that-describe-their-calls), such as "Started web", and your look draws them. To use other words, replace the description in your `init.lua`:

```lua
mote.ui.register_tool_display("process", {
    label = "process",
    describe = function(call)
        return { verb = call.args.action, subject = call.args.name or call.args.id }
    end,
})
```

## Use it from another plugin

| Name | What it does |
| --- | --- |
| `mote.extensions.get("mote.processes", "list")()` | Every process, running or ended |
| `… "get")(id)`, `… "output")(id, lines)` | One process, its last lines |
| `… "start")({ command = "npm run dev", name = "web" })` | Starts one |
| `… "stop")(id)`, `… "write")(id, text)` | Stops it, writes to its input |
| `mote.on("processes.changed", fn)` | `{ what, process }` when one starts, is told to stop or ends |

[`types.lua`](types.lua) lists every field. To run a process of your own without the agent hearing of it, use [`mote.process.spawn`](../../docs/design/extension-host.md#processes-and-messages-to-the-agent) directly.
