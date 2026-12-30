---@meta
-- Options and exports of mote.dashboard, and the items it shows.

---A text, one span, or several.
---@alias MoteDashboardContent string|MoteStyledSpan|{ spans: MoteStyledSpan[] }|nil|false

---What a `dashboard_items` export returns a list of: `text` and `token`,
---`spans`, or several `rows`.
---@class MoteDashboardItem
---@field id string stable, and unique within your plugin
---@field label? string put before it, in a column with the other labels
---@field text? string
---@field token? MoteSemanticToken
---@field spans? MoteStyledSpan[]
---@field rows? MoteDashboardContent[]

---@class MoteDashboardItemSettings
---@field label? string
---@field token? MoteSemanticToken colour of all of it
---@field render? fun(default: { spans: MoteStyledSpan[] }, ctx: MoteStartupContext): MoteDashboardContent draw a row of it yourself

---@class MoteDashboardHint
---@field [1] string the command
---@field [2] string what it does
---@field when? "model"|"no_model" only with, or without, a connected model

---@class MoteDashboardFrame
---@field border? string[] top left, top, top right, sides, bottom left, bottom right
---@field full? boolean as wide as the terminal, and not as the text

---A built-in (`logo`, `title`, `cwd`, `branch`, `model`, `hints`), a plugin
---(`you.news`), one item of a plugin (`you.news/latest`), `"*"` for every item
---that no entry names, `""` for a blank row, or a function that gives a row.
---@alias MoteDashboardEntry string|fun(ctx: MoteStartupContext): MoteDashboardContent

---What a look can offer for `mote.dashboard`, and what you can set.
---@class MoteDashboardOptions
---@field rows? MoteDashboardEntry[] from the top; what has nothing to show takes no space
---@field logo? string[] the rows of the `logo` entry; `{}` for none
---@field logo_beside? integer|false blank columns between the logo and the rows after it, up to a blank one, which it stands left of when they fit; `false` puts it above them
---@field mark? string before the title
---@field title? string
---@field version? string|false format of the version after the title
---@field no_model? string in place of the model while none is connected
---@field labels? { cwd?: string, branch?: string, model?: string }
---@field gap? integer blank columns after the labels
---@field hints? MoteDashboardHint[]
---@field stacked? boolean one hint on each row; otherwise only when they do not fit on one
---@field separator? string between hints on one row
---@field frame? MoteDashboardFrame|false
---@field margin? integer|{ left?: integer, right?: integer } blank columns, as in `mote.widgets`
---@field items? table<string, MoteDashboardItemSettings|false> by name; `false` hides one
---@field tokens? table<"mark"|"title"|"version"|"logo"|"label"|"value"|"model"|"missing"|"command"|"hint"|"frame"|"error", MoteSemanticToken>
---@field render? fun(default: { lines: MoteUiLine[] }, ctx: MoteStartupContext): MoteUiReturn draw it all yourself

---What other plugins can export for it.
---@class MoteDashboardExports
---@field dashboard_items? fun(ctx: MoteStartupContext): MoteDashboardItem[]
