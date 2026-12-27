-- mote.queue: messages you send while a turn runs wait, and this shows them and
-- changes them. The queue itself is the session's (`mote.queue` in the API).
-- See README.md for the options and types.lua for the types.

-- Mote gives a view with this name the queue of the session on screen.
local VIEW = "queue"

local DEFAULTS = {
	enter = true,
	keys = {
		send = "enter", manage = "up",
		up = "up", down = "down", act = "enter", leave = "escape",
		edit = { "tab", "e" }, remove = { "backspace", "delete", "d" },
	},
	max_rows = false,
	preview_columns = 100,
	indent = "  ",
	marker = "▸ ",
	separator = " · ",
	header = true,
	hints = true,
	words = {
		header = "↳ %d queued", paused = "paused", more = "%d more",
		steering = "steer ", follow_up = "queue ",
		steer = "steer", stop_and_send = "stop and send now", send = "send now",
		to = "to", manage = "to manage", select = "select", edit = "edit", remove = "remove", back = "back",
	},
	tokens = {
		header = "accent", paused = "warning", hint = "text.muted", marker = "accent", selected = "accent",
		steering = "warning", follow_up = "text.muted", text = "text.secondary",
	},
	render = nil,
}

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

local function keys_of(value)
	if not value then return {} end
	return type(value) == "table" and value or { value }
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

return {
	setup = function(given)
		-- The options now: a look can offer some, and the user's win.
		local function options()
			local opts, owners = DEFAULTS, {}
			for owner, exports in pairs(mote.extensions.exports()) do
				if type(exports.queue_options) == "function" then owners[#owners + 1] = owner end
			end
			table.sort(owners)
			for _, owner in ipairs(owners) do
				opts = with_defaults(opts, mote.extensions.get(owner, "queue_options")())
			end
			return with_defaults(opts, given)
		end
		-- Keys are bound once, so they are the user's alone.
		local keys = with_defaults(DEFAULTS, given).keys

		-- The id of the selected message, and its place for when it is gone.
		local selected, place = nil, 1

		local function refresh() mote.ui.request_refresh(VIEW) end

		local function current(items)
			for index, item in ipairs(items) do
				if item.id == selected then place = index return item, index end
			end
			place = math.max(1, math.min(place, #items))
			selected = items[place] and items[place].id
			return items[place], place
		end

		-- What Enter does to `item`.
		local function action(opts, item, active)
			if not active then return opts.words.send end
			return item.kind == "steering" and opts.words.stop_and_send or opts.words.steer
		end

		local function hint(opts, items, index, ctx)
			local words, data = opts.words, ctx.data
			local parts = {}
			if ctx.focused then
				parts[1] = keys.up .. "/" .. keys.down .. " " .. words.select
				parts[2] = keys.act .. " " .. action(opts, items[index], data.active)
				local edit, remove = keys_of(keys.edit)[1], keys_of(keys.remove)[1]
				if edit then parts[#parts + 1] = edit .. " " .. words.edit end
				if remove then parts[#parts + 1] = remove .. " " .. words.remove end
				parts[#parts + 1] = keys.leave .. " " .. words.back
			elseif data.draft_empty then
				-- Enter steers what is still queued before it stops the turn.
				local next_item = items[#items]
				if keys.send then
					parts[1] = keys.send .. " " .. words.to .. " " .. action(opts, next_item, data.active)
				end
				if keys.manage then parts[#parts + 1] = keys.manage .. " " .. words.manage end
			end
			return #parts > 0 and table.concat(parts, opts.separator) or nil
		end

		local function draw(ctx)
			local items = ctx.data.pending_input or {}
			if #items == 0 then return nil end
			local opts = options()
			local tokens, words = opts.tokens, opts.words
			local index = #items
			if ctx.focused then _, index = current(items) end
			local limit = math.min(#items, opts.max_rows or #items)
			if ctx.height > 0 then limit = math.max(1, math.min(limit, ctx.height - 2)) end
			local first = math.max(1, math.min(index - limit // 2, #items - limit + 1))
			local lines = {}
			local function add(spans, item)
				local line = { spans = mote.ui.truncate_spans(spans, ctx.width, true) }
				if item then line.key, line.action = tostring(item.id), "select" end
				lines[#lines + 1] = line
			end
			if opts.header then
				local spans = { { text = words.header:format(#items), token = tokens.header } }
				local held = false
				for _, item in ipairs(items) do held = held or item.held end
				if held then spans[#spans + 1] = { text = opts.separator .. words.paused, token = tokens.paused } end
				if limit < #items then
					spans[#spans + 1] = { text = opts.separator .. words.more:format(#items - limit), token = tokens.hint }
				end
				add(spans)
			end
			for i = first, first + limit - 1 do
				local item, chosen = items[i], ctx.focused and i == index
				local text = mote.ui.truncate_text(item.text:gsub("%s+", " "), opts.preview_columns)
				add({
					{ text = opts.indent },
					{ text = chosen and opts.marker or (" "):rep(mote.ui.display_width(opts.marker)), token = tokens.marker },
					{ text = words[item.kind], token = tokens[item.kind] },
					{ text = text, token = chosen and tokens.selected or tokens.text },
				}, item)
			end
			local help = opts.hints and hint(opts, items, index, ctx)
			if help then add({ { text = opts.indent }, { text = help, token = tokens.hint } }) end
			local out = { lines = lines, selected = ctx.focused and tostring(selected) or nil }
			if opts.render then out = opts.render(items, ctx, out) end
			return out
		end

		mote.register_view({ id = VIEW, area = "above-composer", focusable = true, render = function(ctx)
			return in_margin(mote, options().margin, ctx, draw)
		end })

		local function ids(items)
			local out = {}
			for index, item in ipairs(items) do out[index] = item.id end
			return out
		end

		-- One step sooner: a queued message steers the turn, and one that
		-- steers already stops it. Without a turn it is sent.
		local function advance(items, active)
			local waits = false
			for _, item in ipairs(items) do waits = waits or item.kind == "follow_up" end
			-- A turn that is ending takes no more. Then they go next.
			if active and waits and pcall(mote.queue.steer, ids(items)) then return end
			mote.queue.send(ids(items))
		end

		if with_defaults(DEFAULTS, given).enter then
			mote.register_action("queue", function() return { submit = "follow_up" } end,
				{ scope = "global", shortcut = "enter", when = { "turn_active", "draft_present" } })
		end
		if keys.send then
			for name, condition in pairs({ advance = "turn_active", send = "idle" }) do
				mote.register_action(name, function() advance(mote.queue.list(), condition == "turn_active") end,
					{ scope = "global", shortcut = keys.send, when = { condition, "draft_empty", "queue_present" } })
			end
		end
		if keys.manage then
			mote.register_action("manage", function()
				local items = mote.queue.list()
				if #items == 0 then return nil end
				selected = items[#items].id
				return { focus = VIEW }
			end, { scope = "global", shortcut = keys.manage, when = { "draft_empty", "queue_present" } })
		end

		-- `run(item, items)` for the message a key or click was aimed at, if
		-- it still waits.
		local function bind(name, key, run, when)
			mote.register_action(name, function(ctx)
				local items = mote.queue.list()
				local wanted = math.tointeger(tonumber(ctx.target_id)) or selected
				for index, item in ipairs(items) do
					if item.id == wanted then
						selected = wanted
						local result = run(item, index, items)
						refresh()
						return result
					end
				end
				refresh()
			end, { view = VIEW, shortcut = key, when = when })
		end
		local function step(by)
			return function(_, index, items)
				if items[index + by] then selected = items[index + by].id end
			end
		end
		bind("up", keys.up, step(-1))
		bind("down", keys.down, step(1))
		bind("select", nil, function() return { focus = VIEW } end)
		bind("act", keys.act, function(item) advance({ item }, true) end, { "turn_active" })
		bind("act-idle", keys.act, function(item) advance({ item }, false) end, { "idle" })
		for _, key in ipairs(keys_of(keys.edit)) do
			bind("edit-" .. key, key, function(item)
				return { draft = mote.queue.take({ item.id })[1], focus = "composer" }
			end)
		end
		for _, key in ipairs(keys_of(keys.remove)) do
			bind("remove-" .. key, key, function(item) mote.queue.take({ item.id }) end)
		end
		mote.register_action("leave", function() return { focus = "composer" } end, { view = VIEW, shortcut = keys.leave })
	end,
}
