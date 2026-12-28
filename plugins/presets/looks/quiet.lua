-- quiet: routine tool calls share one row. Copy this file to make a look of
-- your own; see ../../README.md.

return function(mote)
	mote.ui.register_composer({
		prompt = "",
		cursor = "▏",
		cursor_blink = true,
		border = false,
		gap_above = 1,
		background = "message.userBackground",
		padding = { top = 1, right = 1, bottom = 1, left = 1 },
		menu_selected = "",
		menu_unselected = "",
		tokens = { menu_selected_label = "accent", menu_selected_detail = "text.secondary" },
	})
	mote.ui.register_messages(function(ctx)
		if ctx.role == "thinking" then return { { spans = { { text = " ", token = "message.thinking" } } } } end
		if ctx.role == "assistant" then return { { spans = { { text = " ", token = "message.assistant" } } } } end
		if ctx.role == "message" then return { { spans = { { text = "◇ ", token = "text.muted" } } } } end
		return {
			spans = { { text = "", token = "message.user" } },
			background = "message.userBackground",
			padding = { top = 1, right = 1, bottom = 1, left = 1 },
		}
	end)
	mote.ui.register_picker({ markers = { selected = "›" }, tokens = { selected = "accent" } })

	-- Options for the other plugins.
	return {
		tools = { layout = "summary" },
		activity = { working = { call = true } },
		dock = {
			parts = { "label", "status", "shown" },
			-- Only a state that needs a look has an icon.
			icons = { running = "", starting = "" },
			tokens = { summary = "text.muted" },
		},
		line = {
			lines = {
				{
					left = { "cwd", "branch", "*" },
					right = { "provider", "model", "effort", "thinking", "context", "elapsed", "queued" },
				},
			},
		},
	}
end
