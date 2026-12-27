-- The running agents above the composer, one row each:
--
--   Agents
--   │ ⠋ reviewer · Check the session diff · 41k · 1m 12s · read src/store.rs
--   ╰ +2 more

local text = require("./text.lua")

-- What each row always leaves for the latest activity, in cells.
local ACTIVITY_ROOM = 12
-- What a narrow row leaves out, in this order. The end of the title goes next,
-- and the time stays, since it shows that a run is stuck.
local SPARE = { "calls", "tokens", "model", "name", "id" }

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

---@param mote Mote
---@param style fun(): table `opts.widget`, with what the look wants
---@param live fun(): table[] the running agents, as `render` gets them
return function(mote, style, live)
	local VIEW = "agents"
	local opts, tokens, words, separator
	local width_of = mote.ui.display_width

	local function row(run, frame, width)
		local calm = run.status ~= "stopping"
		local now = run.open and { text = words.open, token = tokens.open }
			or run.status == "running" and { text = run.activity or words.thinking, token = tokens.activity }
			or { text = words[run.status], token = calm and tokens.activity or tokens.stopping }
		local parts = {
			id = { text = run.id, token = tokens.facts },
			-- The bundled agent goes without saying.
			name = run.agent ~= "general" and { text = run.agent, token = run.color or tokens.name, bold = true } or nil,
			model = run.model and { text = run.model, token = tokens.facts } or nil,
			title = { text = run.title, token = tokens.title },
			calls = run.calls > 0 and { text = run.calls == 1 and "1 call" or run.calls .. " calls", token = tokens.facts } or nil,
			tokens = run.tokens and { text = text.count(run.tokens), token = tokens.facts } or nil,
			time = { text = text.duration(run.seconds), token = tokens.facts },
			activity = now,
		}
		local mark = frame ~= "" and frame .. " " or ""
		local room = width - width_of(mark)
		local function over()
			local cells = 0
			for index, name in ipairs(opts.parts) do
				local part = parts[name]
				if part then
					cells = cells + (name == "activity" and ACTIVITY_ROOM or width_of(part.text))
					if index > 1 then cells = cells + width_of(separator) end
				end
			end
			return cells - room
		end
		for _, name in ipairs(SPARE) do
			if over() > 0 then parts[name] = nil end
		end
		if over() > 0 then
			parts.title.text = mote.ui.truncate_text(parts.title.text, math.max(width_of(parts.title.text) - over(), 1))
		end
		local spans = { { text = mark, token = calm and tokens.mark or tokens.stopping } }
		for _, name in ipairs(opts.parts) do
			if parts[name] then
				if #spans > 1 then spans[#spans + 1] = { text = separator, token = tokens.rail } end
				spans[#spans + 1] = parts[name]
			end
		end
		return mote.ui.truncate_spans(spans, width)
	end

	mote.register_view({
		id = VIEW,
		area = "above-composer",
		render = function(outer)
			opts = style()
			tokens, words, separator = opts.tokens, opts.words, opts.separator
			return in_margin(mote, opts.margin, outer, function(ctx)
			local runs = live()
			if #runs == 0 then return nil end
			local frames, interval = opts.frames, opts.interval_ms
			local wait = #frames > 1 and interval or 1000
			mote.ui.request_refresh(VIEW, wait - ctx.now_ms % wait)
			local frame = frames[ctx.now_ms // interval % math.max(#frames, 1) + 1] or ""
			local room = ctx.height > 0 and ctx.height or math.huge
			local heading = opts.heading ~= "" and room > 1
			local shown, below = math.min(#runs, opts.max_rows), room - (heading and 1 or 0)
			if shown + (shown < #runs and 1 or 0) > below then shown = math.max(below - 1, 0) end
			local lines = {}
			if heading then lines[1] = { spans = { { text = opts.heading, token = tokens.heading } } } end
			for index = 1, shown do
				local rail = index == #runs and opts.rail.last or opts.rail.row
				local spans = { { text = rail, token = tokens.rail } }
				for _, span in ipairs(row(runs[index], frame, ctx.width - width_of(rail))) do spans[#spans + 1] = span end
				lines[#lines + 1] = { spans = spans }
			end
			if shown < #runs then
				lines[#lines + 1] = { spans = {
					{ text = opts.rail.last, token = tokens.rail }, { text = words.more:format(#runs - shown), token = tokens.facts },
				} }
			end
			local out = { lines = lines }
			if opts.render then out = opts.render(runs, ctx, out) end
			return out
			end)
		end,
	})

	return function() mote.ui.request_refresh(VIEW) end
end
