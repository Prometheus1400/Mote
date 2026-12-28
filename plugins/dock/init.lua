-- mote.dock: one place for work that goes on beside the conversation. It shows
-- the rows of every plugin that exports `dock_rows`, and names none of them.
-- See README.md for the options and types.lua for the types.

local restyle = require("bundled.look")

local VIEW = "dock"
-- What Enter shows, in place of the composer.
local DETAILS = "dock-details"

local DEFAULTS = {
	area = "below-composer",
	max_rows = 6,
	inspect_rows = 12,
	refresh_ms = 1000,
	separator = " · ",
	marker = "› ",
	main = "main",
	rule = "─",
	border = { "╭", "─", "╮", "│", "╰", "╯" },
	words = {
		to_open = "to open",
		open = "open",
		look = "details",
		stop = "stop",
		back = "back",
		shown = "open",
		scroll = "scroll",
		status = "Status",
		output = "Output",
		empty = "no output yet",
		lines = "lines %d–%d of %d",
	},
	hints = true,
	keys = {
		open = { "down" },
		up = "up",
		down = "down",
		page_up = "pageup",
		page_down = "pagedown",
		inspect = "enter",
		stop = "x",
		close = "escape",
	},
	tokens = {
		summary = "text.secondary",
		hint = "text.muted",
		label = "text.primary",
		selected = "accent",
		status = "text.secondary",
		detail = "text.muted",
		title = "accent",
		rule = "composer.border",
		border = "text.muted",
		field = "text.muted",
		value = "text.primary",
		output = "text.secondary",
		error = "error",
	},
	render = nil,
}

return {
	setup = function(given)
		local opts, tokens, words, separator
		local function refresh_options()
			opts = restyle.options(mote, "mote.dock", DEFAULTS, given)
			tokens, words, separator = opts.tokens, opts.words, opts.separator
		end
		refresh_options()
		-- `selected` is the key of a row. `opened` is the one whose details are on
		-- screen, which stays there when the row goes away: `skip` counts the
		-- newest lines below what is shown, of `total`, and `tall` is the most
		-- rows of output it has had, so that it never shrinks.
		local selected, opened, failure = nil, nil, nil

		local function refresh()
			mote.ui.request_refresh(VIEW)
			mote.ui.request_refresh(DETAILS)
		end

		-- Every plugin's rows, parents before their children. While another
		-- session is on screen, the way back comes first.
		local function collect()
			local rows = {}
			if mote.session.shown() then
				rows[1] =
					{ key = "main", depth = 0, row = { id = "main", label = opts.main, open = mote.session.show_main } }
			end
			for _, provider in ipairs(mote.extensions.providers("dock_rows")) do
				local owner = provider.owner
				local ok, found = pcall(provider.call)
				local children, known = {}, {}
				if ok then
					for _, row in ipairs(found or {}) do
						known[row.id] = true
					end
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
				if entry.key == selected then
					place = index
					return entry, index
				end
			end
			place = math.max(1, math.min(place, #rows))
			selected = rows[place] and rows[place].key
			return rows[place], place
		end

		local function summary(rows)
			local counts, order = {}, {}
			for _, entry in ipairs(rows) do
				local one = entry.row.singular or "task"
				if not counts[one] then
					counts[one] = { 0, entry.row.plural or one .. "s" }
					order[#order + 1] = one
				end
				counts[one][1] = counts[one][1] + 1
			end
			local parts = {}
			for _, one in ipairs(order) do
				local count = counts[one]
				parts[#parts + 1] = count[1] .. " " .. (count[1] == 1 and one or count[2])
			end
			local spans = { { text = table.concat(parts, separator), token = tokens.summary } }
			if opts.hints and opts.keys.open[1] then
				spans[2] = { text = separator .. opts.keys.open[1] .. " " .. words.to_open, token = tokens.hint }
			end
			return { spans = spans }
		end

		local function line(entry, chosen)
			local row = entry.row
			local spans = {
				{
					text = chosen and opts.marker or (" "):rep(mote.ui.display_width(opts.marker)),
					token = tokens.selected,
				},
				{
					text = ("  "):rep(entry.depth) .. row.label,
					token = row.label_token or chosen and tokens.selected or tokens.label,
				},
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

		-- `text` as at most `most` rows that fit.
		local function wrapped(text, width, most)
			text = text:gsub("\t", "    "):gsub("%c", "")
			if mote.ui.display_width(text) <= width then return { text } end
			text = mote.ui.truncate_text(text, width * most)
			if not utf8.len(text) then return { text } end
			local rows, row = {}, ""
			for _, code in utf8.codes(text) do
				local char = utf8.char(code)
				if row ~= "" and mote.ui.display_width(row .. char) > width then
					rows[#rows + 1], row = row, ""
				end
				row = row .. char
			end
			rows[#rows + 1] = row
			return rows
		end

		local function details()
			local ok, found = pcall(opened.row.inspect, opts.inspect_rows, opened.skip)
			if not ok then found = { lines = { tostring(found) } } end
			local total = found.total or #found.lines
			-- New output does not move what the user scrolled back to.
			if opened.skip > 0 and opened.total and total > opened.total then
				opened.skip = opened.skip + total - opened.total
				ok, found = pcall(opened.row.inspect, opts.inspect_rows, opened.skip)
				if not ok then found = { lines = { tostring(found) } } end
			end
			opened.total = total
			return ok, found, total
		end

		-- The status and the fields, their values in one column.
		local function field_rows(found, width)
			local fields = {}
			if found.status then
				fields[1] = { label = words.status, value = found.status, token = found.token or tokens.status }
			end
			for _, field in ipairs(found.fields or {}) do
				fields[#fields + 1] = field
			end
			local column = 0
			for _, field in ipairs(fields) do
				column = math.max(column, mote.ui.display_width(field.label) + 2)
			end
			local lines = {}
			for _, field in ipairs(fields) do
				local label = field.label .. ":"
				label = label .. (" "):rep(column - mote.ui.display_width(label))
				for index, text in ipairs(wrapped(field.value, math.max(width - column, 1), 3)) do
					lines[#lines + 1] = fitted({
						{ text = index == 1 and label or (" "):rep(column), token = tokens.field },
						{ text = text, token = field.token or tokens.value },
					}, width)
				end
			end
			return lines
		end

		-- One row of output, inside the sides of the box.
		local function boxed(border, text, token, width)
			if not border then return fitted({ { text = "  " }, { text = text, token = token } }, width) end
			local cells =
				mote.ui.pad_spans(mote.ui.truncate_spans({ { text = text, token = token } }, width - 4), width - 4)
			local spans = { { text = border[4] .. " ", token = tokens.border } }
			for _, span in ipairs(cells) do
				spans[#spans + 1] = span
			end
			spans[#spans + 1] = { text = " " .. border[4], token = tokens.border }
			return { spans = spans }
		end

		local function inspection(width, height)
			local ok, found, total = details()
			height = height > 0 and height or math.huge
			local fields = field_rows(found, width)
			local border = width >= 8 and opts.border or nil
			local rule = opts.rule and opts.rule ~= ""
			local hints = opts.hints and 1 or 0

			-- In a low terminal the frame goes first, then the last fields.
			local function around() return (rule and 1 or 0) + 1 + #fields + (border and 2 or 0) + hints end
			local roomy = around() + (#fields > 0 and 1 or 0) + 2 + 3 <= height
			if not roomy then
				border, rule = nil, false
				while #fields > 0 and around() + 1 > height do
					table.remove(fields)
				end
			end
			local spacing = roomy and (#fields > 0 and 1 or 0) + 2 or 0
			local most = math.max(1, math.min(opts.inspect_rows, height - around() - spacing))

			local lines = {}
			local function add(line) lines[#lines + 1] = line end
			if rule then add(fitted({ { text = opts.rule:rep(width), token = tokens.rule } }, width)) end
			add(fitted({ { text = found.title or opened.row.label, token = tokens.title, bold = true } }, width))
			if roomy and #fields > 0 then add({ text = "" }) end
			table.move(fields, 1, #fields, #lines + 1, lines)
			if roomy then
				add({ text = "" })
				add(fitted({ { text = words.output .. ":", token = tokens.field } }, width))
			end

			-- From the newest line up, until the rows are full.
			local token, body, shown = ok and tokens.output or tokens.error, {}, 0
			local room = math.max(1, width - (border and 4 or 2))
			for index = #found.lines, 1, -1 do
				local rows = wrapped(found.lines[index], room, most)
				if shown > 0 and #body + #rows > most then break end
				for at = math.min(#rows, most), 1, -1 do
					table.insert(body, 1, rows[at])
				end
				shown = shown + 1
			end
			opened.shown = shown
			if #body == 0 then
				body[1], token = words.empty, tokens.hint
			end
			opened.tall = math.min(most, math.max(opened.tall or 0, #body))
			local function edge(left, right)
				add(fitted({ { text = left .. border[2]:rep(width - 2) .. right, token = tokens.border } }, width))
			end
			if border then edge(border[1], border[3]) end
			for index = 1, math.max(opened.tall, #body) do
				add(boxed(border, body[index] or "", token, width))
			end
			if border then edge(border[5], border[6]) end

			local parts, bottom = {}, total - opened.skip
			if shown < total then
				parts[1] = words.lines:format(bottom - shown + 1, bottom, total)
				parts[2] = ("%s/%s %s"):format(opts.keys.up, opts.keys.down, words.scroll)
			end
			if opened.row.stop then parts[#parts + 1] = opts.keys.stop .. " " .. words.stop end
			parts[#parts + 1] = opts.keys.close .. " " .. words.back
			add(hint(parts, width))
			return lines
		end

		-- The open row as it is now. One that has gone keeps what it had, but
		-- there is nothing left to stop.
		local function follow(rows)
			for _, entry in ipairs(rows) do
				if entry.key == opened.key and entry.row.inspect then
					opened.row = entry.row
					return
				end
			end
			opened.row = { label = opened.row.label, inspect = opened.row.inspect }
		end

		mote.ui.register_view({
			id = VIEW,
			area = opts.area,
			focusable = true,
			when = "always",
			render = function(outer)
				refresh_options()
				return restyle.in_margin(mote, opts.margin, outer, function(ctx)
					failure = nil
					local rows = collect()
					if ctx.focused then opened = nil end
					-- The open row has the whole of the composer's place.
					if opened then return nil end
					-- It is about the open session. Its key still opens it, for the way
					-- back or to another one.
					if ctx.shown and not ctx.focused then return nil end
					if #rows == 0 then
						if not failure then return nil end
						return { lines = { fitted({ { text = failure, token = tokens.error } }, ctx.width) } }
					end
					mote.ui.request_refresh(VIEW, opts.refresh_ms)
					current(rows)
					local lines
					if not ctx.focused then
						lines = { summary(rows) }
					else
						lines = roster(rows, ctx.width)
					end
					local out = { lines = lines, selected = selected }
					if opts.render then out = opts.render(rows, ctx, out) end
					return out
				end)
			end,
		})

		mote.ui.register_view({
			id = DETAILS,
			area = "composer",
			focusable = true,
			when = "always",
			render = function(outer)
				if not opened then return nil end
				-- Something else has the keys, so it gives the composer back.
				if not outer.focused then
					opened = nil
					mote.ui.request_refresh(VIEW)
					return nil
				end
				refresh_options()
				return restyle.in_margin(mote, opts.margin, outer, function(ctx)
					local rows = collect()
					follow(rows)
					mote.ui.request_refresh(DETAILS, opts.refresh_ms)
					local out = { lines = inspection(ctx.width, ctx.height), selected = opened.key }
					if opts.render then out = opts.render(rows, ctx, out) end
					return out
				end)
			end,
		})

		-- Show output from `step` lines further down, or back up.
		local function scroll(step)
			local most = math.max(0, (opened.total or 0) - (opened.shown or 0))
			opened.skip = math.max(0, math.min(most, opened.skip - step))
			refresh()
		end

		local function move(step)
			return function()
				local rows = collect()
				local _, index = current(rows)
				if index + step < 1 then return { focus = "composer" } end
				if rows[index + step] then selected = rows[index + step].key end
				refresh()
			end
		end

		-- The row a key or click was aimed at: the one on screen then, or the
		-- open one. If it has gone meanwhile there is none, and never the row
		-- that took its place.
		local function target(ctx)
			local wanted = opened and opened.key or ctx.target_id
			for _, entry in ipairs(collect()) do
				if entry.key == wanted then
					selected = wanted
					return entry
				end
			end
		end

		for _, key in ipairs(opts.keys.open) do
			mote.ui.register_action("open-" .. key, function()
				if #collect() > 0 then return { focus = VIEW } end
			end, { scope = "global", shortcut = key, when = { "draft_empty" } })
		end
		local function bind(view, name, key, run) mote.ui.register_action(name, run, { view = view, shortcut = key }) end
		local function stop(ctx)
			local entry = target(ctx)
			if entry and entry.row.stop then
				entry.row.stop()
			elseif entry then
				mote.ui.notify(entry.row.label .. " cannot be stopped from here.", { level = "warning" })
			end
			refresh()
		end

		bind(VIEW, "up", opts.keys.up, move(-1))
		bind(VIEW, "down", opts.keys.down, move(1))
		bind(VIEW, "inspect", opts.keys.inspect, function(ctx)
			local entry = target(ctx)
			if entry and entry.row.open then
				local ok, err = pcall(entry.row.open)
				if ok then return { focus = "composer" } end
				mote.ui.notify(tostring(err):match("^[^\n]*"), { level = "error" })
				return refresh()
			end
			refresh()
			if not (entry and entry.row.inspect) then return { focus = VIEW } end
			opened = { key = entry.key, row = entry.row, skip = 0 }
			return { focus = DETAILS }
		end)
		bind(VIEW, "stop", opts.keys.stop, stop)
		bind(VIEW, "close", opts.keys.close, function() return { focus = "composer" } end)

		local function page(direction)
			return function()
				if opened then scroll(direction * math.max(1, (opened.shown or 1) - 1)) end
			end
		end
		bind(DETAILS, "details-up", opts.keys.up, function()
			if opened then scroll(-1) end
		end)
		bind(DETAILS, "details-down", opts.keys.down, function()
			if opened then scroll(1) end
		end)
		bind(DETAILS, "page-up", opts.keys.page_up, page(-1))
		bind(DETAILS, "page-down", opts.keys.page_down, page(1))
		bind(DETAILS, "details-stop", opts.keys.stop, stop)
		bind(DETAILS, "details-close", opts.keys.close, function()
			opened = nil
			refresh()
			return { focus = #collect() > 0 and VIEW or "composer" }
		end)

		mote.on("dock.changed", refresh)
		mote.extensions.export("rows", collect)
	end,
}
