-- claude-code: after Claude Code. Copy this file to make a look of your own;
-- see ../../README.md. Its source is not available, so the marks and wording
-- are not checked against it.

local SPINNER = { "✻", "✽", "✶", "✳", "✢" }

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
		prompt = ">",
		border = true,
		border_glyph = "─",
		padding = { top = 0, right = 1, bottom = 0, left = 0 },
		menu_below = true,
		menu_selected = " ",
		tokens = { menu_selected_label = "accent", menu_selected_detail = "accent" },
	})
	mote.ui.register_picker({
		markers = { selected = "❯" },
		tokens = { title = "text.primary", selected = "accent" },
	})
	mote.ui.register_messages(function(ctx)
		if ctx.role == "thinking" then
			return {
				{ spans = { { text = "⏺ Thinking", token = "message.thinking", attributes = { italic = true } } } },
				{ spans = { { text = "  ⎿  ", token = "message.thinking" } } },
			}
		end
		if ctx.role == "assistant" then return { { spans = { { text = "⏺ ", token = "text.primary" } } } } end
		if ctx.role == "message" then return { { spans = { { text = "⏺ ", token = "text.primary" } } } } end
		return {
			spans = { { text = "> ", token = "message.user", attributes = { bold = true } } },
			background = "message.userBackground",
			padding = { top = 0, right = 1, bottom = 0, left = 0 },
		}
	end)

	-- Options for the other plugins.
	return {
		-- `[Pasted text #1 +312 lines]`, `[Image #1]`
		paste = { format = "[{label} #{n} +{detail}]" },
		image = { name = false },
		margin = { left = 1 },
		tools = {
			layout = "blocks",
			blocks = {
				header = "name",
				mark = "⏺ ",
				names = { shell = "Bash", read = "Read", edit = "Update", write = "Write", codemode = "Code" },
				mcp = "%s - %s (MCP)",
				explored = false,
				result = {
					first = "  ⎿  ",
					rest = "     ",
					child = "     ↳ ",
					rows = 3,
					tail = false,
					diff_rows = 6,
					status = true,
					hint = " (ctrl+o to expand)",
				},
				tokens = {
					mark = { running = "tool.running", success = "tool.success", failed = "tool.error" },
					command = "tool.argument",
					failed_output = "text.secondary",
				},
			},
			notices = {
				info = { mark = "  ⎿  ", token = "text.muted", text = "text.muted" },
				warning = { mark = "  ⎿  ", token = "text.muted", text = "warning" },
				error = { mark = "  ⎿  ", token = "text.muted", text = "error" },
				rest = "       ",
			},
		},
		activity = {
			working = {
				frames = SPINNER,
				interval_ms = 100,
				label = "Working",
				suffix = "…",
				around = { " (", ")" },
				hint = "to interrupt",
			},
			summary = { prefix = "✻ Worked for ", parts = { "elapsed", "status", "input", "output", "cache", "age" } },
		},
		subagents = {
			widget = {
				frames = SPINNER,
				rail = { row = "  ├─ ", last = "  └─ " },
				tokens = { heading = "text.primary" },
			},
			dock = { icon = SPINNER },
		},
		dashboard = {
			rows = { "logo", "title", "", "hints", "", "cwd", "branch", "model", "*" },
			logo = {},
			logo_beside = false,
			mark = "✻ ",
			title = "Welcome to Mote",
			version = false,
			labels = { cwd = "cwd:", branch = "branch:", model = "model:" },
			gap = 1,
			frame = {},
			tokens = { title = "text.primary", frame = "accent", command = "text.secondary" },
		},
		dock = {
			marker = "❯ ",
			heading = "Background tasks",
			icons = { running = SPINNER },
			rail = { row = "├─ ", last = "└─ " },
			tokens = {
				heading = "text.primary",
				selected = "accent",
				title = "text.primary",
				icons = { running = "accent" },
			},
		},
		ask = {
			widget = {
				frame = { top = "─", bottom = "─", background = false },
				mark = "⏺ ",
				marker = "❯ ",
				icons = { checked = "☒", unchecked = "☐" },
				preview = { border = { "┌", "─", "┐", "│", "└", "┘" } },
				words = { waiting = "Waiting for you" },
				tokens = { mark = "text.primary", marker = "accent" },
			},
		},
		todo = {
			widget = {
				heading = "",
				rail = { row = "  ", last = "  " },
				icons = { done = "☒", active = "☐", open = "☐" },
				tokens = { done_icon = "text.muted", active_icon = "text.primary" },
			},
		},
		queue = {
			header = false,
			marker = "❯ ",
			indent = "  ⎿ ",
			words = { steering = "Next: ", follow_up = "Queued: " },
			tokens = { marker = "accent", selected = "text.primary" },
		},
		line = {
			lines = { { left = { "model", "thinking", "cwd", "context", "*" } } },
			items = {
				model = { token = "text.muted", render = model },
				cwd = { token = "text.muted" },
				context = { render = context },
			},
		},
	}
end
