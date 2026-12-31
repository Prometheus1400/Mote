-- mote.activity: one row above the composer. It shows what Mote is doing while
-- a turn runs, and what the turn took when it ends. Built on the session events
-- of the public API. See README.md for the options and types.lua for the types.

local restyle = require("bundled.look")

local VIEW = "activity"
local AGE_MS = 60000

local DEFAULTS = {
	view = true,
	separator = " · ",
	gap = 1,
	working = {
		-- Mote's particle mark, built from the small end and let go from it.
		frames = { "⡀ ", "⡠ ", "⡠⠛", "⡠⠛", "⠠⠛", " ⠛" },
		interval_ms = 140,
		label = "working",
		suffix = "",
		bold = false,
		around = { " · ", "" },
		hint = false,
		call = false,
		parts = { "attempt", "elapsed", "output" },
		tokens = { icon = "accent", label = "text.primary", parts = "text.muted" },
	},
	summary = {
		prefix = "",
		parts = { "status", "input", "output", "cache", "elapsed", "age" },
		token = "text.muted",
	},
}

-- What `working.call = true` stands for. The icons are those of mote.tools.
local CALL = {
	icons = {
		shell = "\u{e795}",
		read = "\u{f0219}",
		edit = "\u{f03eb}",
		write = "\u{f0752}",
		codemode = "\u{f031e}",
		other = "\u{f013}",
	},
	tokens = {
		shell = "tool.shell",
		read = "tool.read",
		edit = "tool.edit",
		write = "tool.write",
		codemode = "tool.codemode",
		other = "tool.read",
		failed = "tool.error",
	},
}

local function count(value)
	if value < 1000 then return string.format("%d", value) end
	local unit, scaled = "K", value / 1000
	if scaled >= 999.5 then
		unit, scaled = "M", value / 1000000
	end
	return (string.format(scaled < 9.95 and "%.1f" or "%.0f", scaled):gsub("%.0$", "")) .. unit
end

local function duration(ms)
	local seconds = ms // 1000
	if seconds < 60 then return seconds .. "s" end
	if seconds < 3600 then return string.format("%dm %02ds", seconds // 60, seconds % 60) end
	return string.format("%dh %02dm", seconds // 3600, seconds % 3600 // 60)
end

local function age(ms)
	local minutes = ms // 60000
	if minutes < 1 then return nil end
	if minutes < 60 then return minutes .. "m ago" end
	if minutes < 1440 then return (minutes // 60) .. "h ago" end
	return (minutes // 1440) .. "d ago"
end

-- What a narrow summary leaves out, in this order. The time stays.
local SPARE = { "cache", "input", "output", "tools", "step", "attempt", "retry", "status", "age" }

local function index_of(list, wanted)
	for index, value in ipairs(list) do
		if value == wanted then return index end
	end
end

return {
	setup = function(given)
		local opts = restyle.merge(DEFAULTS, given)

		-- The turn as other plugins see it, and this row's own clock readings.
		local turn, calls, began, ended = nil, {}, nil, nil
		-- When the call on the row was first drawn, and first drawn as done.
		local timed = {}

		-- `wait` is Mote's own countdown to the next request.
		local function describe(now, wait)
			local usage, text = turn.usage, {}
			if turn.status == "interrupted" then text.status = "stopped" end
			if turn.status == "failed" then text.status = "failed" end
			if turn.step > 0 then text.step = "step " .. turn.step end
			if turn.attempt > 1 then text.attempt = "attempt " .. turn.attempt end
			if wait then
				text.retry = ("%s · retrying in %ds · attempt %d of %d"):format(
					wait.reason,
					math.max(1, (wait.due_ms - now + 500) // 1000),
					wait.attempt,
					wait.max_attempts
				)
			end
			if #turn.running > 0 then text.tools = table.concat(turn.running, ", ") end
			if usage.input_tokens then text.input = count(usage.input_tokens) .. " in" end
			if usage.output_tokens then text.output = count(usage.output_tokens) .. " out" end
			if usage.cached_tokens and (usage.input_tokens or 0) > 0 then
				text.cache = string.format("cache %d%%", usage.cached_tokens * 100 // usage.input_tokens)
			end
			text.elapsed = duration(turn.elapsed_ms)
			if ended and now then text.age = age(now - ended) end
			turn.text = text
		end

		local function copy()
			if turn == nil then return nil end
			local out = {}
			for key, value in pairs(turn) do
				if type(value) == "table" then
					local inner = {}
					for k, v in pairs(value) do
						inner[k] = v
					end
					value = inner
				end
				out[key] = value
			end
			return out
		end

		local function changed()
			turn.running = {}
			for _, call in ipairs(calls) do
				turn.running[#turn.running + 1] = call.name
			end
			-- Calls run one at a time, in order. The last one stays until the
			-- next reply.
			local call = calls[1]
			if call then
				turn.call = {
					id = call.id,
					name = call.name,
					argument = call.argument,
					arguments = call.arguments,
					status = "running",
					waiting = #calls - 1,
				}
			end
			describe()
			if opts.view then mote.ui.request_refresh(VIEW) end
			mote.emit("activity.changed", copy())
		end

		mote.on("turn_started", function(event)
			calls, began, ended = {}, nil, nil
			turn = { turn = event.turn, status = "running", step = 0, attempt = 1, elapsed_ms = 0, usage = {} }
			changed()
		end)

		mote.on("reply_accepted", function(event)
			if turn == nil or turn.turn ~= event.turn then return end
			turn.step, turn.attempt, turn.usage = event.step, 1, event.turn_usage or turn.usage
			turn.retry, turn.call = nil, nil
			calls = {}
			for index, call in ipairs(event.calls) do
				calls[index] = call
			end
			changed()
		end)

		mote.on("step_retrying", function(event)
			if turn == nil or turn.turn ~= event.turn then return end
			turn.attempt, turn.retry = event.attempt, nil
			if event.reason then
				turn.retry = { reason = event.reason, delay_ms = event.delay_ms, max_attempts = event.max_attempts }
			end
			changed()
		end)

		mote.on("tool_result_accepted", function(event)
			for index, call in ipairs(calls) do
				if call.id == event.outcome.id then
					table.remove(calls, index)
					if turn.call and turn.call.id == call.id then
						turn.call.status = event.outcome.status == "succeeded" and "done" or "failed"
					end
					return changed()
				end
			end
		end)

		mote.on("turn_ended", function(event)
			if turn == nil or turn.turn ~= event.turn then return end
			turn.status, turn.step, turn.error, turn.retry = event.status, event.steps, event.error, nil
			turn.call = nil
			turn.elapsed_ms, turn.usage = event.elapsed_ms, event.usage or turn.usage
			calls = {}
			changed()
		end)

		local function join(shown, parts)
			local out = {}
			for _, part in ipairs(parts) do
				out[#out + 1] = shown.text[part]
			end
			return table.concat(out, opts.separator)
		end

		-- What another plugin says the turn does now, such as waiting for the user.
		local function label_of_others()
			for _, provider in ipairs(mote.extensions.providers("activity_label")) do
				local label = provider.call()
				if label then return label end
			end
		end

		-- The icon, what the call is about, its own time and how many wait.
		local function call_spans(ctx, call, room)
			local style = restyle.merge(CALL, type(opts.working.call) == "table" and opts.working.call or nil)
			if timed.id ~= call.id then timed = { id = call.id, began = ctx.now_ms } end
			if call.status ~= "running" then timed.ended = timed.ended or ctx.now_ms end
			call.elapsed_ms = (timed.ended or ctx.now_ms) - timed.began
			local known = style.icons[call.name] ~= nil
			local icon = (known and style.icons[call.name] or style.icons.other) .. " "
			local token = call.status == "failed" and style.tokens.failed
				or style.tokens[call.name]
				or style.tokens.other
			local subject = call.argument or call.arguments
			local text = subject or call.name
			if not known and subject then text = call.name .. " " .. text end
			local tail = ""
			if call.elapsed_ms >= 1000 then tail = opts.separator .. duration(call.elapsed_ms) end
			if call.waiting > 0 then tail = tail .. opts.separator .. "+" .. call.waiting end
			room = math.max(8, room - mote.ui.display_width(icon .. tail))
			return {
				{ text = icon, token = token },
				{ text = mote.ui.truncate_text(text, room, true), token = opts.working.tokens.label },
				{ text = tail, token = opts.working.tokens.parts },
			}
		end

		local function working(ctx, turn)
			local style = opts.working
			local frames, interval = style.frames, style.interval_ms
			if #frames < 2 then interval = 1000 end
			mote.ui.request_refresh(VIEW, interval - ctx.now_ms % interval)
			local frame = frames[ctx.now_ms // interval % math.max(#frames, 1) + 1]
			local spans = {}
			if frame then spans[1] = { text = frame .. " ", token = style.tokens.icon } end
			local rest = join(turn, style.parts)
			if style.hint then
				local hint = (ctx.shown and "ctrl+c " or "esc ") .. style.hint
				rest = rest == "" and hint or rest .. opts.separator .. hint
			end
			local label = not ctx.shown and label_of_others()
			if style.call and turn.call and not label then
				-- What the turn took comes first, so that a long command is what gets cut.
				if rest ~= "" then spans[#spans + 1] = { text = rest .. opts.separator, token = style.tokens.parts } end
				for _, span in ipairs(call_spans(ctx, turn.call, ctx.width - mote.ui.spans_width(spans))) do
					spans[#spans + 1] = span
				end
				return { spans = spans }
			end
			label = label or turn.text.tools or style.label
			spans[#spans + 1] = { text = label .. style.suffix, token = style.tokens.label, bold = style.bold or nil }
			if rest ~= "" then
				spans[#spans + 1] = { text = style.around[1] .. rest .. style.around[2], token = style.tokens.parts }
			end
			return { spans = spans }
		end

		-- A turn of another session, which Mote shows in place of this one. Its
		-- events do not come here.
		local function elsewhere(shown)
			return {
				turn = 0,
				status = "running",
				step = shown.step,
				attempt = 1,
				running = {},
				elapsed_ms = 0,
				usage = {},
				text = {},
			}
		end

		local function summary(ctx)
			mote.ui.request_refresh(VIEW, AGE_MS)
			local parts = { table.unpack(opts.summary.parts) }
			local text = opts.summary.prefix .. join(turn, parts)
			while #parts > 1 and utf8.len(text) > ctx.width do
				local least = 1
				for _, name in ipairs(SPARE) do
					local index = index_of(parts, name)
					if index then
						least = index
						break
					end
				end
				table.remove(parts, least)
				text = opts.summary.prefix .. join(turn, parts)
			end
			return { spans = { { text = text, token = opts.summary.token } } }
		end

		if opts.view then
			mote.ui.register_view({
				id = VIEW,
				area = "above-composer",
				when = "always",
				data = { "turn" },
				render = function(outer)
					opts = restyle.options(mote, "mote.activity", DEFAULTS, given)
					return restyle.in_margin(mote, opts.margin, outer, function(ctx)
						-- Both rows have the same place, with blank rows between the text
						-- and them. A blank one keeps the composer where it is.
						local function place(row)
							local lines = {}
							for index = 1, turn and opts.gap or 0 do
								lines[index] = ""
							end
							if type(row) == "table" and row.spans then
								row.spans = mote.ui.truncate_spans(row.spans, ctx.width, true)
							end
							lines[#lines + 1] = row or ""
							return { lines = lines }
						end
						local blank = place()
						local running = turn and turn.status == "running"
						if running then
							began = began or ctx.now_ms
							turn.elapsed_ms = ctx.now_ms - began
						end
						if ctx.shown then
							local style, there = opts.working, elsewhere(ctx.shown)
							if not (ctx.shown.active and style) then return blank end
							local row = working(ctx, there)
							if style.render then row = style.render(there, ctx, row) end
							return place(row)
						end
						if turn == nil then return blank end
						local style, draw = opts.summary, summary
						if running then
							style, draw = opts.working, working
						else
							ended = ended or ctx.now_ms
						end
						if not style then return blank end
						describe(ctx.now_ms, running and ctx.data.turn.retry)
						local row = draw(ctx, turn)
						if style.render then row = style.render(copy(), ctx, row) end
						return place(row)
					end)
				end,
			})
		end

		-- For a look that would draw its own working row otherwise.
		mote.extensions.export("draws_working", function() return opts.view and opts.working and true or false end)
		mote.extensions.export("get", copy)
		mote.extensions.export("format", join)
	end,
}
