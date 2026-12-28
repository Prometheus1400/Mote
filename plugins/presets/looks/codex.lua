-- codex: after the Codex CLI. Copy this file to make a look of your own; see
-- ../../README.md. Marks and wording come from codex-rs/tui (exec_cell,
-- diff_render, history_cell, status_indicator_widget), the rest is Mote's.

-- `gpt-5 medium`
local function model(_, ctx)
	local parts = {}
	for _, part in ipairs({ ctx.model or "", ctx.effort_effective or ctx.effort or "" }) do
		if type(part) == "string" and part ~= "" then parts[#parts + 1] = part end
	end
	return table.concat(parts, " ")
end

-- `75% context left`
local function context(_, ctx)
	local window, used = tonumber(ctx.context_window), tonumber(ctx.context_used)
	if not window or not used or window <= 0 then return nil end
	local left = (window - used) / window * 100
	return ("%d%% context left"):format(math.max(0, math.min(100, math.floor(left + 0.5))))
end

return function(mote)
	mote.ui.register_composer({
		prompt = "›",
		cursor = "▏",
		cursor_blink = true,
		border = false,
		gap_above = 1,
		background = "message.userBackground",
		padding = { top = 1, right = 1, bottom = 1, left = 1 },
	})
	mote.ui.register_messages(function(ctx)
		if ctx.role == "assistant" then return { { spans = { { text = "• ", token = "text.muted" } } } } end
		return {
			spans = { { text = "› ", token = "message.user", attributes = { bold = true } } },
			background = "message.userBackground",
			padding = { top = 1, right = 1, bottom = 1, left = 1 },
		}
	end)

	-- Options for the other plugins.
	return {
		margin = 0,
		tools = {
			layout = "blocks",
			notices = {
				info = { mark = "• ", token = "text.muted", text = "text.primary" },
				error = { mark = "■ ", token = "text.error", text = "text.primary" },
				rest = "  ",
			},
		},
		activity = {
			separator = " • ",
			working = {
				frames = { "•" },
				label = "Working",
				bold = true,
				around = { " (", ")" },
				hint = "to interrupt",
				parts = { "attempt", "elapsed" },
				tokens = { icon = "text.muted" },
			},
			summary = { prefix = "─ Worked for ", parts = { "elapsed", "status", "input", "output", "cache", "age" } },
		},
		subagents = {
			widget = {
				frames = { "•" },
				rail = { row = "  ", last = "  " },
				tokens = { heading = "text.primary", mark = "text.muted", open = "text.primary" },
			},
		},
		dock = { tokens = { selected = "text.primary", title = "text.primary" } },
		ask = {
			widget = {
				mark = "• ",
				marker = "› ",
				preview = { border = { "┌", "─", "┐", "│", "└", "┘" } },
				words = { waiting = "Waiting for you" },
				tokens = { mark = "text.muted" },
			},
		},
		todo = {
			widget = {
				rail = { row = "  ", last = "  " },
				icons = { done = "✔", active = "□", open = "□" },
				tokens = { heading = "text.primary", done_icon = "text.muted", active = "accent", open = "text.muted" },
			},
		},
		queue = {
			header = false,
			marker = "› ",
			words = { steering = "↳ next · ", follow_up = "↳ " },
			tokens = { marker = "text.primary", selected = "text.primary" },
		},
		line = {
			lines = { { left = { "model", "cwd", "context", "*" } } },
			items = { model = { token = "text.primary", render = model }, context = { render = context } },
		},
	}
end
