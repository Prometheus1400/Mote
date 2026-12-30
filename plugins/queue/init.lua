-- mote.queue: messages you send while a turn runs wait, and this shows them and
-- changes them. The queue itself is the session's (`mote.queue` in the API).
-- See README.md for the options and types.lua for the types.

-- Mote gives a view with this name the queue of the session on screen.
local restyle = require("bundled.look")

local VIEW = "queue"

local DEFAULTS = {
	enter = true,
	keys = {
		send = "enter",
		manage = "up",
		up = "up",
		down = "down",
		act = "enter",
		leave = "escape",
		edit = { "tab", "e" },
		remove = { "backspace", "delete", "d" },
	},
	max_rows = false,
	preview_columns = 100,
	indent = "  ",
	marker = "▸ ",
	separator = " · ",
	header = true,
	hints = true,
	words = {
		header = "↳ %d queued",
		paused = "paused",
		more = "%d more",
		steering = "steer ",
		follow_up = "queue ",
		steer = "steer",
		stop_and_send = "stop and send now",
		send = "send now",
		to = "to",
		manage = "to manage",
		select = "select",
		edit = "edit",
		remove = "remove",
		back = "back",
	},
	tokens = {
		header = "accent",
		paused = "warning",
		hint = "text.muted",
		marker = "accent",
		selected = "accent",
		steering = "warning",
		follow_up = "text.muted",
		text = "text.secondary",
	},
	render = nil,
}

local function keys_of(value)
	if not value then return {} end
	return type(value) == "table" and value or { value }
end

return {
	setup = function(given)
		-- The options now: a look can offer some, and the user's win.
		local function options() return restyle.options(mote, "mote.queue", DEFAULTS, given) end
		-- Keys are bound once, so they are the user's alone.
		local keys = restyle.merge(DEFAULTS, given).keys

		-- The id of the selected message, and its place for when it is gone.
		local selected, place = nil, 1

		local function refresh() mote.ui.request_refresh(VIEW) end

		local function current(items)
			for index, item in ipairs(items) do
				if item.id == selected then
					place = index
					return item, index
				end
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
			local words, active = opts.words, ctx.data.turn.active
			local parts = {}
			if ctx.focused then
				parts[1] = keys.up .. "/" .. keys.down .. " " .. words.select
				parts[2] = keys.act .. " " .. action(opts, items[index], active)
				local edit, remove = keys_of(keys.edit)[1], keys_of(keys.remove)[1]
				if edit then parts[#parts + 1] = edit .. " " .. words.edit end
				if remove then parts[#parts + 1] = remove .. " " .. words.remove end
				parts[#parts + 1] = keys.leave .. " " .. words.back
			elseif ctx.data.composer.draft_empty then
				-- Enter steers what is still queued before it stops the turn.
				local next_item = items[#items]
				if keys.send then parts[1] = keys.send .. " " .. words.to .. " " .. action(opts, next_item, active) end
				if keys.manage then parts[#parts + 1] = keys.manage .. " " .. words.manage end
			end
			return #parts > 0 and table.concat(parts, opts.separator) or nil
		end

		local function draw(ctx)
			local items = ctx.data.queue
			if #items == 0 then return nil end
			local opts = options()
			local tokens, words = opts.tokens, opts.words
			local index = #items
			if ctx.focused then
				_, index = current(items)
			end
			local limit = math.min(#items, opts.max_rows or #items)
			if ctx.height > 0 then limit = math.max(1, math.min(limit, ctx.height - 2)) end
			local first = math.max(1, math.min(index - limit // 2, #items - limit + 1))
			local lines = {}
			local function add(spans, item)
				local line = { spans = mote.ui.truncate_spans(spans, ctx.width, true) }
				if item then
					line.id, line.action = tostring(item.id), "select"
				end
				lines[#lines + 1] = line
			end
			if opts.header then
				local spans = { { text = words.header:format(#items), token = tokens.header } }
				local held = false
				for _, item in ipairs(items) do
					held = held or item.held
				end
				if held then spans[#spans + 1] = { text = opts.separator .. words.paused, token = tokens.paused } end
				if limit < #items then
					spans[#spans + 1] =
						{ text = opts.separator .. words.more:format(#items - limit), token = tokens.hint }
				end
				add(spans)
			end
			for i = first, first + limit - 1 do
				local item, chosen = items[i], ctx.focused and i == index
				local text = mote.ui.truncate_text(item.shown:gsub("%s+", " "), opts.preview_columns)
				add({
					{ text = opts.indent },
					{
						text = chosen and opts.marker or (" "):rep(mote.ui.display_width(opts.marker)),
						token = tokens.marker,
					},
					{ text = words[item.kind], token = tokens[item.kind] },
					{ text = text, token = chosen and tokens.selected or tokens.text },
				}, item)
			end
			local help = opts.hints and hint(opts, items, index, ctx)
			if help then
				-- Without a header the hint sits level with the words of the
				-- messages, not under the heading that is not drawn.
				local hint_indent = opts.indent
				if not opts.header then hint_indent = hint_indent .. (" "):rep(mote.ui.display_width(opts.marker)) end
				add({ { text = hint_indent }, { text = help, token = tokens.hint } })
			end
			local out = { lines = lines, selected = ctx.focused and tostring(selected) or nil }
			if opts.render then out = opts.render(items, ctx, out) end
			return out
		end

		mote.ui.register_view({
			id = VIEW,
			area = "above-composer",
			focusable = true,
			when = "always",
			data = { "queue", "turn", "composer" },
			render = function(ctx) return restyle.in_margin(mote, options().margin, ctx, draw) end,
		})
		-- Mote's own list of the same messages. A layout can still show it.
		mote.ui.register_hidden_view("mote/queue")

		local function ids(items)
			local out = {}
			for index, item in ipairs(items) do
				out[index] = item.id
			end
			return out
		end

		-- One step sooner: a queued message steers the turn, and one that
		-- steers already stops it. Without a turn it is sent.
		local function advance(items, active)
			local waits = false
			for _, item in ipairs(items) do
				waits = waits or item.kind == "follow_up"
			end
			-- A turn that is ending takes no more. Then they go next.
			if active and waits and pcall(mote.queue.steer, ids(items)) then return end
			mote.queue.send(ids(items))
		end

		if restyle.merge(DEFAULTS, given).enter then
			mote.ui.register_action(
				"queue",
				function() return { submit = "follow_up" } end,
				{ scope = "global", shortcut = "enter", when = { "turn_active", "draft_present" } }
			)
		end
		if keys.send then
			for name, condition in pairs({ advance = "turn_active", send = "idle" }) do
				mote.ui.register_action(
					name,
					function() advance(mote.queue.list(), condition == "turn_active") end,
					{ scope = "global", shortcut = keys.send, when = { condition, "draft_empty", "queue_present" } }
				)
			end
		end
		if keys.manage then
			mote.ui.register_action("manage", function()
				local items = mote.queue.list()
				if #items == 0 then return nil end
				selected = items[#items].id
				return { focus = VIEW }
			end, { scope = "global", shortcut = keys.manage, when = { "draft_empty", "queue_present" } })
		end

		-- `run(item, items)` for the message a key or click was aimed at, if
		-- it still waits.
		local function bind(name, key, run, when)
			mote.ui.register_action(name, function(ctx)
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
			bind(
				"edit-" .. key,
				key,
				function(item) return { draft = mote.queue.take({ item.id })[1], focus = "composer" } end
			)
		end
		for _, key in ipairs(keys_of(keys.remove)) do
			bind("remove-" .. key, key, function(item) mote.queue.take({ item.id }) end)
		end
		mote.ui.register_action(
			"leave",
			function() return { focus = "composer" } end,
			{ view = VIEW, shortcut = keys.leave }
		)
	end,
}
