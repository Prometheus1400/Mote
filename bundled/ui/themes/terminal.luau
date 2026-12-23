-- The terminal theme leaves foreground and backgrounds to the terminal's own
-- palette wherever possible and uses the basic ANSI colors for emphasis.
return {
    setup = function()
        mote.register_theme("terminal", {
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
                ["message.user"] = "cyan",
                ["message.userBackground"] = "default",
                ["message.assistant"] = "default",
                ["tool.name"] = "cyan",
                ["tool.argument"] = "default",
                ["tool.running"] = "yellow",
                ["tool.success"] = "green",
                ["tool.error"] = "red",
                ["tool.pendingBackground"] = "default",
                ["tool.successBackground"] = "default",
                ["tool.errorBackground"] = "default",
                ["diff.added"] = "green",
                ["diff.removed"] = "red",
                ["diff.addedBackground"] = "default",
                ["diff.removedBackground"] = "default",
                ["markdown.heading"] = "magenta",
                ["markdown.link"] = "cyan",
                ["markdown.code"] = "green",
                ["syntax.keyword"] = "magenta",
                ["syntax.string"] = "green",
                ["syntax.comment"] = "bright-black",
                ["syntax.function"] = "cyan",
                ["syntax.type"] = "yellow",
            },
        })
    end,
}
