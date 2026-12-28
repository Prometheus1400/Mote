-- A plugin that draws the working and queue rows in place of Mote's. An idle
-- spinner keeps its row, and a running one asks for its own frames.
local FRAMES = { "⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏" }

return {
	setup = function()
		mote.ui.register_view({
			id = "spinner",
			area = "above-composer",
			data = { "turn" },
			render = function(ctx)
				local data = ctx.data.turn
				if not data.active then return { lines = { "" } } end
				mote.ui.request_refresh("spinner", 100)
				local rest = data.step > 0 and " · step " .. data.step or ""
				return {
					lines = {
						{
							spans = mote.ui.truncate_spans({
								{ text = " " .. FRAMES[ctx.now_ms // 100 % #FRAMES + 1] .. " ", token = "accent" },
								{ text = data.phase, token = "text.primary" },
								{ text = rest, token = "text.muted" },
							}, ctx.width, true),
						},
					},
				}
			end,
		})
		mote.ui.register_view({
			id = "queue",
			area = "above-composer",
			data = { "queue" },
			render = function(ctx)
				local lines = {}
				for index, item in ipairs(ctx.data.queue) do
					local label = item.number and item.number .. ". " or ""
					lines[index] = {
						spans = mote.ui.truncate_spans({
							{ text = " ↳ " .. label, token = "text.muted" },
							{ text = item.text, token = "text.secondary" },
						}, ctx.width, true),
					}
				end
				return { lines = lines }
			end,
		})
		mote.ui.register_hidden_view("mote/queue")
		mote.ui.register_hidden_view("mote/retry")
	end,
}
