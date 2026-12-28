-- mote.dock: one place for work that goes on beside the conversation. It shows
-- the rows of every plugin that exports `dock_rows`, and names none of them.
-- See README.md for the options and types.lua for the types.

local restyle = require("bundled.look")

local VIEW = "dock"

local DEFAULTS = {
	area = "below-composer",
	max_rows = 6,
	inspect_rows = 12,
	refresh_ms = 1000,
	separator = " · ",
	marker = "› ",
	main = "main",
	heading = "",
	rail = { row = "", last = "" },
	parts = { "label", "status", "shown", "detail" },
	icons = {
		running = "•",
		starting = "·",
		stopping = "◌",
		waiting = "?",
		succeeded = "✓",
		failed = "×",
		stopped = "■",
	},
	interval_ms = 100,
	output = { first = "  ", rest = "  " },
	words = {
		to_open = "to open",
		open = "open",
		look = "look",
		stop = "stop",
		back = "back",
		shown = "open",
		scroll = "scroll",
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
		heading = "accent",
		rail = "text.muted",
		icons = {
			running = "success",
			starting = "text.muted",
			stopping = "warning",
			waiting = "warning",
			succeeded = "success",
			failed = "error",
			stopped = "text.muted",
		},
		hint = "text.muted",
		label = "text.primary",
		selected = "accent",
		status = "text.secondary",
		detail = "text.muted",
		title = "accent",
		facts = "text.muted",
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
		-- newest lines below what is shown, of `total`.
		local selected, opened, failure = nil, nil, nil

		local function refresh() mote.ui.request_refresh(VIEW) end

		-- The time of this redraw, and whether an icon on it moves.
		local now, animated = 0, false

		-- The icon of a row in `state`, as a span. Nil for none.
		local function icon_of(row, state)
			if not opts.icons then return nil end
			state = state or row.state or "running"
			local icon = row.icon or opts.icons[state] or opts.icons.running
			if type(icon) == "table" then
				if #icon > 1 then animated = true end
				icon = icon[now // opts.interval_ms % math.max(#icon, 1) + 1]
			end
			if not icon or icon == "" then return nil end
			return { text = icon, token = (tokens.icons or {})[state] or row.token or tokens.status }
		end

		-- Ask for the next redraw: soon while an icon moves.
		local function tick()
			local wait = opts.refresh_ms
			if animated then wait = math.min(wait, opts.interval_ms - now % opts.interval_ms) end
			mote.ui.request_refresh(VIEW, wait)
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
				local count = counts[one]
				if not count then
					count = { n = 0, plural = entry.row.plural or one .. "s", entry = entry }
					counts[one] = count
					order[#order + 1] = one
				end
				count.n = count.n + 1
				-- One that is not just running speaks for its kind.
				if (count.entry.row.state or "running") == "running" then count.entry = entry end
			end
			local spans = {}
			for _, one in ipairs(order) do
				local count = counts[one]
				if #spans > 0 then spans[#spans + 1] = { text = separator, token = tokens.summary } end
				local icon = count.entry.key ~= "main" and icon_of(count.entry.row)
				if icon then
					icon.text = icon.text .. " "
					spans[#spans + 1] = icon
				end
				spans[#spans + 1] = {
					text = count.n .. " " .. (count.n == 1 and one or count.plural),
					token = tokens.summary,
				}
			end
			if opts.hints and opts.keys.open[1] then
				spans[#spans + 1] =
					{ text = separator .. opts.keys.open[1] .. " " .. words.to_open, token = tokens.hint }
			end
			return { spans = spans }
		end

		-- One row of the list. `icon` is its own, padded to `cells`.
		local function line(entry, chosen, rail, icon, cells)
			local row = entry.row
			local spans = {
				{
					text = chosen and opts.marker or (" "):rep(mote.ui.display_width(opts.marker)),
					token = tokens.selected,
				},
			}
			local function add(text, token)
				if text ~= "" then spans[#spans + 1] = { text = text, token = token } end
			end
			add(rail, tokens.rail)
			add(("  "):rep(entry.depth), tokens.label)
			if cells > 0 then
				local text = icon and icon.text or ""
				add(text .. (" "):rep(cells - mote.ui.display_width(text) + 1), icon and icon.token or tokens.label)
			end
			local parts = {
				label = { row.label, row.label_token or chosen and tokens.selected or tokens.label },
				status = row.status and { row.status, row.token or tokens.status },
				shown = row.session and row.session == mote.session.shown() and { words.shown, tokens.selected },
				detail = row.detail and { row.detail, tokens.detail },
			}
			local first = true
			for _, name in ipairs(opts.parts) do
				if parts[name] then
					add((first and "" or separator) .. parts[name][1], parts[name][2])
					first = false
				end
			end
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
			local last = math.min(#rows, first + opts.max_rows - 1)
			local icons, cells = {}, 0
			for i = first, last do
				if rows[i].key ~= "main" then icons[i] = icon_of(rows[i].row) end
				if icons[i] then cells = math.max(cells, mote.ui.display_width(icons[i].text)) end
			end
			local lines = {}
			if opts.heading ~= "" then lines[1] = fitted({ { text = opts.heading, token = tokens.heading } }, width) end
			for i = first, last do
				local rail = i == #rows and opts.rail.last or opts.rail.row
				local node = fitted(line(rows[i], i == index, rail, icons[i], cells), width)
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

		-- One line of output as rows that fit, and no more than there is room for.
		local function wrapped(text, width)
			local rows, row = {}, ""
			if mote.ui.display_width(text) <= width then return { text } end
			text = mote.ui.truncate_text(text, width * opts.inspect_rows)
			if not utf8.len(text) then return { text } end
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

		local function inspection(width)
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

			local head = { { text = found.title or opened.row.label, token = tokens.title } }
			local icon = icon_of(opened.row, found.state)
			if icon then
				icon.text = icon.text .. " "
				table.insert(head, 1, icon)
			end
			if found.status then
				head[#head + 1] = { text = separator .. found.status, token = found.token or tokens.status }
			end
			local lines = { fitted(head, width) }
			local facts = {}
			for _, fact in ipairs(found.facts or {}) do
				facts[#facts + 1] = fact
			end
			if #facts > 0 then
				lines[2] = fitted({ { text = table.concat(facts, separator), token = tokens.facts } }, width)
			end

			-- From the newest line up, until the rows are full.
			local token, body, shown = ok and tokens.output or tokens.error, {}, 0
			local first, rest = opts.output.first, opts.output.rest
			local room = math.max(1, width - math.max(mote.ui.display_width(first), mote.ui.display_width(rest)))
			for index = #found.lines, 1, -1 do
				local rows = wrapped(found.lines[index], room)
				if shown > 0 and #body + #rows > opts.inspect_rows then break end
				for at = math.min(#rows, opts.inspect_rows), 1, -1 do
					table.insert(body, 1, rows[at])
				end
				shown = shown + 1
			end
			opened.shown = shown
			if #body == 0 then
				body[1], token = words.empty, tokens.hint
			end
			for index, text in ipairs(body) do
				lines[#lines + 1] = fitted({
					{ text = index == 1 and first or rest, token = tokens.hint },
					{ text = text, token = token },
				}, width)
			end

			local parts, bottom = {}, total - opened.skip
			if shown < total then
				parts[1] = words.lines:format(bottom - shown + 1, bottom, total)
				parts[2] = ("%s/%s %s"):format(opts.keys.up, opts.keys.down, words.scroll)
			end
			if opened.row.stop then parts[#parts + 1] = opts.keys.stop .. " " .. words.stop end
			parts[#parts + 1] = opts.keys.close .. " " .. words.back
			lines[#lines + 1] = hint(parts, width)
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
			opened.row = {
				label = opened.row.label,
				inspect = opened.row.inspect,
				icon = opened.row.icon,
				state = opened.row.state,
			}
		end

		mote.ui.register_view({
			id = VIEW,
			area = opts.area,
			focusable = true,
			when = "always",
			render = function(outer)
				refresh_options()
				return restyle.in_margin(mote, opts.margin, outer, function(ctx)
					failure, now, animated = nil, ctx.now_ms, false
					local rows = collect()
					if not ctx.focused then opened = nil end
					-- It is about the open session. Its key still opens it, for the way
					-- back or to another one.
					if ctx.shown and not ctx.focused then return nil end
					if opened then
						follow(rows)
						local out = { lines = inspection(ctx.width), selected = opened.key }
						tick()
						if opts.render then out = opts.render(rows, ctx, out) end
						return out
					end
					if #rows == 0 then
						if not failure then return nil end
						return { lines = { fitted({ { text = failure, token = tokens.error } }, ctx.width) } }
					end
					current(rows)
					local lines
					if not ctx.focused then
						lines = { summary(rows) }
					else
						lines = roster(rows, ctx.width)
					end
					tick()
					local out = { lines = lines, selected = selected }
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
				if opened then return scroll(step) end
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
		local function bind(name, key, run) mote.ui.register_action(name, run, { view = VIEW, shortcut = key }) end
		bind("up", opts.keys.up, move(-1))
		bind("down", opts.keys.down, move(1))
		bind("page-up", opts.keys.page_up, function()
			if opened then scroll(-math.max(1, (opened.shown or 1) - 1)) end
		end)
		bind("page-down", opts.keys.page_down, function()
			if opened then scroll(math.max(1, (opened.shown or 1) - 1)) end
		end)
		bind("inspect", opts.keys.inspect, function(ctx)
			if opened then return end
			local entry = target(ctx)
			if entry and entry.row.open then
				local ok, err = pcall(entry.row.open)
				if ok then return { focus = "composer" } end
				mote.ui.notify(tostring(err):match("^[^\n]*"), { level = "error" })
				return refresh()
			end
			if entry and entry.row.inspect then opened = { key = entry.key, row = entry.row, skip = 0 } end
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
			if opened then
				opened = nil
				refresh()
				if #collect() > 0 then return end
			end
			return { focus = "composer" }
		end)

		mote.on("dock.changed", refresh)
		mote.extensions.export("rows", collect)
	end,
}
