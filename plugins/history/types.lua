---@meta
-- Options and exports of mote.history.

---@alias MoteHistoryTab "session"|"repo"|"all"

---@class MoteHistoryWords
---@field title? string
---@field query? string before what you type
---@field session? string the name of that tab
---@field repo? string
---@field all? string
---@field empty? string
---@field empty_filtered? string
---@field now? string
---@field minutes? string has `%d`, as do the next two
---@field hours? string
---@field days? string

---@class MoteHistoryOptions
---@field key? string|false
---@field command? string|false its name
---@field tabs? MoteHistoryTab[]
---@field tab? MoteHistoryTab the one it opens with
---@field preview_rows? integer 0 for none
---@field style? MotePickerStyle rows, markers and tokens; the look's otherwise
---@field separator? string between the parts of the muted text
---@field words? MoteHistoryWords
---@field hint? string the row that names the keys
---@field row? fun(prompt: MoteSavedPrompt, tab: MoteHistoryTab, default: MotePickRow): MotePickRow|nil change one row

---@class MoteHistoryExports
---@field open fun(query?: string) opens the list
