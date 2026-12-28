-- Rosé Pine palettes adapted for Mote semantic theme tokens.
-- Source: https://github.com/rose-pine/palette at 92af52b465ab6e47437aca223c9b8d3009a2023b
-- Palette source: palette.json (main, moon, dawn).
-- License and modifications: third_party/themes/rose-pine/.

---@class BundledRosePineColors
---@field base string
---@field text string
---@field subtle string
---@field muted string
---@field overlay string
---@field iris string
---@field love string
---@field gold string
---@field pine string
---@field foam string
---@field rose string

---@class BundledRosePinePalette
---@field name string
---@field dark boolean
---@field colors BundledRosePineColors

---@class BundledRosePineTheme
---@field colors table<string, string>

---@param fg string
---@param bg string
---@param amount number
---@return string
local function mix(fg, bg, amount)
    ---@param a number
    ---@param b number
    ---@return number
    local function channel(a, b)
        local x = tonumber(fg:sub(a, b), 16)
        local y = tonumber(bg:sub(a, b), 16)
        return math.floor(x * amount + y * (1 - amount) + 0.5)
    end
    return string.format("#%02x%02x%02x", channel(2, 3), channel(4, 5), channel(6, 7))
end


---@type BundledRosePinePalette[]
local palettes = {
    { name = "rose-pine-main", dark = true, colors = { base = "#191724", text = "#e0def4", subtle = "#908caa", muted = "#6e6a86", overlay = "#26233a", iris = "#c4a7e7", love = "#eb6f92", gold = "#f6c177", pine = "#31748f", foam = "#9ccfd8", rose = "#ebbcba" } },
    { name = "rose-pine-moon", dark = true, colors = { base = "#232136", text = "#e0def4", subtle = "#908caa", muted = "#6e6a86", overlay = "#393552", iris = "#c4a7e7", love = "#eb6f92", gold = "#f6c177", pine = "#3e8fb0", foam = "#9ccfd8", rose = "#ea9a97" } },
    { name = "rose-pine-dawn", dark = false, colors = { base = "#faf4ed", text = "#464261", subtle = "#797593", muted = "#9893a5", overlay = "#f2e9e1", iris = "#907aa9", love = "#b4637a", gold = "#ea9d34", pine = "#286983", foam = "#56949f", rose = "#d7827e" } },
}

return {
    setup = function()
        for _, palette in ipairs(palettes) do
            ---@type BundledRosePineColors
            local c = palette.colors
            local added = mix(c.pine, c.base, palette.dark and 0.20 or 0.24)
            local removed = mix(c.love, c.base, palette.dark and 0.20 or 0.24)
            local added_emphasis = mix(c.pine, c.base, palette.dark and 0.36 or 0.30)
            local removed_emphasis = mix(c.love, c.base, palette.dark and 0.36 or 0.30)
            -- Row backgrounds tint the variant base on dark themes and white
            -- paper on light themes; derived accents keep rows at 3:1 or better.
            ---@param color string
            ---@param dark_amount number
            ---@return string
            local function row_bg(color, dark_amount)
                if palette.dark then
                    return mix(color, c.base, dark_amount)
                end
                return mix(color, "#ffffff", 0.08)
            end
            local user_bg = row_bg(c.foam, 0.16)
            local pending_bg = row_bg(c.muted, 0.05)
            local success_bg = row_bg(c.pine, 0.10)
            local error_bg = row_bg(c.love, 0.10)
            local muted = mix(c.muted, c.text, 0.25)
            local running = palette.dark and c.gold or mix(c.gold, c.text, 0.30)
            ---@type BundledRosePineTheme
            local theme = {
                colors = {
                    ["text.primary"] = c.text,
                    ["text.secondary"] = c.subtle,
                    ["text.muted"] = muted,
                    accent = c.iris,
                    success = c.pine,
                    warning = c.gold,
                    error = c.love,
                    ["composer.border"] = c.muted,
                    ["composer.prompt"] = c.iris,
                    ["composer.placeholder"] = c.muted,
                    ["message.user"] = c.text,
                    ["message.userBackground"] = user_bg,
                    ["message.assistant"] = c.text,
                    ["tool.name"] = c.foam,
                    ["tool.argument"] = c.subtle,
                    ["tool.running"] = running,
                    ["tool.success"] = c.pine,
                    ["tool.error"] = c.love,
                    ["tool.read"] = c.foam,
                    ["tool.shell"] = c.rose,
                    ["tool.edit"] = c.iris,
                    ["tool.write"] = c.pine,
                    ["tool.codemode"] = c.gold,
                    ["tool.pendingBackground"] = pending_bg,
                    ["tool.successBackground"] = success_bg,
                    ["tool.errorBackground"] = error_bg,
                    ["diff.added"] = c.pine,
                    ["diff.removed"] = c.love,
                    ["diff.addedBackground"] = added,
                    ["diff.removedBackground"] = removed,
                    ["diff.addedEmphasis"] = added_emphasis,
                    ["diff.removedEmphasis"] = removed_emphasis,
                    ["markdown.heading"] = c.iris,
                    ["markdown.link"] = c.foam,
                    ["markdown.code"] = c.text,
                    ["markdown.inlineCode"] = c.foam,
                    ["syntax.keyword"] = c.iris,
                    ["syntax.string"] = c.pine,
                    ["syntax.comment"] = c.muted,
                    ["syntax.function"] = c.rose,
                    ["syntax.type"] = c.foam,
                },
            }
            mote.ui.register_theme(palette.name, theme)
        end
    end,
}
