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
	})
	mote.ui.register_messages(function(ctx)
		if ctx.role == "assistant" then return { { spans = { { text = " ", token = "message.assistant" } } } } end
		return {
			spans = { { text = "", token = "message.user" } },
			background = "message.userBackground",
			padding = { top = 1, right = 1, bottom = 1, left = 1 },
		}
	end)
	mote.ui.register_picker(function(ctx) return { title = ctx and ctx.title or "Select model" } end)

	-- What a new session starts with.
	mote.ui.register_startup(function(ctx)
		ctx = ctx or {}
		local lines = {}
		local function add(...)
			lines[#lines + 1] = { spans = mote.ui.truncate_spans({ ... }, math.max(1, ctx.width or 80), true) }
		end
		local function part(text, token, attributes) return { text = text, token = token, attributes = attributes } end
		local function dim(text) return part(text, "text.muted", { dim = true }) end
		-- A fact on one row, or nil without one.
		local function fact(value)
			local text = type(value) == "string" and mote.ui.strip_ansi(value):gsub("[%c%s]+", " "):match("^ ?(.-) ?$")
				or ""
			return text ~= "" and text or nil
		end
		add(part("Mote", "accent", { bold = true }), fact(ctx.version) and dim(" " .. fact(ctx.version)))
		add(
			dim("cwd "),
			fact(ctx.cwd) and part(fact(ctx.cwd), "text.secondary") or part("unknown", "text.secondary", { dim = true })
		)
		local command, use = "/login", " connect a model"
		if fact(ctx.model) then
			command, use = "/model", " choose model"
			local provider = fact(ctx.provider)
			add(
				dim("model "),
				part(fact(ctx.model), "text.primary"),
				dim(" · connection "),
				part(provider or "unknown", provider and "text.secondary" or "text.muted")
			)
		else
			add(part("no model connected", "text.muted"))
		end
		if mote.ui.display_width(command .. use .. "   /help commands") <= (ctx.width or 80) then
			add(
				part(command, "accent"),
				part(use .. "   ", "text.muted"),
				part("/help", "accent"),
				part(" commands", "text.muted")
			)
		else
			add(part(command, "accent"), part(use, "text.muted"))
			add(part("/help", "accent"), part(" commands", "text.muted"))
		end
		return lines
	end)

	-- Options for the other plugins.
	return {
		tools = { layout = "summary" },
		activity = { working = { call = true } },
		line = {
			lines = {
				{
					left = { "cwd", "branch", "*" },
					right = { "provider", "model", "effort", "context", "elapsed", "queued" },
				},
			},
		},
	}
end
