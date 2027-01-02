-- The running agents above the composer, one row each:
--
--   Agents
--   │ ⠋ reviewer · gpt-6-luna/high · Check the session diff · 41k · 1m 12s · read src/store/mod.rs
--   ╰ +2 more

local restyle = require("bundled.look")
local text = require("./text.lua")

-- What each row always leaves for the latest activity, in cells.
local ACTIVITY_ROOM = 12
-- What a narrow row leaves out, in this order. The end of the title goes next,
-- and the time stays, since it shows that a run is stuck.
local SPARE = { "calls", "effort", "model", "tokens", "name", "id" }

---@param mote Mote
---@param style fun(): table|false `opts.widget`, with what the look wants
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
			name = run.agent ~= "general" and { text = run.agent, token = run.color or tokens.name, bold = true }
				or nil,
			model = run.model and { text = text.model(run.model, run.effort), token = tokens.model } or nil,
			title = { text = run.title, token = tokens.title },
			calls = run.calls > 0
					and { text = run.calls == 1 and "1 call" or run.calls .. " calls", token = tokens.facts }
				or nil,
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
			if over() > 0 then
				if name == "effort" then
					if parts.model then parts.model.text = run.model end
				else
					parts[name] = nil
				end
			end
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

	mote.ui.register_view({
		id = VIEW,
		area = "above-composer",
		render = function(outer)
			opts = style()
			if not opts then return nil end
			tokens, words, separator = opts.tokens, opts.words, opts.separator
			return restyle.in_margin(mote, opts.margin, outer, function(ctx)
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
					for _, span in ipairs(row(runs[index], frame, ctx.width - width_of(rail))) do
						spans[#spans + 1] = span
					end
					lines[#lines + 1] = { spans = spans }
				end
				if shown < #runs then
					lines[#lines + 1] = {
						spans = {
							{ text = opts.rail.last, token = tokens.rail },
							{ text = words.more:format(#runs - shown), token = tokens.facts },
						},
					}
				end
				local out = { lines = lines }
				if opts.render then out = opts.render(runs, ctx, out) end
				return out
			end)
		end,
	})

	return function() mote.ui.request_refresh(VIEW) end
end
