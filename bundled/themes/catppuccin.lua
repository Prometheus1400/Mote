-- Catppuccin palettes adapted for Mote semantic theme tokens.
-- Source: https://github.com/catppuccin/palette at 07d02aa110ef9eb7e7427afca5c73ba9cf7f8ebd
-- Palette source: palette.json (Latte, Frappé, Macchiato, Mocha).
-- License and modifications: third_party/themes/catppuccin/.

---@class BundledCatppuccinColors
---@field base string
---@field mantle string
---@field surface0 string
---@field surface2 string
---@field text string
---@field subtext1 string
---@field subtext0 string
---@field overlay0 string
---@field overlay1 string
---@field mauve string
---@field red string
---@field peach string
---@field yellow string
---@field green string
---@field teal string
---@field blue string
---@field lavender string

---@class BundledCatppuccinPalette
---@field name string
---@field dark boolean
---@field colors BundledCatppuccinColors

---@class BundledCatppuccinTheme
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


---@type BundledCatppuccinPalette[]
local palettes = {
    { name = "catppuccin-latte", dark = false, colors = { base = "#eff1f5", mantle = "#e6e9ef", surface0 = "#ccd0da", surface2 = "#acb0be", text = "#4c4f69", subtext1 = "#5c5f77", subtext0 = "#6c6f85", overlay0 = "#9ca0b0", overlay1 = "#8c8fa1", mauve = "#8839ef", red = "#d20f39", peach = "#fe640b", yellow = "#df8e1d", green = "#40a02b", teal = "#179299", blue = "#1e66f5", lavender = "#7287fd" } },
    { name = "catppuccin-frappe", dark = true, colors = { base = "#303446", mantle = "#292c3c", surface0 = "#414559", surface2 = "#626880", text = "#c6d0f5", subtext1 = "#b5bfe2", subtext0 = "#a5adce", overlay0 = "#737994", overlay1 = "#838ba7", mauve = "#ca9ee6", red = "#e78284", peach = "#ef9f76", yellow = "#e5c890", green = "#a6d189", teal = "#81c8be", blue = "#8caaee", lavender = "#babbf1" } },
    { name = "catppuccin-macchiato", dark = true, colors = { base = "#24273a", mantle = "#1e2030", surface0 = "#363a4f", surface2 = "#5b6078", text = "#cad3f5", subtext1 = "#b8c0e0", subtext0 = "#a5adcb", overlay0 = "#6e738d", overlay1 = "#8087a2", mauve = "#c6a0f6", red = "#ed8796", peach = "#f5a97f", yellow = "#eed49f", green = "#a6da95", teal = "#8bd5ca", blue = "#8aadf4", lavender = "#b7bdf8" } },
    { name = "catppuccin-mocha", dark = true, colors = { base = "#1e1e2e", mantle = "#181825", surface0 = "#313244", surface2 = "#585b70", text = "#cdd6f4", subtext1 = "#bac2de", subtext0 = "#a6adc8", overlay0 = "#6c7086", overlay1 = "#7f849c", mauve = "#cba6f7", red = "#f38ba8", peach = "#fab387", yellow = "#f9e2af", green = "#a6e3a1", teal = "#94e2d5", blue = "#89b4fa", lavender = "#b4befe" } },
}

return {
    setup = function()
        for _, palette in ipairs(palettes) do
            ---@type BundledCatppuccinColors
            local c = palette.colors
            local added = mix(c.green, c.mantle, 0.20)
            local removed = mix(c.red, c.mantle, 0.20)
            local added_emphasis = mix(c.green, c.mantle, 0.35)
            local removed_emphasis = mix(c.red, c.mantle, 0.35)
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
            local pending_bg = palette.dark and c.surface0 or row_bg(c.overlay0, 0.12)
            local success_bg = row_bg(c.green, 0.16)
            local error_bg = row_bg(c.red, 0.16)
            local running = palette.dark and c.yellow or mix(c.yellow, c.text, 0.30)
            ---@type BundledCatppuccinTheme
            local theme = {
                colors = {
                    ["text.primary"] = c.text,
                    ["text.secondary"] = c.subtext1,
                    ["text.muted"] = c.subtext0,
                    accent = c.mauve,
                    success = c.green,
                    warning = c.yellow,
                    error = c.red,
                    ["composer.border"] = c.surface2,
                    ["composer.prompt"] = c.mauve,
                    ["composer.placeholder"] = c.overlay1,
                    ["message.user"] = c.text,
                    ["message.userBackground"] = c.mantle,
                    ["message.assistant"] = c.text,
                    ["tool.name"] = c.teal,
                    ["tool.argument"] = c.subtext1,
                    ["tool.running"] = running,
                    ["tool.success"] = c.green,
                    ["tool.error"] = c.red,
                    ["tool.read"] = c.lavender,
                    ["tool.shell"] = c.peach,
                    ["tool.edit"] = c.mauve,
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
                    ["markdown.heading"] = c.mauve,
                    ["markdown.link"] = c.blue,
                    ["markdown.code"] = c.text,
                    ["markdown.inlineCode"] = c.peach,
                    ["syntax.keyword"] = c.mauve,
                    ["syntax.string"] = c.green,
                    ["syntax.comment"] = c.overlay0,
                    ["syntax.function"] = c.blue,
                    ["syntax.type"] = c.yellow,
                },
            }
            mote.ui.register_theme(palette.name, theme)
        end
    end,
}
