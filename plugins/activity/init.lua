-- mote.activity: one row above the composer. It shows what Mote is doing while
-- a turn runs, and what the turn took when it ends. Built on the session events
-- of the public API. See README.md for the options and types.lua for the types.

local VIEW = "activity"
local AGE_MS = 60000

local DEFAULTS = {
	view = true,
	separator = " · ",
	gap = 1,
	working = {
		frames = { "⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏" },
		interval_ms = 100,
		label = "working",
		suffix = "",
		bold = false,
		around = { " · ", "" },
		hint = false,
		parts = { "attempt", "elapsed", "output" },
		tokens = { icon = "accent", label = "text.primary", parts = "text.muted" },
	},
	summary = {
		prefix = "",
		parts = { "status", "input", "output", "cache", "elapsed", "age" },
		token = "text.muted",
	},
}

-- The user's options over the defaults. Lists replace, `false` turns a part off.
local function with_defaults(defaults, given)
	if type(defaults) ~= "table" or #defaults > 0 or type(given) ~= "table" then
		if given == nil then return defaults end
		return given
	end
	local out = {}
	for key, value in pairs(given) do out[key] = value end
	for key, value in pairs(defaults) do out[key] = with_defaults(value, given[key]) end
	return out
end

local function count(value)
	if value < 1000 then return string.format("%d", value) end
	local unit, scaled = "K", value / 1000
	if scaled >= 999.5 then unit, scaled = "M", value / 1000000 end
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

-- Blank columns left and right: the plugin's own option, or else that of
-- `mote.widgets`, of the look, or one column, in line with the text. Each is a
-- number for both sides or `{ left = 1, right = 0 }`.
local function margins(mote, own)
	local exported, given = mote.extensions.exports(), { own }
	local function ask(owner) given[#given + 1] = mote.extensions.get(owner, "margin")() end
	if (exported["mote.widgets"] or {}).margin then ask("mote.widgets") end
	for owner, exports in pairs(exported) do
		if owner ~= "mote.widgets" and type(exports.margin) == "function" then ask(owner) end
	end
	given[#given + 1] = { left = 1, right = 0 }
	local function side(name)
		for _, margin in ipairs(given) do
			local columns = margin
			if type(margin) == "table" then columns = margin[name] end
			if columns then return columns end
		end
	end
	return side("left"), side("right")
end

-- What `draw` returns, between those margins.
local function in_margin(mote, own, ctx, draw)
	local left, right = margins(mote, own)
	local margin = (" "):rep(left)
	local inner = {}
	for key, value in pairs(ctx) do inner[key] = value end
	inner.width = math.max(ctx.width - left - right, 1)
	local function moved(line)
		if type(line) == "string" then return line ~= "" and margin .. line or line end
		local out = {}
		for key, value in pairs(line) do out[key] = value end
		if line.spans then
			out.spans = { { text = margin }, table.unpack(line.spans) }
		else
			out.text = margin .. (line.text or "")
		end
		return out
	end
	local drawn = draw(inner)
	if type(drawn) == "string" then return moved(drawn) end
	if type(drawn) ~= "table" then return drawn end
	if drawn.spans or drawn.text then return moved(drawn) end
	if not drawn.lines then return drawn end
	local out = {}
	for key, value in pairs(drawn) do out[key] = value end
	out.lines = {}
	for index, line in ipairs(drawn.lines) do out.lines[index] = moved(line) end
	return out
end

-- The defaults with what looks export as `activity_options` over them, and the
-- user's options over that.
local function styled(mote, defaults, given)
	local out, owners = defaults, {}
	for owner, exports in pairs(mote.extensions.exports()) do
		if type(exports.activity_options) == "function" then owners[#owners + 1] = owner end
	end
	table.sort(owners)
	for _, owner in ipairs(owners) do out = with_defaults(out, mote.extensions.get(owner, "activity_options")()) end
	return with_defaults(out, given)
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
		local opts = with_defaults(DEFAULTS, given)

		-- The turn as other plugins see it, and this row's own clock readings.
		local turn, calls, began, ended, due = nil, {}, nil, nil, nil

		local function describe(now)
			local usage, text = turn.usage, {}
			if turn.status == "interrupted" then text.status = "stopped" end
			if turn.status == "failed" then text.status = "failed" end
			if turn.step > 0 then text.step = "step " .. turn.step end
			if turn.attempt > 1 then text.attempt = "attempt " .. turn.attempt end
			local retry = turn.retry
			if retry and now then
				due = due or now + retry.delay_ms
				if now < due then
					text.retry = ("%s · retrying in %ds · attempt %d of %d"):format(
						retry.reason, math.max(1, (due - now + 500) // 1000), turn.attempt, retry.max_attempts)
				end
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
					for k, v in pairs(value) do inner[k] = v end
					value = inner
				end
				out[key] = value
			end
			return out
		end

		local function changed()
			turn.running = {}
			for _, call in ipairs(calls) do turn.running[#turn.running + 1] = call.name end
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
			turn.retry = nil
			calls = {}
			for index, call in ipairs(event.calls) do calls[index] = call end
			changed()
		end)

		mote.on("step_retrying", function(event)
			if turn == nil or turn.turn ~= event.turn then return end
			turn.attempt, turn.retry, due = event.attempt, nil, nil
			if event.reason then
				turn.retry = { reason = event.reason, delay_ms = event.delay_ms, max_attempts = event.max_attempts }
			end
			changed()
		end)

		mote.on("tool_result_accepted", function(event)
			for index, call in ipairs(calls) do
				if call.id == event.outcome.id then
					table.remove(calls, index)
					return changed()
				end
			end
		end)

		mote.on("turn_ended", function(event)
			if turn == nil or turn.turn ~= event.turn then return end
			turn.status, turn.step, turn.error, turn.retry = event.status, event.steps, event.error, nil
			turn.elapsed_ms, turn.usage = event.elapsed_ms, event.usage or turn.usage
			calls = {}
			changed()
		end)

		local function join(shown, parts)
			local out = {}
			for _, part in ipairs(parts) do out[#out + 1] = shown.text[part] end
			return table.concat(out, opts.separator)
		end

		-- What another plugin says the turn does now, such as waiting for the user.
		local function label_of_others()
			local owners = {}
			for owner, exports in pairs(mote.extensions.exports()) do
				if type(exports.activity_label) == "function" then owners[#owners + 1] = owner end
			end
			table.sort(owners)
			for _, owner in ipairs(owners) do
				local label = mote.extensions.get(owner, "activity_label")()
				if label then return label end
			end
		end

		local function working(ctx, turn)
			local style = opts.working
			local frames, interval = style.frames, style.interval_ms
			if #frames < 2 then interval = 1000 end
			mote.ui.request_refresh(VIEW, interval - ctx.now_ms % interval)
			local frame = frames[ctx.now_ms // interval % math.max(#frames, 1) + 1]
			local spans = {}
			if frame then spans[1] = { text = frame .. " ", token = style.tokens.icon } end
			local label = not ctx.shown and label_of_others() or turn.text.tools or style.label
			spans[#spans + 1] = { text = label .. style.suffix, token = style.tokens.label, bold = style.bold or nil }
			local rest = join(turn, style.parts)
			if style.hint then
				local hint = (ctx.shown and "ctrl+c " or "esc ") .. style.hint
				rest = rest == "" and hint or rest .. opts.separator .. hint
			end
			if rest ~= "" then
				spans[#spans + 1] = { text = style.around[1] .. rest .. style.around[2], token = style.tokens.parts }
			end
			return { spans = spans }
		end

		-- A turn of another session, which Mote shows in place of this one. Its
		-- events do not come here.
		local function elsewhere(shown)
			return {
				turn = 0, status = "running", step = shown.step, attempt = 1, running = {},
				elapsed_ms = 0, usage = {}, text = {},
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
					if index then least = index break end
				end
				table.remove(parts, least)
				text = opts.summary.prefix .. join(turn, parts)
			end
			return { spans = { { text = text, token = opts.summary.token } } }
		end

		if opts.view then
			mote.register_view({
				id = VIEW,
				area = "above-composer",
				render = function(outer)
					opts = styled(mote, DEFAULTS, given)
					return in_margin(mote, opts.margin, outer, function(ctx)
					-- Both rows have the same place, with blank rows between the text
					-- and them. A blank one keeps the composer where it is.
					local function place(row)
						local lines = {}
						for index = 1, turn and opts.gap or 0 do lines[index] = "" end
						if type(row) == "table" and row.spans then row.spans = mote.ui.truncate_spans(row.spans, ctx.width, true) end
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
					describe(ctx.now_ms)
					local row = draw(ctx, turn)
					if style.render then row = style.render(copy(), ctx, row) end
					return place(row)
					end)
				end,
			})
		end

		-- For a look that would draw its own working row otherwise.
		mote.register_export("draws_working", function() return opts.view and opts.working and true or false end)
		mote.register_export("get", copy)
		mote.register_export("format", join)
	end,
}
