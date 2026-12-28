---@meta
-- Options, exports and events of mote.dock, and the rows it shows.

---What a `dock_rows` export returns a list of.
---@class MoteDockRow
---@field id string stable, and unique within your plugin
---@field label string
---@field status? string
---@field token? MoteSemanticToken colour of the status
---@field label_token? MoteSemanticToken colour of the label
---@field detail? string cut off first when the row is too narrow
---@field parent? string `id` of another of your rows, to show this one below it
---@field singular? string what the summary counts, such as `process`
---@field plural? string default `singular` with an s
---@field inspect? fun(count: integer, skip: integer): MoteDockDetails what Enter shows: the last `count` lines, without the newest `skip`. Called on every redraw while open, also after you no longer return the row, so that the user sees how it ended
---@field open? fun() what Enter does instead of `inspect`; the composer has the keys afterwards
---@field session? string the id of the session it opens, to mark the row while that is on screen
---@field stop? fun()

---@class MoteDockDetails
---@field title? string the label of the row by default
---@field status? string
---@field token? MoteSemanticToken colour of the status
---@field fields? MoteDockField[] rows under the status, such as the command
---@field lines string[] oldest first, without colours
---@field total? integer how many lines there are in all. Without it the user cannot scroll

---@class MoteDockField
---@field label string
---@field value string wraps to at most three rows
---@field token? MoteSemanticToken colour of the value

---@class MoteDockEntry
---@field key string
---@field row MoteDockRow
---@field depth integer

---@class MoteDockTokens
---@field summary? MoteSemanticToken
---@field hint? MoteSemanticToken
---@field label? MoteSemanticToken
---@field selected? MoteSemanticToken
---@field status? MoteSemanticToken
---@field detail? MoteSemanticToken
---@field title? MoteSemanticToken
---@field rule? MoteSemanticToken
---@field border? MoteSemanticToken
---@field field? MoteSemanticToken
---@field value? MoteSemanticToken
---@field output? MoteSemanticToken
---@field error? MoteSemanticToken

---@class MoteDockKeys
---@field open? string[] work only while the composer is empty
---@field up? string on the first row it returns to the composer
---@field down? string
---@field page_up? string in what Enter shows
---@field page_down? string
---@field inspect? string
---@field stop? string
---@field close? string

---@class MoteDockOptions
---@field area? "above-composer"|"below-composer"
---@field max_rows? integer
---@field inspect_rows? integer
---@field refresh_ms? integer how often it asks for rows again while any are shown
---@field margin? integer|{ left?: integer, right?: integer } blank columns at the sides; what is not given is that of `mote.widgets`, of the look, or 0
---@field separator? string
---@field marker? string
---@field main? string label of the row that goes back to the main conversation
---@field rule? string|false the line that is repeated above what Enter shows
---@field border? string[]|false around the output: top left, top, top right, side, bottom left, bottom right
---@field words? { to_open?: string, open?: string, look?: string, stop?: string, back?: string, shown?: string, scroll?: string, status?: string, output?: string, empty?: string, lines?: string } in the hints, after a row that is on screen, and in what Enter shows
---@field hints? boolean
---@field keys? MoteDockKeys
---@field tokens? MoteDockTokens
---@field render? fun(rows: MoteDockEntry[], ctx: MoteViewContext, default: MoteViewNode): MoteUiReturn draw it yourself; `ctx.view` says which of its two views, `ctx.focused` whether it has the keys

---Exports: `mote.extensions.get("mote.dock", "rows")`
---@class MoteDockExports
---@field rows fun(): MoteDockEntry[] every plugin's rows, in order

---Send the event `dock.changed` after your rows change, to redraw at once.
