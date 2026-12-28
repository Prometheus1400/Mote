---@class BundledDefaultDarkTheme
---@field colors table<string, string>

return {
    setup = function()
        ---@type BundledDefaultDarkTheme
        local theme = {
            colors = {
                ["text.primary"] = "#cdd6f4",
                ["text.secondary"] = "#bac2de",
                ["text.muted"] = "#9399b2",
                accent = "#cba6f7",
                success = "#a6e3a1",
                warning = "#f9e2af",
                error = "#f38ba8",
                ["composer.border"] = "#313244",
                ["composer.prompt"] = "#cba6f7",
                ["composer.placeholder"] = "#9399b2",
                ["message.user"] = "#cdd6f4",
                ["message.userBackground"] = "#181825",
                ["message.assistant"] = "#cdd6f4",
                ["tool.name"] = "#9399b2",
                ["tool.argument"] = "#9399b2",
                ["tool.running"] = "#9399b2",
                ["tool.success"] = "#9399b2",
                ["tool.error"] = "#f38ba8",
                ["tool.read"] = "#89b4fa",
                ["tool.shell"] = "#fab387",
                ["tool.edit"] = "#cba6f7",
                ["tool.write"] = "#a6e3a1",
                ["tool.codemode"] = "#f9e2af",
                ["tool.pendingBackground"] = "#1e1e2e",
                ["tool.successBackground"] = "#1e1e2e",
                ["tool.errorBackground"] = "#1e1e2e",
                ["diff.added"] = "#a6e3a1",
                ["diff.removed"] = "#f38ba8",
                ["diff.addedBackground"] = "#20302a",
                ["diff.removedBackground"] = "#33212a",
                ["diff.addedEmphasis"] = "#425d48",
                ["diff.removedEmphasis"] = "#633c4a",
                ["markdown.heading"] = "#cba6f7",
                ["markdown.link"] = "#89b4fa",
                ["markdown.code"] = "#cdd6f4",
                ["markdown.inlineCode"] = "#fab387",
                ["syntax.keyword"] = "#cba6f7",
                ["syntax.string"] = "#a6e3a1",
                ["syntax.comment"] = "#6c7086",
                ["syntax.function"] = "#89b4fa",
                ["syntax.type"] = "#f9e2af",
            },
        }
        mote.ui.register_theme("default-dark", theme)
    end,
}
