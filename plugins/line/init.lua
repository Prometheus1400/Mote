-- mote.line: the footer. It places facts about the session and whatever other
-- plugins export as `line_items`, and names none of them. See README.md for the
-- options and types.lua for the types.

local STATUS = "<status>"
-- Items are not shortened below this, so that a word or two stays readable.
local SHORTEST = 12

local DEFAULTS = {
	lines = { { left = { "cwd", "branch", "*" }, right = { "model", "effort", "context" } } },
	separator = " · ",
	tokens = { separator = "text.muted", error = "error" },
	items = {
		cwd = { token = "text.secondary", cut = "start" },
		branch = { token = "accent", label = "on " },
		provider = { token = "text.muted" },
		model = { token = "text.secondary" },
		effort = { token = "accent" },
		context = {},
		queued = { token = "warning" },
		phase = { token = "text.secondary" },
		elapsed = { token = "accent" },
	},
	render = nil,
}

-- What was given over the defaults, one table level at a time. A list replaces
-- the default list.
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

-- A missing value can arrive as a JSON null, which is a table here.
local function text(value) return type(value) == "string" and value ~= "" and value or nil end

local function compact(count)
	for _, unit in ipairs({ { 1000000, "M" }, { 1000, "k" } }) do
		if count >= unit[1] then
			return (("%.1f"):format(count // (unit[1] // 10) / 10):gsub("%.0$", "")) .. unit[2]
		end
	end
	return ("%d"):format(count)
end

-- How full the context is when its colour changes, and what to do is said.
local FILLING, NEARLY_FULL = 80, 90

local since
local BUILT_IN = {
	cwd = function(ctx) return text(ctx.cwd) end,
	branch = function(ctx) return text(ctx.branch) end,
	provider = function(ctx) return text(ctx.provider) end,
	model = function(ctx) return text(ctx.model) end,
	effort = function(ctx) return text(ctx.effort) end,
	phase = function(ctx) return ctx.active and text(ctx.phase) end,
	queued = function(ctx) return (ctx.queued_count or 0) > 0 and ("%d queued"):format(ctx.queued_count) end,
	context = function(ctx)
		local window, used = math.tointeger(ctx.context_window) or 0, math.tointeger(ctx.context_used)
		local shown, token
		if window > 0 and used then
			local percent = used * 100 // window
			shown = ("%d%% context"):format(percent)
			if percent >= FILLING then token = "warning" end
			if percent >= NEARLY_FULL then shown, token = shown .. " · /compact", "error" end
		elseif text(ctx.context_unknown) then
			shown = ctx.context_unknown == "compacted" and "context compacted" or "context unknown"
		elseif used then
			shown = compact(used) .. " used"
		elseif window > 0 then
			shown = compact(window) .. " window"
		end
		return shown and { text = shown, token = token or "text.muted" }
	end,
	elapsed = function(ctx)
		if not ctx.active then return nil end
		mote.ui.request_refresh(STATUS, 1000)
		local seconds = (ctx.now_ms - since) // 1000
		return seconds < 60 and ("%ds"):format(seconds) or ("%dm %02ds"):format(seconds // 60, seconds % 60)
	end,
}

-- What an item, a function or a `render` returned, as a new list of spans.
local function spans_of(content, token)
	if not content or content == "" then return {} end
	if type(content) == "string" then content = { text = content } end
	local out = {}
	for _, span in ipairs(content.spans or { content }) do
		if type(span) == "string" then span = { text = span } end
		local copy = {}
		for key, value in pairs(span) do copy[key] = value end
		copy.text = (span.text or ""):gsub("[\r\n\t]", " ")
		copy.token, copy.id = token or span.token or "text.secondary", nil
		if copy.text ~= "" then out[#out + 1] = copy end
	end
	return out
end

-- Shorten an item to `width` columns. A path says more at its end.
local function shorten(item, width)
	local first = item.spans[1]
	if item.cut ~= "start" or item.spans[2] then return mote.ui.truncate_spans(item.spans, width, true) end
	local rest = first.text
	while rest ~= "" and mote.ui.display_width(rest) >= width do
		rest = rest:sub(utf8.offset(rest, 2))
	end
	first.text = "…" .. rest
	return item.spans
end

-- Join items into one list of spans that fits `room` if it can. The longest
-- items are shortened first, so that a long one does not push out the others.
local function joined(items, separator, room)
	local widths, limit = {}, 0
	for index, item in ipairs(items) do
		widths[index] = mote.ui.spans_width(item.spans)
		limit = math.max(limit, widths[index])
	end
	local function total()
		local sum = mote.ui.display_width(separator.text) * (#items - 1)
		for _, width in ipairs(widths) do sum = sum + math.min(width, limit) end
		return sum
	end
	while limit > SHORTEST and total() > room do limit = limit - 1 end
	local out = {}
	for index, item in ipairs(items) do
		local spans = widths[index] > limit and shorten(item, limit) or item.spans
		if out[1] then out[#out + 1] = separator end
		table.move(spans, 1, #spans, #out + 1, out)
	end
	return out
end

return {
	setup = function(given)
		-- What other plugins offer now, in the order of their names.
		local function offered(ctx, failed)
			local owners, found = {}, {}
			for owner, exports in pairs(mote.extensions.exports()) do
				if type(exports.line_items) == "function" then owners[#owners + 1] = owner end
			end
			table.sort(owners)
			for _, owner in ipairs(owners) do
				local ok, items = pcall(mote.extensions.get(owner, "line_items"), ctx)
				if not ok then failed(owner, items) end
				for _, item in ipairs(ok and items or {}) do
					found[#found + 1] = { owner = owner, name = owner .. "/" .. item.id, content = item }
				end
			end
			return found
		end

		-- The options now: a look can offer some, and the user's win.
		local function options(failed)
			local opts, owners = DEFAULTS, {}
			for owner, exports in pairs(mote.extensions.exports()) do
				if type(exports.line_options) == "function" then owners[#owners + 1] = owner end
			end
			table.sort(owners)
			for _, owner in ipairs(owners) do
				local ok, offer = pcall(mote.extensions.get(owner, "line_options"))
				if ok then opts = with_defaults(opts, offer) else failed(owner, offer) end
			end
			return with_defaults(opts, given)
		end

		local function draw(ctx)
			since = ctx.active and (since or ctx.now_ms) or nil
			local failures = {}
			local function failed(owner, err)
				failures[#failures + 1] = ("%s: %s"):format(owner, tostring(err):match("^[^\n]*"))
			end
			local opts = options(failed)
			local tokens, found, placed = opts.tokens, offered(ctx, failed), {}

			-- The entries of a side, each as { name or function, settings }.
			local function entries(side)
				local out = {}
				for _, entry in ipairs(side or {}) do
					if type(entry) ~= "table" then entry = { entry } end
					out[#out + 1] = entry
				end
				return out
			end
			for _, line in ipairs(opts.lines) do
				for _, side in ipairs({ line.left or {}, line.right or {} }) do
					for _, entry in ipairs(entries(side)) do placed[entry[1]] = true end
				end
			end

			local function spans_for(name, content, settings)
				if settings.min_width and ctx.width < settings.min_width then return {} end
				local spans = spans_of(content, settings.token)
				if settings.label and spans[1] then
					table.insert(spans, 1, { text = settings.label, token = spans[1].token })
				end
				if settings.render and spans[1] then
					local ok, own = pcall(settings.render, { spans = spans }, ctx)
					if not ok then failed(name, own) end
					-- A plain text keeps the colour the item has.
					if type(own) == "string" then own = { text = own, token = spans[1].token } end
					spans = ok and spans_of(own, settings.token) or {}
				end
				return spans
			end

			-- The items an entry stands for.
			local function items(entry)
				local name, out = entry[1], {}
				local function add(item_name, content, settings)
					if settings == false then return end
					settings = with_defaults(settings or {}, entry)
					local spans = spans_for(item_name, content, settings)
					if spans[1] then out[#out + 1] = { spans = spans, cut = settings.cut } end
				end
				if type(name) == "function" then
					local ok, content = pcall(name, ctx)
					if ok then add("mote.line", content) else failed("mote.line", content) end
				elseif BUILT_IN[name] then
					add(name, BUILT_IN[name](ctx), opts.items[name])
				else
					for _, item in ipairs(found) do
						local rest = name == "*" and not placed[item.owner] and not placed[item.name]
						if rest or name == item.owner or name == item.name then
							local all, one = opts.items[item.owner], opts.items[item.name]
							if all == false then one = false end
							add(item.name, item.content, one ~= false and with_defaults(all or {}, one))
						end
					end
				end
				return out
			end

			local function all_items(side)
				local out = {}
				for _, entry in ipairs(entries(side)) do
					local some = items(entry)
					table.move(some, 1, #some, #out + 1, out)
				end
				return out
			end

			local before, after = margins(mote, opts.margin)
			local width = math.max(ctx.width - after, 1)
			local lines, blank = mote.json.array(), { text = (" "):rep(before), token = tokens.separator }
			for _, line in ipairs(opts.lines) do
				local separator = { text = line.separator or opts.separator, token = tokens.separator }
				local left, right = all_items(line.left), all_items(line.right)
				if left[1] or right[1] then
					-- The right side keeps its width, and the left gets the rest.
					local room = math.max(1, width - before)
					right = joined(right, separator, room)
					local beside = right[1] and mote.ui.spans_width(right) or 0
					local free = right[1] and room - beside - 1 or room
					left = left[1] and free > 0 and mote.ui.truncate_spans(joined(left, separator, free), free, true) or {}
					local spans = { blank, table.unpack(left) }
					if right[1] then
						local used = left[1] and mote.ui.spans_width(left) or 0
						spans[#spans + 1] = { text = (" "):rep(math.max(0, room - used - beside)), token = tokens.separator }
						table.move(right, 1, #right, #spans + 1, spans)
					end
					lines[#lines + 1] = { spans = mote.ui.truncate_spans(spans, width, true) }
				end
			end
			for _, failure in ipairs(failures) do
				local spans = { blank, { text = failure, token = tokens.error } }
				lines[#lines + 1] = { spans = mote.ui.truncate_spans(spans, width, true) }
			end
			local out = { lines = lines }
			if opts.render then out = opts.render(out, ctx) end
			return out
		end

		mote.register_ui_status(draw)
		-- A misspelled fact shows nothing, so say so. The name of a plugin that
		-- is not there is fine.
		mote.ui.after("check", 0, function()
			local known = { ["*"] = true }
			for _, owner in ipairs(mote.extensions.owners()) do known[owner] = true end
			for _, line in ipairs(given and given.lines or {}) do
				for _, side in ipairs({ line.left or {}, line.right or {} }) do
					for _, entry in ipairs(side) do
						local name = type(entry) == "table" and entry[1] or entry
						if type(name) == "string" and not known[name] and not BUILT_IN[name] and not name:find("[./]") then
							mote.ui.notify(('mote.line has no item "%s"'):format(name), { level = "warning" })
						end
					end
				end
			end
		end)

		mote.on("line.changed", function() mote.ui.request_refresh(STATUS) end)
	end,
}
