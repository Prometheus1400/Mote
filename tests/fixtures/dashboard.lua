-- What a new session starts with, drawn from the facts the hook is given, above
-- a composer with a painted row over and under the text.
return {
	setup = function()
		mote.ui.register_composer({
			prompt = "",
			border = false,
			gap_above = 1,
			background = "message.userBackground",
			padding = { top = 1, right = 1, bottom = 1, left = 1 },
		})
		mote.ui.register_startup(function(ctx)
			-- A fact that is not known is not a string.
			local function known(value) return type(value) == "string" and value or nil end
			local model = known(ctx.model)
			local rows = {
				"Mote " .. ctx.version,
				"cwd " .. (known(ctx.cwd) or "-"),
				model and "model " .. model .. " · connection " .. ctx.provider or "model  none connected",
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
