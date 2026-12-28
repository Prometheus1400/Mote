---@meta
-- Options, exports and events of mote.todo.

---@class MoteTodoItem
---@field id integer never used again in the same session
---@field title string
---@field status "open"|"active"|"done"

---@class MoteTodoList
---@field items MoteTodoItem[] in order
---@field done integer
---@field total integer

---What the tool takes. One wrong number, and nothing changes.
---@class MoteTodoChange
---@field add? string[] titles
---@field before? integer add them before this one
---@field done? integer[]
---@field start? integer[] replaces what was in progress
---@field remove? integer[]

---@class MoteTodoWidget
---@field max_rows? integer rows for items, and for the row that counts the hidden ones
---@field collapsed? boolean start as one row
---@field heading? string an empty text leaves the row out
---@field margin? integer|{ left?: integer, right?: integer } blank columns at the sides; what is not given is that of `mote.widgets`, of the look, or 1 and 0
---@field rail? { row?: string, last?: string }
---@field icons? { done?: string, active?: string, open?: string } an empty text shows none
---@field separator? string
---@field words? { progress?: string, done?: string, open?: string } formats
---@field tokens? table<"heading"|"progress"|"rail"|"more"|"done_icon"|"active_icon"|"open_icon"|"done"|"active"|"open", MoteSemanticToken>
---@field render? fun(list: MoteTodoList, ctx: MoteTodoContext, default: MoteViewNode): MoteUiReturn draw it yourself

---@class MoteTodoContext : MoteViewContext
---@field collapsed boolean

---@class MoteTodoOptions
---@field about? string what the model reads about when and how to use the tool
---@field remind? boolean|fun(list: MoteTodoList): string|nil
---@field key? string|false shows the list as one row, or in full again
---@field widget? MoteTodoWidget|false

---Exports: `mote.extensions.get("mote.todo", "get")`
---@class MoteTodoExports
---@field get fun(): MoteTodoList not while drawing
---@field change fun(change: MoteTodoChange): MoteTodoList

---Sent as `todo.changed` after every change.
---@alias MoteTodoChanged MoteTodoList

---What a look can offer for `mote.todo`.
---@class MoteTodoLook
---@field widget? MoteTodoWidget
