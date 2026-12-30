---@meta
-- Options, exports and events of mote.line, and the items it shows. It exports
-- `shows_line_items`, so that a plugin with items knows that somebody shows them.

---What an item can be: a text, one span, or several.
---@alias MoteLineContent string|MoteStyledSpan|{ spans: MoteStyledSpan[] }|nil|false

---What a `line_items` export returns a list of: `text` and `token`, or `spans`.
---@class MoteLineItem
---@field id string stable, and unique within your plugin
---@field text? string
---@field token? MoteSemanticToken
---@field spans? MoteStyledSpan[]
---@field when? MoteViewWhen the session on screen with which it is there; default `main`, the open one
---@field first? boolean put before the other entries on its side when `*` shows it; default false

---@alias MoteLineBuiltIn "cwd"|"branch"|"provider"|"model"|"effort"|"thinking"|"context"|"queued"|"phase"|"elapsed"

---@class MoteLineItemSettings
---@field label? string put before it
---@field token? MoteSemanticToken colour of all of it
---@field cut? "start"|"end" where to shorten it when the row is too narrow; `start` needs an item of one colour
---@field min_width? integer hide it while the terminal has fewer columns
---@field render? fun(default: { spans: MoteStyledSpan[] }, ctx: MoteStatusContext): MoteLineContent draw it yourself; called only while it has something to show
---@field hint? string|false for `context`: what to do when it is nearly full, `/compact` by default

---A name with settings for this place only. `[1]` is what a plain entry would be.
---@class MoteLinePlaced : MoteLineItemSettings
---@field [1] string|fun(ctx: MoteStatusContext): MoteLineContent

---A built-in, a plugin (`mote.stash`), one item of a plugin
---(`mote.stash/draft`), `"*"` for every item that no entry names, or a function.
---@alias MoteLineEntry MoteLineBuiltIn|"*"|string|fun(ctx: MoteStatusContext): MoteLineContent|MoteLinePlaced

---@class MoteLineRow
---@field left? MoteLineEntry[] shortened first when the row is too narrow
---@field right? MoteLineEntry[]
---@field separator? string

---@class MoteLineOptions
---@field lines? MoteLineRow[] a row with nothing to show takes no space
---@field separator? string
---@field margin? integer|{ left?: integer, right?: integer } blank columns at the sides; what is not given is that of `mote.widgets`, of the look, or 0
---@field tokens? { separator?: MoteSemanticToken, error?: MoteSemanticToken }
---@field items? table<string, MoteLineItemSettings|false> by name; `false` hides one
---@field render? fun(default: { lines: MoteUiLine[] }, ctx: MoteStatusContext): MoteUiReturn draw it all yourself

---What other plugins can export for it.
---@class MoteLineExports
---@field line_items? fun(ctx: MoteStatusContext): MoteLineItem[] called when the footer is drawn

---Send the event `line.changed` after your items change, to redraw at once. To
---avoid putting the same status in two places, check
---`#mote.extensions.providers("shows_line_items") == 0` before drawing your own.
