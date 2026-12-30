---@meta

---The image a chip stands for.
---@class MoteImageFile
---@field path string its full path
---@field name string its file name

---@class MoteImageOptions
---@field label? string what the chip is called
---@field name? boolean show the file name in the chip
---@field keep_chip? boolean the sent message shows the chip, not the path
---@field render? fun(file: MoteImageFile, default: MotePasteElement): MotePasteElement|string|nil draw it yourself; a text goes in as it is, nil keeps the path as text
---@field preview? MoteImagePreview|false `false` shows no pictures under tool calls

---@class MoteImagePreview
---@field columns? integer the widest a picture gets, in cells
---@field rows? integer the tallest, at most 30
---@field indent? integer blank columns left of it
---@field render? fun(image: MoteToolImage, rows: MoteUiLine[]): MoteUiLine[]|nil add to the rows of one picture, or leave it out
