-- Catppuccin palettes adapted for Mote semantic theme tokens.
-- Source: https://github.com/catppuccin/palette at 07d02aa110ef9eb7e7427afca5c73ba9cf7f8ebd
-- Palette source: palette.json (Latte, Frappé, Macchiato, Mocha).
-- License and modifications: third_party/themes/catppuccin/.
local function mix(fg, bg, amount)
    local function channel(a, b)
        local x = tonumber(fg:sub(a, b), 16)
        local y = tonumber(bg:sub(a, b), 16)
        return math.floor(x * amount + y * (1 - amount) + 0.5)
    end
    return string.format("#%02x%02x%02x", channel(2, 3), channel(4, 5), channel(6, 7))
end


local palettes = {
    { name = "catppuccin-latte", dark = false, colors = { base = "#eff1f5", mantle = "#e6e9ef", text = "#4c4f69", subtext1 = "#5c5f77", subtext0 = "#6c6f85", overlay0 = "#9ca0b0", overlay1 = "#8c8fa1", mauve = "#8839ef", red = "#d20f39", peach = "#fe640b", yellow = "#df8e1d", green = "#40a02b", teal = "#179299", blue = "#1e66f5", lavender = "#7287fd" } },
    { name = "catppuccin-frappe", dark = true, colors = { base = "#303446", mantle = "#292c3c", text = "#c6d0f5", subtext1 = "#b5bfe2", subtext0 = "#a5adce", overlay0 = "#737994", overlay1 = "#838ba7", mauve = "#ca9ee6", red = "#e78284", peach = "#ef9f76", yellow = "#e5c890", green = "#a6d189", teal = "#81c8be", blue = "#8caaee", lavender = "#babbf1" } },
    { name = "catppuccin-macchiato", dark = true, colors = { base = "#24273a", mantle = "#1e2030", text = "#cad3f5", subtext1 = "#b8c0e0", subtext0 = "#a5adcb", overlay0 = "#6e738d", overlay1 = "#8087a2", mauve = "#c6a0f6", red = "#ed8796", peach = "#f5a97f", yellow = "#eed49f", green = "#a6da95", teal = "#8bd5ca", blue = "#8aadf4", lavender = "#b7bdf8" } },
    { name = "catppuccin-mocha", dark = true, colors = { base = "#1e1e2e", mantle = "#181825", text = "#cdd6f4", subtext1 = "#bac2de", subtext0 = "#a6adc8", overlay0 = "#6c7086", overlay1 = "#7f849c", mauve = "#cba6f7", red = "#f38ba8", peach = "#fab387", yellow = "#f9e2af", green = "#a6e3a1", teal = "#94e2d5", blue = "#89b4fa", lavender = "#b4befe" } },
}

return {
    setup = function()
        for _, palette in ipairs(palettes) do
            local c = palette.colors
            local added = mix(c.green, c.base, palette.dark and 0.20 or 0.24)
            local removed = mix(c.red, c.base, palette.dark and 0.20 or 0.24)
            -- Row backgrounds tint the variant base on dark themes and white
            -- paper on light themes; derived accents keep rows at 3:1 or better.
            local function row_bg(color, dark_amount)
                if palette.dark then
                    return mix(color, c.base, dark_amount)
                end
                return mix(color, "#ffffff", 0.08)
            end
            local pending_bg = row_bg(c.overlay0, 0.12)
            local success_bg = row_bg(c.green, 0.16)
            local error_bg = row_bg(c.red, 0.14)
            local running = palette.dark and c.yellow or mix(c.yellow, c.text, 0.30)
            mote.register_theme(palette.name, {
                colors = {
                    ["text.primary"] = c.text,
                    ["text.secondary"] = c.subtext1,
                    ["text.muted"] = c.subtext0,
                    accent = c.blue,
                    success = c.green,
                    warning = c.yellow,
                    error = c.red,
                    ["composer.border"] = c.overlay0,
                    ["composer.prompt"] = c.blue,
                    ["composer.placeholder"] = c.overlay1,
                    ["message.user"] = c.mauve,
                    ["message.userBackground"] = c.mantle,
                    ["message.assistant"] = c.text,
                    ["tool.name"] = c.teal,
                    ["tool.argument"] = c.subtext1,
                    ["tool.running"] = running,
                    ["tool.success"] = c.green,
                    ["tool.error"] = c.red,
                    ["tool.pendingBackground"] = pending_bg,
                    ["tool.successBackground"] = success_bg,
                    ["tool.errorBackground"] = error_bg,
                    ["diff.added"] = c.green,
                    ["diff.removed"] = c.red,
                    ["diff.addedBackground"] = added,
                    ["diff.removedBackground"] = removed,
                    ["markdown.heading"] = c.mauve,
                    ["markdown.link"] = c.blue,
                    ["markdown.code"] = c.green,
                    ["syntax.keyword"] = c.mauve,
                    ["syntax.string"] = c.green,
                    ["syntax.comment"] = c.overlay0,
                    ["syntax.function"] = c.blue,
                    ["syntax.type"] = c.teal,
                },
            })
        end
    end,
}
