-- mote.dock: one place for work that goes on beside the conversation. It shows
-- the rows of every plugin that exports `dock_rows`, and names none of them.
-- See README.md for the options and types.lua for the types.

local VIEW = "dock"

local DEFAULTS = {
	area = "below-composer",
	max_rows = 6,
	inspect_rows = 12,
	refresh_ms = 1000,
	separator = " · ",
	marker = "› ",
	main = "main",
	words = { to_open = "to open", open = "open", look = "look", stop = "stop", back = "back", shown = "open" },
	hints = true,
	keys = { open = { "down" }, up = "up", down = "down", inspect = "enter", stop = "x", close = "escape" },
	tokens = {
		summary = "text.secondary", hint = "text.muted", label = "text.primary", selected = "accent",
		status = "text.secondary", detail = "text.muted", title = "accent", output = "text.secondary", error = "error",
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

-- The defaults with what looks export as `dock_options` over them, and the
-- user's options over that.
local function styled(mote, defaults, given)
	local out, owners = defaults, {}
	for owner, exports in pairs(mote.extensions.exports()) do
		if type(exports.dock_options) == "function" then owners[#owners + 1] = owner end
	end
	table.sort(owners)
	for _, owner in ipairs(owners) do out = with_defaults(out, mote.extensions.get(owner, "dock_options")()) end
	return with_defaults(out, given)
end

return {
	setup = function(given)
		local opts, tokens, words, separator
		local function restyle()
			opts = styled(mote, DEFAULTS, given)
			tokens, words, separator = opts.tokens, opts.words, opts.separator
		end
		restyle()
		-- `selected` is the key of a row, `inspecting` whether it is open.
		local selected, inspecting, failure = nil, false, nil

		local function refresh() mote.ui.request_refresh(VIEW) end

		-- Every plugin's rows, parents before their children. While another
		-- session is on screen, the way back comes first.
		local function collect()
			local rows, owners = {}, {}
			if mote.session.shown() then
				rows[1] = { key = "main", depth = 0, row = { id = "main", label = opts.main, open = mote.session.show_main } }
			end
			for owner, exports in pairs(mote.extensions.exports()) do
				if type(exports.dock_rows) == "function" then owners[#owners + 1] = owner end
			end
			table.sort(owners)
			for _, owner in ipairs(owners) do
				local ok, found = pcall(mote.extensions.get(owner, "dock_rows"))
				local children, known = {}, {}
				if ok then
					for _, row in ipairs(found or {}) do known[row.id] = true end
				else
					failure = ("%s: %s"):format(owner, tostring(found))
				end
				for _, row in ipairs(ok and found or {}) do
					local parent = known[row.parent] and row.parent or false
					children[parent] = children[parent] or {}
					table.insert(children[parent], row)
				end
				local function add(parent, depth)
					for _, row in ipairs(children[parent] or {}) do
						rows[#rows + 1] = { key = owner .. "/" .. row.id, row = row, depth = depth }
						if depth < 4 then add(row.id, depth + 1) end
					end
				end
				add(false, 0)
			end
			return rows
		end

		-- The selected row and its place. When it is gone, its neighbour.
		local place = 1
		local function current(rows)
			for index, entry in ipairs(rows) do
				if entry.key == selected then place = index return entry, index end
			end
			inspecting = false
			place = math.max(1, math.min(place, #rows))
			selected = rows[place] and rows[place].key
			return rows[place], place
		end

		local function summary(rows)
			local counts, order = {}, {}
			for _, entry in ipairs(rows) do
				local one = entry.row.singular or "task"
				if entry.key ~= "main" then
					if not counts[one] then
						counts[one] = { 0, entry.row.plural or one .. "s" }
						order[#order + 1] = one
					end
					counts[one][1] = counts[one][1] + 1
				end
			end
			local parts = {}
			for _, one in ipairs(order) do
				local count = counts[one]
				parts[#parts + 1] = count[1] .. " " .. (count[1] == 1 and one or count[2])
			end
			if #parts == 0 then parts[1] = opts.main end
			local spans = { { text = table.concat(parts, separator), token = tokens.summary } }
			if opts.hints and opts.keys.open[1] then
				spans[2] = { text = separator .. opts.keys.open[1] .. " " .. words.to_open, token = tokens.hint }
			end
			return { spans = spans }
		end

		local function line(entry, chosen)
			local row = entry.row
			local spans = {
				{ text = chosen and opts.marker or (" "):rep(mote.ui.display_width(opts.marker)), token = tokens.selected },
				{ text = ("  "):rep(entry.depth) .. row.label, token = row.label_token or chosen and tokens.selected or tokens.label },
			}
			if row.status then
				spans[#spans + 1] = { text = separator .. row.status, token = row.token or tokens.status }
			end
			if row.session and row.session == mote.session.shown() then
				spans[#spans + 1] = { text = separator .. words.shown, token = tokens.selected }
			end
			if row.detail then spans[#spans + 1] = { text = separator .. row.detail, token = tokens.detail } end
			return spans
		end

		local function fitted(spans, width) return { spans = mote.ui.truncate_spans(spans, width) } end

		local function hint(parts, width)
			if not opts.hints then return nil end
			return fitted({ { text = table.concat(parts, separator), token = tokens.hint } }, width)
		end

		local function roster(rows, width)
			local entry, index = current(rows)
			local first = math.max(1, math.min(index - opts.max_rows // 2, #rows - opts.max_rows + 1))
			local lines = {}
			for i = first, math.min(#rows, first + opts.max_rows - 1) do
				local node = fitted(line(rows[i], i == index), width)
				node.key, node.action = rows[i].key, "inspect"
				lines[#lines + 1] = node
			end
			local parts = {}
			if #rows > opts.max_rows then parts[1] = index .. "/" .. #rows end
			if entry.row.open then
				parts[#parts + 1] = opts.keys.inspect .. " " .. words.open
			elseif entry.row.inspect then
				parts[#parts + 1] = opts.keys.inspect .. " " .. words.look
			end
			if entry.row.stop then parts[#parts + 1] = opts.keys.stop .. " " .. words.stop end
			parts[#parts + 1] = opts.keys.close .. " " .. words.back
			lines[#lines + 1] = hint(parts, width)
			return lines
		end

		local function inspection(entry, width)
			local ok, found = pcall(entry.row.inspect, opts.inspect_rows)
			if not ok then found = { title = entry.row.label, lines = { tostring(found) } } end
			local lines = { fitted({ { text = found.title or entry.row.label, token = tokens.title } }, width) }
			for _, text in ipairs(found.lines or {}) do
				lines[#lines + 1] = fitted({ { text = "  " .. text, token = ok and tokens.output or tokens.error } }, width)
			end
			local parts = { opts.keys.close .. " " .. words.back }
			if entry.row.stop then table.insert(parts, 1, opts.keys.stop .. " " .. words.stop) end
			lines[#lines + 1] = hint(parts, width)
			return lines
		end

		mote.register_view({
			id = VIEW,
			area = opts.area,
			focusable = true,
			render = function(outer)
				restyle()
				return in_margin(mote, opts.margin, outer, function(ctx)
				failure = nil
				local rows = collect()
				if #rows == 0 then
					inspecting = false
					if not failure then return nil end
					return { lines = { fitted({ { text = failure, token = tokens.error } }, ctx.width) } }
				end
				mote.ui.request_refresh(VIEW, opts.refresh_ms)
				if not ctx.focused then inspecting = false end
				local entry = current(rows)
				local lines
				if not ctx.focused then
					lines = { summary(rows) }
				elseif inspecting and entry.row.inspect then
					lines = inspection(entry, ctx.width)
				else
					lines = roster(rows, ctx.width)
				end
				local out = { lines = lines, selected = selected }
				if opts.render then out = opts.render(rows, ctx, out) end
				return out
				end)
			end,
		})

		local function move(step)
			return function()
				local rows = collect()
				local _, index = current(rows)
				if inspecting then return end
				if index + step < 1 then return { focus = "composer" } end
				if rows[index + step] then selected = rows[index + step].key end
				refresh()
			end
		end

		-- The row a key or click was aimed at: the one on screen then, or the
		-- open one. If it has gone meanwhile there is none, and never the row
		-- that took its place.
		local function target(ctx)
			local wanted = inspecting and selected or ctx.target_id
			for _, entry in ipairs(collect()) do
				if entry.key == wanted then
					selected = wanted
					return entry
				end
			end
		end

		for _, key in ipairs(opts.keys.open) do
			mote.register_action("open-" .. key, function()
				if #collect() > 0 then return { focus = VIEW } end
			end, { scope = "global", shortcut = key, when = { "draft_empty" } })
		end
		local function bind(name, key, run)
			mote.register_action(name, run, { view = VIEW, shortcut = key })
		end
		bind("up", opts.keys.up, move(-1))
		bind("down", opts.keys.down, move(1))
		bind("inspect", opts.keys.inspect, function(ctx)
			local entry = target(ctx)
			if entry and entry.row.open then
				local ok, err = pcall(entry.row.open)
				if ok then return { focus = "composer" } end
				mote.ui.notify(tostring(err):match("^[^\n]*"), { level = "error" })
				return refresh()
			end
			inspecting = entry ~= nil and entry.row.inspect ~= nil
			refresh()
			return { focus = VIEW }
		end)
		bind("stop", opts.keys.stop, function(ctx)
			local entry = target(ctx)
			if entry and entry.row.stop then
				entry.row.stop()
			elseif entry then
				mote.ui.notify(entry.row.label .. " cannot be stopped from here.", { level = "warning" })
			end
			refresh()
		end)
		bind("close", opts.keys.close, function()
			if inspecting then
				inspecting = false
				return refresh()
			end
			return { focus = "composer" }
		end)

		mote.on("dock.changed", refresh)
		mote.register_export("rows", collect)
	end,
}
