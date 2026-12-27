-- Views with the two ids that receive activity data, as in a plugin that
-- draws the working and queue rows from it. An idle spinner keeps its row.
local FRAMES = { "⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏" }

return { setup = function()
	mote.register_view({ id = "spinner", area = "above-composer", render = function(ctx)
		local data = ctx.data
		if not data.active then return { lines = { "" } } end
		local rest = data.step > 0 and " · step " .. data.step or ""
		return { lines = { { spans = mote.ui.truncate_spans({
			{ text = " " .. FRAMES[data.frame % #FRAMES + 1] .. " ", token = "accent" },
			{ text = data.label, token = "text.primary" },
			{ text = rest, token = "text.muted" },
		}, ctx.width, true) } } }
	end })
	mote.register_view({ id = "queue", area = "above-composer", render = function(ctx)
		local lines = {}
		for index, item in ipairs(ctx.data.pending_input or {}) do
			local label = item.number and item.number .. ". " or ""
			lines[index] = { spans = mote.ui.truncate_spans({
				{ text = " ↳ " .. label, token = "text.muted" },
				{ text = item.text, token = "text.secondary" },
			}, ctx.width, true) }
		end
		return { lines = lines }
	end })
end }
