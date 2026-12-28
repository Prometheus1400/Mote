-- Tokyo Night palettes adapted for Mote semantic theme tokens.
-- Source: https://github.com/folke/tokyonight.nvim at 590951094a8f0b422b17c45788500fd719de86aa
-- Palette source: lua/tokyonight/colors/{storm,moon,night,day}.lua and
-- resolved extras/opencode/tokyonight_day.json (day inversion/blending).
-- License and modifications: third_party/themes/tokyo-night/.

---@class BundledTokyoNightColors
---@field bg string
---@field fg string
---@field fg_dark string
---@field comment string
---@field blue string
---@field green string
---@field yellow string
---@field red string
---@field dark3 string
---@field dark5 string
---@field cyan string
---@field magenta string

---@class BundledTokyoNightPalette
---@field name string
---@field dark boolean
---@field colors BundledTokyoNightColors

---@class BundledTokyoNightTheme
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


---@type BundledTokyoNightPalette[]
local palettes = {
    { name = "tokyo-night", dark = true, colors = { bg = "#1a1b26", fg = "#c0caf5", fg_dark = "#a9b1d6", comment = "#565f89", blue = "#7aa2f7", green = "#9ece6a", yellow = "#e0af68", red = "#f7768e", dark3 = "#545c7e", dark5 = "#737aa2", cyan = "#7dcfff", magenta = "#bb9af7" } },
    { name = "tokyo-night-storm", dark = true, colors = { bg = "#24283b", fg = "#c0caf5", fg_dark = "#a9b1d6", comment = "#565f89", blue = "#7aa2f7", green = "#9ece6a", yellow = "#e0af68", red = "#f7768e", dark3 = "#545c7e", dark5 = "#737aa2", cyan = "#7dcfff", magenta = "#bb9af7" } },
    { name = "tokyo-night-moon", dark = true, colors = { bg = "#222436", fg = "#c8d3f5", fg_dark = "#828bb8", comment = "#636da6", blue = "#82aaff", green = "#c3e88d", yellow = "#ffc777", red = "#ff757f", dark3 = "#545c7e", dark5 = "#737aa2", cyan = "#86e1fc", magenta = "#c099ff" } },
    { name = "tokyo-night-day", dark = false, colors = { bg = "#e1e2e7", fg = "#3760bf", fg_dark = "#6172b0", comment = "#848cb5", blue = "#2e7de9", green = "#587539", yellow = "#8c6c3e", red = "#f52a65", dark3 = "#8990b3", dark5 = "#68709a", cyan = "#007197", magenta = "#9854f1" } },
}

return {
    setup = function()
        for _, palette in ipairs(palettes) do
            ---@type BundledTokyoNightColors
            local c = palette.colors
            local added = mix(c.green, c.bg, palette.dark and 0.20 or 0.24)
            local removed = mix(c.red, c.bg, palette.dark and 0.20 or 0.24)
            local added_emphasis = mix(c.green, c.bg, palette.dark and 0.36 or 0.30)
            local removed_emphasis = mix(c.red, c.bg, palette.dark and 0.36 or 0.30)
            -- Row backgrounds tint the variant base on dark themes and white
            -- paper on light themes; derived accents keep rows at 3:1 or better.
            ---@param color string
            ---@param dark_amount number
            ---@return string
            local function row_bg(color, dark_amount)
                if palette.dark then
                    return mix(color, c.bg, dark_amount)
                end
                return mix(color, "#ffffff", 0.08)
            end
            local user_bg = row_bg(c.blue, 0.14)
            local pending_bg = row_bg(c.dark3, 0.10)
            local success_bg = row_bg(c.green, 0.07)
            local error_bg = row_bg(c.red, 0.07)
            local muted = mix(c.comment, c.fg, 0.30)
            ---@type BundledTokyoNightTheme
            local theme = {
                colors = {
                    ["text.primary"] = c.fg,
                    ["text.secondary"] = c.fg_dark,
                    ["text.muted"] = muted,
                    accent = c.blue,
                    success = c.green,
                    warning = c.yellow,
                    error = c.red,
                    ["composer.border"] = c.dark3,
                    ["composer.prompt"] = c.blue,
                    ["composer.placeholder"] = c.dark5,
                    ["message.user"] = c.fg,
                    ["message.userBackground"] = user_bg,
                    ["message.assistant"] = c.fg,
                    ["tool.name"] = c.cyan,
                    ["tool.argument"] = c.fg_dark,
                    ["tool.running"] = c.yellow,
                    ["tool.success"] = c.green,
                    ["tool.error"] = c.red,
                    ["tool.read"] = c.blue,
                    ["tool.shell"] = c.cyan,
                    ["tool.edit"] = c.magenta,
                    ["tool.write"] = c.green,
                    ["tool.codemode"] = c.yellow,
                    ["tool.pendingBackground"] = pending_bg,
                    ["tool.successBackground"] = success_bg,
                    ["tool.errorBackground"] = error_bg,
                    ["diff.added"] = c.green,
                    ["diff.removed"] = c.red,
                    ["diff.addedBackground"] = added,
                    ["diff.removedBackground"] = removed,
                    ["diff.addedEmphasis"] = added_emphasis,
                    ["diff.removedEmphasis"] = removed_emphasis,
                    ["markdown.heading"] = c.magenta,
                    ["markdown.link"] = c.blue,
                    ["markdown.code"] = c.fg,
                    ["markdown.inlineCode"] = c.cyan,
                    ["syntax.keyword"] = c.magenta,
                    ["syntax.string"] = c.green,
                    ["syntax.comment"] = c.comment,
                    ["syntax.function"] = c.blue,
                    ["syntax.type"] = c.cyan,
                },
            }
            mote.ui.register_theme(palette.name, theme)
        end
    end,
}
