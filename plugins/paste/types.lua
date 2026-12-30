---@meta

---What was pasted.
---@class MotePaste
---@field text string
---@field lines integer
---@field chars integer

---@class MotePasteOptions
---@field lines? integer a paste with more lines is collapsed
---@field chars? integer and so is one with more characters
---@field label? string what the chip is called
---@field words? { lines?: string, chars?: string } what the size is counted in
---@field format? string the whole chip, with `{label}`, `{n}` and `{detail}` filled in
---@field keep_chip? boolean the sent message shows the chip, not the whole paste
---@field render? fun(paste: MotePaste, default: MotePasteElement): MotePasteElement|string|nil draw it yourself; a text goes in as it is, nil keeps the paste as text
