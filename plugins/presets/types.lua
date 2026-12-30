---@meta
-- Options and exports of mote.ui.presets.

---Registers what belongs to no plugin, and returns options for those that draw
---the rest.
---@alias MotePresetLook fun(mote: table): MotePresetOptions?

---Options for each plugin, as in its README.
---@class MotePresetOptions
---@field margin? integer|{ left?: integer, right?: integer } blank columns at the sides of every plugin's rows
---@field tools? MoteToolsLook
---@field activity? table
---@field line? table
---@field stash? MoteStashLook
---@field dashboard? MoteDashboardOptions
---@field widgets? table
---@field queue? table
---@field history? table
---@field todo? table
---@field ask? MoteAskLook
---@field dock? table
---@field subagents? table
---@field usage? table
---@field processes? table

---@class MotePresetsOptions
---@field preset? string the look to start with; without it, the one last chosen with `/preset`
---@field looks? table<string, MotePresetLook> looks of your own

---Exports: `mote.extensions.get("mote.ui.presets", "add")`
---@class MotePresetsExports
---@field add fun(name: string, look: MotePresetLook)
