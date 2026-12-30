---@meta

---The image a chip stands for.
---@class MoteImageFile
---@field path string its full path
---@field name string its file name

---@class MoteImageOptions
---@field label? string what the chip is called
---@field name? boolean show the file name in the chip
---@field render? fun(file: MoteImageFile, default: MotePasteElement): MotePasteElement|string|nil draw it yourself; a text goes in as it is, nil keeps the path as text
