-- mote.examples.notice-footer: shows the latest notice in the footer for a few
-- seconds instead of the transcript. OptIn, and it uses only the public API:
--   * register_ui_notice returns false, so the notice is not drawn in the
--     transcript (it is still recorded, so /history and replay keep it);
--   * the notice hook skips replayed notices (ctx.replay), so a resumed
--     session does not show old text again;
--   * request_refresh("<status>", ms) asks for one footer redraw when the
--     notice expires. The footer is otherwise cached and not redrawn per tick;
--   * the footer reads ctx.now_ms to decide whether the notice is still live.
local make_kit = require('mote.ui.presets/kit.lua')

local SHOW_MS = 4000

return {
    setup = function()
        local kit = make_kit(mote)
        ---@type {text: string, level: string, since: integer}?
        local shown = nil

        mote.register_ui_notice(function(notice, ctx)
            if ctx.replay then return false end
            shown = { text = notice.text, level = notice.level, since = ctx.now_ms }
            mote.ui.request_refresh("<status>")
            mote.ui.request_refresh("<status>", SHOW_MS)
            return false
        end)

        mote.register_ui_status(function(ctx)
            -- One blank row while nothing is fresh, so the composer keeps its place.
            if shown == nil or ctx.now_ms - shown.since >= SHOW_MS then
                return { lines = { "" } }
            end
            local token = "text.muted"
            if shown.level == "warning" then token = "text.warning" end
            if shown.level == "error" then token = "text.error" end
            local width = kit.width(ctx.width)
            return { lines = { kit.line(kit.fit({ kit.span(shown.text, token) }, width)) } }
        end)
    end,
}
