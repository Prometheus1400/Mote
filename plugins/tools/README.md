# mote.tools

How tool calls, notices and messages from plugins look in the transcript.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.tools" } }
```

By itself it changes nothing: `layout = "native"` is Mote's own drawing. A [look](../presets/README.md) picks another layout, or you do.

`blocks` gives each call a header, and what came back under it. The looks `codex` (here with `rows = 2`) and `claude-code` use it:

```text
• Ran seq 1 20                     ⏺ Bash(seq 1 20)
  └ 1                                ⎿  1
    2                                   2
    … +16 lines                         3
    19                                  … +17 lines (ctrl+o to expand)
    20
```

`summary` gives a run of routine calls one row, and edits and writes a preview. The row says how many calls there were of each kind. What they were about is in the row for each kind that it opens into when it does not fit, and in full with Ctrl+O. The look `quiet` uses it, with icons from a [Nerd Font](https://www.nerdfonts.com):

```text
▸ 󰈙 read 2 ·  shell · 2.2s
󰏫 edit  src/x.rs  +1 -1
│ 3 - let a = 1;
╰ 3 + let a = 2;
```

`blocks` also draws [messages that plugins send to the agent](../../docs/design/extension-host.md#processes-and-messages-to-the-agent), such as the end of a process or an agent's answer, with the same marks:

```text
• Process web exited with code 1 after 4m 12s
  └ listening on :3000
    Error: address already in use
```

Ctrl+O shows everything in full in every layout. A tool that [describes its calls](../../docs/design/terminal-appearance.md#tools-that-describe-their-calls) is shown in its own words.

## Options

An example. Give only what you want to change. Your options win over those of a look. All defaults are at the top of [`init.lua`](init.lua), and [`types.lua`](types.lua) lists every field.

```lua
{ "mote.tools", opts = {
    layout = "blocks",               -- "native", "blocks" or "summary"
    blocks = {
        header = "verb",             -- "name": Bash(cargo test)
        mark = "• ",
        gap = 1,                     -- blank rows between calls
        names = { shell = "Shell" }, -- for each kind of call
        explored = true,             -- reads one after the other are one block
        -- `rows` from the start, and with `tail` as many from the end.
        result = { rows = 2, tail = true, diff_rows = 8, status = false },
        tokens = { mark = { success = "tool.success", failed = "tool.error" } },
    },
    summary = {
        icons = { shell = "$" },
        -- "shared", "one" for a preview, or "one_if_alone" in the group.
        layouts = { shell = "one" },
        diff_rows = 8,
        duration = true,
    },
    notices = false,                 -- or marks and colours for each level
    render = nil,
} },
```

The kinds are `shell`, `read`, `edit`, `write`, `codemode`, `mcp` and `generic`. `render` replaces the drawing. It gets the calls and the rows the layout made, and `nil` leaves the calls to Mote:

```lua
render = function(ctx, default)
    if ctx.expanded then return default end
    return { ("%d calls"):format(#ctx.calls) }
end
```

A look can bring its own options for it with [`ui.options`](../README.md#restyle-a-plugin-from-a-look).
