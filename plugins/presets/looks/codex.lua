-- codex: after the Codex CLI. Copy this file to make a look of your own; see
-- ../../README.md. Marks and wording come from codex-rs/tui (exec_cell,
-- diff_render, history_cell, status_indicator_widget, selection_popup_common), the rest is Mote's.

-- `gpt-5 medium`
local function model(_, ctx)
	local parts = {}
	for _, part in ipairs({ ctx.model or "", ctx.effort_effective or ctx.effort or "" }) do
		if type(part) == "string" and part ~= "" then parts[#parts + 1] = part end
	end
	return table.concat(parts, " ")
end

-- `75% context left`. Without a share to show, what `mote.line` says stays, such
-- as `context compacted`.
local function context(default, ctx)
	local window, used = tonumber(ctx.context_window), tonumber(ctx.context_used)
	if not window or not used or window <= 0 then
		-- A new session has nothing to say.
		local known = (used and used > 0) or type(ctx.context_unknown) == "string"
		return known and default or nil
	end
	local left = (window - used) / window * 100
	local shown = ("%d%% context left"):format(math.max(0, math.min(100, math.floor(left + 0.5))))
	-- Where `mote.line` says it too.
	if used * 100 // window >= 90 then shown = shown .. " · /compact" end
	return shown
end

return function(mote)
	mote.ui.register_composer({
		prompt = "›",
		border = false,
		gap_above = 1,
		background = "message.userBackground",
		padding = { top = 1, right = 1, bottom = 1, left = 0 },
		menu_rows = 8,
		menu_below = true,
		menu_selected = " ",
		tokens = { menu_selected_label = "accent", menu_selected_detail = "accent" },
	})
	mote.ui.register_picker({
		markers = { selected = "›" },
		tokens = { title = "text.primary", selected = "accent" },
	})
	mote.ui.register_messages(function(ctx)
		if ctx.role == "thinking" then
			return {
				{ spans = { { text = "• Thinking", token = "message.thinking", attributes = { italic = true } } } },
				{ spans = { { text = "  ", token = "message.thinking" } } },
			}
		end
		if ctx.role == "assistant" then return { { spans = { { text = "• ", token = "text.muted" } } } } end
		if ctx.role == "message" then return { { spans = { { text = "• ", token = "text.muted" } } } } end
		return {
			spans = { { text = "› ", token = "message.user", attributes = { bold = true, dim = true } } },
			background = "message.userBackground",
			padding = { top = 1, right = 1, bottom = 1, left = 0 },
		}
	end)

	-- Options for the other plugins.
	return {
		-- `[Pasted Content 1234 chars]`, `[Image #1]`
		paste = {
			label = "Pasted Content",
			format = "[{label} {detail}]",
			render = function(paste, chip)
				chip.detail = paste.chars .. " chars"
				return chip
			end,
		},
		image = { name = false },
		margin = { left = 1 },
		tools = {
			layout = "blocks",
			notices = {
				info = { mark = "• ", token = "text.muted", text = "text.primary" },
				warning = { mark = "⚠ ", token = "warning", text = "warning" },
				error = { mark = "■ ", token = "error", text = "text.primary" },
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
		dashboard = {
			rows = { "logo", "title", "", "model", "cwd", "*" },
			logo = {},
			logo_beside = false,
			mark = ">_ ",
			version = " (v%s)",
			labels = { model = "model:", cwd = "directory:" },
			gap = 1,
			frame = {},
			items = {
				model = {
					render = function(default, ctx)
						local use = (ctx.model or "") == "" and { "/login", " to connect" }
							or { "/model", " to change" }
						default.spans[#default.spans + 1] = { text = "   " .. use[1], token = "accent" }
						default.spans[#default.spans + 1] = { text = use[2], token = "text.muted" }
						return default
					end,
				},
			},
			tokens = { mark = "text.muted", title = "text.primary", value = "text.primary" },
		},
		dock = {
			heading = "Background tasks",
			marker = "› ",
			icons = { running = "•" },
			border = { "┌", "─", "┐", "│", "└", "┘" },
			tokens = {
				heading = "text.primary",
				selected = "accent",
				title = "text.primary",
				icons = { running = "text.muted" },
			},
		},
		ask = {
			widget = {
				mark = "• ",
				marker = "› ",
				preview = { border = { "┌", "─", "┐", "│", "└", "┘" } },
				words = { waiting = "Waiting for you" },
				tokens = { mark = "text.muted", marker = "accent" },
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
			tokens = { marker = "accent", selected = "text.primary" },
		},
		line = {
			lines = { { left = { "model", "thinking", "cwd", "context", "*" } } },
			items = { model = { token = "text.primary", render = model }, context = { render = context } },
		},
	}
end
