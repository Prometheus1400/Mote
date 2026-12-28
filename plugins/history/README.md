# mote.history

Finds what you wrote before. Press Up on an empty composer, type any words from the prompt, and press Enter to put it in the composer. Nothing is sent.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.history" } }
```

```text
Prompt history · repo
search> retry
▌ fix the retry countdown     2h ago
  add a test for the retry    3d ago

fix the retry countdown
so that Esc cancels it
Enter choose · Tab all · Esc close
```

| Key | Result |
| --- | --- |
| Up, on an empty composer | Opens the list |
| Up, Down | Select |
| Tab, Shift+Tab | This session, sessions in this repository, or every session in the store |
| Shift+Up, Shift+Down | Scroll the preview |
| Enter | Puts the prompt in the composer |
| Esc | Closes the list |

Every word you type has to be in the prompt, in any order. With [`mote.queue`](../queue/README.md), Up goes to the queue while messages wait. In a composer with text, Up and Down still [walk earlier prompts](../../docs/design/frontend.md#earlier-prompts), and Ctrl+R still opens Mote's own search.

The prompts come from your saved sessions, so deleting a session forgets them. Commands are not among them. The times are those of the session, because prompts have none. By default Mote saves sessions in the folder it was started in, so "all" is every session saved there. Start Mote with the same `--store` everywhere to search across projects. Outside a Git repository, the second tab is this folder and what is in it. While an [agent's conversation](../subagents/README.md#open-an-agent) is on screen, the list is still that of the main one.

## Options

These are the defaults. Give only what you want to change.

```lua
{ "mote.history", opts = {
    key = "up",                          -- on an empty composer; false: no key
    command = false,                     -- a command name of your own, e.g. "old": /old retry; not "history", which is Mote's
    tabs = { "session", "repo", "all" },
    tab = "repo",                        -- the one it opens with
    preview_rows = 5,                    -- 0: no preview
    style = { max_rows = 5 },            -- also `markers` and `tokens`
    separator = " · ",
    words = { title = "Prompt history", query = "search> ", repo = "repo" },
    hint = nil,                          -- the row that names the keys
    row = nil,                           -- function(prompt, tab, default) changes a row
} }
```

[`types.lua`](types.lua) lists every word. Colours and markers are those the look gives Mote's lists. A look can also bring its own options with [`ui.options`](../README.md#restyle-a-plugin-from-a-look). Yours win.

The `command` option is off by default because Mote has a built-in `/history` that redraws older output. A plugin command with a built-in's name replaces it when it is the only one registered ([0069](../../docs/decisions/0069-command-replacements.md)), so `command = "history"` would replace Mote's `/history`; pick another name unless that is what you want.

`mote.extensions.get("mote.history", "open")(query)` opens the list from another plugin. It is built on `mote.history.prompts` and [`mote.ui.pick`](../../docs/design/frontend.md#who-gets-a-key-press), which you can use for lists of your own.
