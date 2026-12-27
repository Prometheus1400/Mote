-- mote.examples.notice-footer: shows the latest notice in the footer for a few
-- seconds instead of the transcript. It uses only the public API:
--   * register_ui_notice returns false, so the notice is not drawn in the
--     transcript (it is still recorded, so /history and replay keep it);
--   * the notice hook skips replayed notices (ctx.replay), so a resumed
--     session does not show old text again;
--   * request_refresh("<status>", ms) asks for one footer redraw when the
--     notice expires. The footer is otherwise cached and not redrawn per tick;
--   * the footer reads ctx.now_ms to decide whether the notice is still live;
--   * `line_items` offers the same text to mote.line, which draws the footer
--     when it is listed later.
local SHOW_MS = 4000

return {
    setup = function()
        ---@type {text: string, level: string, since: integer}?
        local shown = nil

        mote.register_ui_notice(function(notice, ctx)
            if ctx.replay then return false end
            shown = { text = notice.text, level = notice.level, since = ctx.now_ms }
            mote.ui.request_refresh("<status>")
            mote.ui.request_refresh("<status>", SHOW_MS)
            return false
        end)

        -- The fresh notice as { text, token }, or nil.
        local function fresh(ctx)
            if shown == nil or ctx.now_ms - shown.since >= SHOW_MS then return nil end
            local tokens = { warning = "text.warning", error = "text.error" }
            return { id = "notice", text = (shown.text:gsub("%s+", " ")), token = tokens[shown.level] or "text.muted" }
        end

        mote.register_export("line_items", function(ctx) return { fresh(ctx) } end)
        mote.register_ui_status(function(ctx)
            local item = fresh(ctx)
            -- One blank row while nothing is fresh, so the composer keeps its place.
            if not item then return { lines = { "" } } end
            return { lines = { { spans = { { text = item.text, token = item.token } } } } }
        end)
    end,
}
