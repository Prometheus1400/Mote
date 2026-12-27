---@meta
-- Options and exports of mote.widgets.

---@class MoteWidgetSettings
---@field gap? integer blank rows between it and the one above, instead of the general `gap`
---@field max_rows? integer does not apply while it has the keys
---@field min_width? integer hide it while the terminal has fewer columns
---@field min_height? integer hide it while the terminal has fewer rows

---A name with settings for this place only. `[1]` is what a plain entry would be.
---@class MoteWidgetPlaced : MoteWidgetSettings
---@field [1] string

---@class MoteWidgetsOptions
---@field order? (string|MoteWidgetPlaced)[] from the top: a plugin (`mote.dock`), one of its views (`mote.dock/dock`), or `"*"` for every view that no entry names. What is not in it is hidden
---@field gap? integer
---@field top? integer blank rows above the first one that shows something
---@field margin? integer|{ left?: integer, right?: integer } blank columns at the sides of everything Mote's plugins show above and below the composer
---@field views? table<string, MoteWidgetSettings|false> by name; `false` hides one
---@field layout? fun(default: MoteViewPlacement[], ctx: MoteViewsContext): MoteViewPlacement[]|nil has the last word; `nil` is the order in which plugins load

---What a look can export for it.
---@class MoteWidgetsExports
---@field widgets_options? fun(): MoteWidgetsOptions|nil the user's options win
