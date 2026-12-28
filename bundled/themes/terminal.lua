-- The terminal theme leaves foreground and backgrounds to the terminal's own
-- palette wherever possible and uses the basic ANSI colors for emphasis.
---@class BundledTerminalTheme
---@field colors table<string, string>

return {
    setup = function()
        ---@type BundledTerminalTheme
        local theme = {
            colors = {
                ["text.primary"] = "default",
                ["text.secondary"] = "default",
                ["text.muted"] = "bright-black",
                accent = "cyan",
                success = "green",
                warning = "yellow",
                error = "red",
                ["composer.border"] = "bright-black",
                ["composer.prompt"] = "cyan",
                ["composer.placeholder"] = "bright-black",
                ["message.user"] = "default",
                ["message.userBackground"] = "default",
                ["message.assistant"] = "default",
                ["tool.name"] = "cyan",
                ["tool.argument"] = "default",
                ["tool.running"] = "yellow",
                ["tool.success"] = "green",
                ["tool.error"] = "red",
                ["tool.read"] = "cyan",
                ["tool.shell"] = "blue",
                ["tool.edit"] = "magenta",
                ["tool.write"] = "green",
                ["tool.codemode"] = "yellow",
                ["tool.pendingBackground"] = "default",
                ["tool.successBackground"] = "default",
                ["tool.errorBackground"] = "default",
                ["diff.added"] = "green",
                ["diff.removed"] = "red",
                ["diff.addedBackground"] = "default",
                ["diff.removedBackground"] = "default",
                ["diff.addedEmphasis"] = "default",
                ["diff.removedEmphasis"] = "default",
                ["markdown.heading"] = "magenta",
                ["markdown.link"] = "cyan",
                ["markdown.code"] = "default",
                ["markdown.inlineCode"] = "green",
                ["syntax.keyword"] = "magenta",
                ["syntax.string"] = "green",
                ["syntax.comment"] = "bright-black",
                ["syntax.function"] = "cyan",
                ["syntax.type"] = "yellow",
            },
        }
        mote.ui.register_theme("terminal", theme)
    end,
}
