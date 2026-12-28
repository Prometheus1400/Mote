-- What a new session starts with, drawn from the facts the hook is given, above
-- a composer with a painted row over and under the text.
return {
	setup = function()
		mote.ui.register_composer({
			prompt = "",
			cursor = "▏",
			border = false,
			gap_above = 1,
			background = "message.userBackground",
			padding = { top = 1, right = 1, bottom = 1, left = 1 },
		})
		mote.ui.register_startup(function(ctx)
			local rows = {
				"Mote " .. ctx.version,
				"cwd " .. ctx.cwd,
				"model " .. ctx.model .. " · connection " .. ctx.provider,
			}
			if ctx.width >= 36 then
				rows[#rows + 1] = "/model choose model   /help commands"
			else
				rows[#rows + 1] = "/model choose model"
				rows[#rows + 1] = "/help commands"
			end
			for index, row in ipairs(rows) do
				rows[index] =
					{ spans = mote.ui.truncate_spans({ { text = row, token = "text.primary" } }, ctx.width, true) }
			end
			return rows
		end)
	end,
}
