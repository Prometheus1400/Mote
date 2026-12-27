---@meta

---@class MoteStashLine
---@field label? string
---@field separator? string
---@field preview_columns? integer
---@field tokens? table<"label"|"separator"|"preview", MoteSemanticToken>
---@field render? fun(text: string, ctx: MoteStatusContext, default: MoteLineItem): MoteLineContent draw it yourself

---@class MoteStashOptions
---@field key? string|false
---@field command? string|false its name
---@field line? MoteStashLine|false `false` offers no footer item; read the text with `get`

---@class MoteStashExports
---@field get fun(): string|nil
---@field set fun(text: string|nil) replaces what is stashed; nil or a blank text discards it

---Sent as `stash.changed`.
---@class MoteStashChanged
---@field present boolean
