# mote.processes

Commands that keep running beside the conversation: servers, watchers, long builds. The agent starts one with the `process` tool, ends its turn, and gets a message when the process ends or prints a text it asked for. That message starts a turn if none is running.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.processes", "mote.dock" } }
```

`/ps` lists the processes with their last output, and stops one.

[`mote.dock`](../dock/README.md) is optional. It lists running processes below the composer, and lets you scroll through their output, see how they ended, and stop them. Without it, [`mote.line`](../line/README.md) shows `1 process · /ps` while something runs.

Mote stops every process on `/reload`, when you change session and when it exits. That includes a `--headless` run, which exits after its turn.

## Use the process tool

Use `process` for servers, watchers and commands likely to take more than about 30 seconds, including full test suites, clean builds and CI checks. Use `shell` for quick commands whose output you need now. A slow command belongs in `process` even when it will exit on its own; its exit notification brings the agent back.

When the agent has the `process` tool, Mote adds these rules to its prompt: choose `process` over `shell` for slow commands, end the turn instead of polling, watch for lines when something must happen before exit, and use `update` to fix noisy watches without restarting. The tool's schema keeps the mechanics, and these examples show the usual workflows.

Start with a watch already set if you need to know when a server is ready. Move on or end your turn; don't sleep or poll. `output` only reads logs already captured and accepts `containing` to search them. The start call has a brief grace period to catch immediate failures.

```text
{
  "action": "start",
  "name": "web",
  "command": "npm run dev",
  "notify": {
    "exit": "turn",
    "log_matches": [
      { "pattern": "ready|listening", "mode": "regex", "stream": "stdout" },
      { "pattern": "ERROR", "stream": "stderr", "repeat": true, "on": "context" }
    ]
  }
}
```

Watches match new output only and are removed after the first hit unless `repeat` is true. They match both streams and use literal substring matching by default. `regex` uses Rust regex syntax, which supports alternation and character classes but not lookaround or backreferences.

For a slow one-shot command, the exit notification is usually enough:

```text
{ "action": "start", "name": "tests", "command": "cargo test --locked" }
```

For recurring failures, wake on the errors and keep progress quiet until the next turn:

```text
{
  "action": "start",
  "name": "tests-watch",
  "command": "cargo test --locked --watch",
  "notify": {
    "log_matches": [
      { "pattern": "^test .* FAILED$", "mode": "regex", "stream": "stdout", "repeat": true },
      { "pattern": "Compiling ", "stream": "stderr", "repeat": true, "on": "context" }
    ]
  }
}
```

Watches see new output only, so set them before starting the command when the line could print immediately.

To change watches without restarting, call `update` with the process `id` and a `watches` object. Set `mode` to `append` or `replace` and pass `items` in the same format as `log_matches`. Use `remove` with `{ "pattern": "..." }` items to remove all watches with those exact patterns, or `clear` with no items.

`on` (per watch) and `exit` (per process) accept `turn` to bring the agent back, `context` to queue a message without waking it, and `ignore` to suppress the message. Watches and normal exits default to `turn`. An ignored failure is still queued as context; a start that fails during the grace period reports the failure in its tool result.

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
