---@class BundledDefaultLightTheme
---@field colors table<string, string>

return {
    setup = function()
        ---@type BundledDefaultLightTheme
        local theme = {
            colors = {
                ["text.primary"] = "#1f2328",
                ["text.secondary"] = "#57606a",
                ["text.muted"] = "#6e7781",
                accent = "#0969da",
                success = "#1a7f37",
                warning = "#9a6700",
                error = "#cf222e",
                ["composer.border"] = "#d0d7de",
                ["composer.prompt"] = "#0969da",
                ["composer.placeholder"] = "#8c959f",
                ["message.user"] = "#1f2328",
                ["message.userBackground"] = "#e3f1ff",
                ["message.assistant"] = "#1f2328",
                ["tool.name"] = "#0a3069",
                ["tool.argument"] = "#57606a",
                ["tool.running"] = "#9a6700",
                ["tool.success"] = "#1a7f37",
                ["tool.error"] = "#cf222e",
                ["tool.read"] = "#0969da",
                ["tool.shell"] = "#bc4c00",
                ["tool.edit"] = "#8250df",
                ["tool.write"] = "#1a7f37",
                ["tool.codemode"] = "#9a6700",
                ["tool.pendingBackground"] = "#f5f7f9",
                ["tool.successBackground"] = "#ecf8f0",
                ["tool.errorBackground"] = "#fff1f3",
                ["diff.added"] = "#116329",
                ["diff.removed"] = "#82071e",
                ["diff.addedBackground"] = "#dafbe1",
                ["diff.removedBackground"] = "#ffebe9",
                ["diff.addedEmphasis"] = "#9ecdaa",
                ["diff.removedEmphasis"] = "#daa7ac",
                ["markdown.heading"] = "#9a6700",
                ["markdown.link"] = "#0969da",
                ["markdown.code"] = "#1f2328",
                ["markdown.inlineCode"] = "#8250df",
                ["syntax.keyword"] = "#0969da",
                ["syntax.string"] = "#1a7f37",
                ["syntax.comment"] = "#6e7781",
                ["syntax.function"] = "#9a6700",
                ["syntax.type"] = "#8250df",
            },
        }
        mote.ui.register_theme("default-light", theme)
    end,
}
