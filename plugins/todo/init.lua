-- mote.todo: a list of what is left to do, which the model keeps and you see
-- above the composer. See README.md for the options and types.lua for the types.

local List = require("./list.lua")

local OWNER, VIEW = "mote.todo", "todo"
local RETRY_MS = 1000

local DEFAULTS = {
	about = "Keep a list of what is left to do, which the user sees. Use it for work of three or more steps, or when the "
		.. "user asks for several things, and not for a small task. One call can do several changes: finish a todo, start "
		.. "the next one and add what you found. Mark a todo done as soon as it is, and only if it really is.",
	remind = false,
	key = "ctrl+shift+t",
	widget = {
		max_rows = 8,
		collapsed = false,
		heading = "Todo",
		rail = { row = "│ ", last = "╰ " },
		icons = { done = "✓", active = "▸", open = "○" },
		separator = " · ",
		words = { progress = "%d/%d", done = "%d done", open = "%d more" },
		tokens = {
			heading = "text.secondary", progress = "text.muted", rail = "text.muted", more = "text.muted",
			done_icon = "success", active_icon = "accent", open_icon = "text.muted",
			done = "text.muted", active = "text.primary", open = "text.secondary",
		},
		render = nil,
	},
}

local SCHEMA = {
	type = "object",
	properties = {
		add = {
			type = "array",
			items = { type = "string" },
			description = "Titles of new todos, in the order to do them. Each gets a number, which the result shows",
		},
		before = { type = "integer", description = "add: put them before this todo and not at the end" },
		done = { type = "array", items = { type = "integer" }, description = "Todos that are finished" },
		start = {
			type = "array",
			items = { type = "integer" },
			description = "What you work on now, usually one. It replaces what you worked on before; [] when you pause",
		},
		remove = { type = "array", items = { type = "integer" }, description = "Todos that are no longer needed" },
	},
	additionalProperties = false,
}

-- The user's options over the defaults, one table level at a time.
local function with_defaults(defaults, given)
	if type(defaults) ~= "table" or type(given) ~= "table" then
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

return {
	setup = function(given)
		local opts = with_defaults(DEFAULTS, given)
		-- `known` once the list was read or changed.
		local list, known = List.new(), false
		-- The newest change and the newest one that needs no more saving.
		local revision, written, reported = 0, 0, false
		-- A finished list stays until the next turn starts.
		local seen_finished = false
		local collapsed = nil
		-- The model changed the list in this turn, and was reminded in it.
		local used, reminded = false, false

		local function current()
			if not known then
				local record = mote.history.latest(OWNER, "todo")
				-- It may have changed while the history was read.
				if not known then
					list, known = record and record.entry.payload.todo or list, true
					local done, total = List.count(list)
					seen_finished = done == total
				end
			end
			return list
		end

		local function public()
			local now = current()
			local done, total = List.count(now)
			local items = mote.json.array()
			for index, item in ipairs(now.items) do
				items[index] = { id = item.id, title = item.title, status = item.status }
			end
			return { items = items, done = done, total = total }
		end

		local function refresh() mote.ui.request_refresh(VIEW) end

		-- Save the newest list. Outside a tool call the history takes nothing while
		-- a turn runs, so this tries again until it does. Any other failure stays.
		local function save()
			if written >= revision then return end
			local this = revision
			local ok, err = pcall(mote.history.record_extension, "todo", { todo = list })
			local failure = not ok and mote.errors.of(err)
			local category = failure and failure.category
			if category == "busy" or category == "stale_turn" then
				mote.timers.after("save", RETRY_MS, save)
			elseif category ~= "cancelled" then
				written = math.max(written, this)
				if not ok and not reported then
					mote.ui.notify("The todo list is not saved: " .. (failure and failure.message or tostring(err)), { level = "error" })
				end
				reported = not ok
			end
		end

		local function change(changes)
			local now, touched = List.changed(current(), changes)
			list, revision, seen_finished = now, revision + 1, false
			save()
			refresh()
			mote.emit("todo.changed", public())
			return touched
		end

		mote.register_tool({
			name = "todo",
			description = opts.about,
			display = { label = "todo", describe = require("./describe.lua") },
			schema = SCHEMA,
			execute = function(call)
				local args = call.args or {}
				if next(args) == nil then return List.text(current()) end
				used = true
				local touched = change(args)
				return List.text(list, touched)
			end,
		})

		mote.on("turn_started", function()
			used, reminded = false, false
			local done, total = List.count(list)
			if total > 0 and done == total then
				seen_finished = true
				refresh()
			end
		end)
		mote.on("turn_ended", function()
			if written < revision then mote.timers.after("save", 0, save) end
		end)

		if opts.remind then
			mote.register_check("todo", function()
				if not used or reminded then return nil end
				local now = public()
				if now.done == now.total then return nil end
				local text = "You end your turn with todos left:\n" .. List.text(list, {})
					.. "\nGo on with them, or bring the list up to date. If you wait for the user or for something that runs, end "
					.. "your turn again."
				if type(opts.remind) == "function" then text = opts.remind(now) end
				reminded = text ~= nil
				return text
			end)
		end

		-- ---------------------------------------------------------------
		-- The list above the composer
		-- ---------------------------------------------------------------

		if opts.widget then
			-- The options now: a look can offer some, and the user's win.
			local function style()
				local out, owners = DEFAULTS.widget, {}
				for owner, exports in pairs(mote.extensions.exports()) do
					if type(exports.todo_options) == "function" then owners[#owners + 1] = owner end
				end
				table.sort(owners)
				for _, owner in ipairs(owners) do
					local offered = mote.extensions.get(owner, "todo_options")()
					out = with_defaults(out, offered and offered.widget)
				end
				return with_defaults(out, type(given) == "table" and given.widget or nil)
			end

			-- The items for `room` rows, in order, and how many of the others are
			-- done and not. What is in progress goes first, then what comes next,
			-- then what was finished last.
			local function choose(items, room)
				local chosen, hidden = {}, { done = 0, open = 0, active = 0 }
				local function take(status, from, to, step)
					for index = from, to, step do
						if items[index].status == status then
							if room > 0 then
								chosen[index], room = true, room - 1
							else
								hidden[status] = hidden[status] + 1
							end
						end
					end
				end
				take("active", 1, #items, 1)
				take("open", 1, #items, 1)
				take("done", #items, 1, -1)
				local shown = {}
				for index, item in ipairs(items) do
					if chosen[index] then shown[#shown + 1] = item end
				end
				return shown, hidden.done, hidden.open + hidden.active
			end

			local function draw(ctx)
				local items = list.items
				-- The list is of the open session, and not of one on screen instead.
				if #items == 0 or seen_finished or ctx.shown then return nil end
				local look = style()
				local tokens, words = look.tokens, look.words
				local done, total = List.count(list)
				local lines = {}
				local function add(spans) lines[#lines + 1] = { spans = mote.ui.truncate_spans(spans, ctx.width, true) } end
				local function item_spans(item, before)
					local spans = before
					local icon = look.icons[item.status]
					if icon ~= "" then spans[#spans + 1] = { text = icon .. " ", token = tokens[item.status .. "_icon"] } end
					spans[#spans + 1] = { text = item.title, token = tokens[item.status] }
					return spans
				end
				local function heading()
					local spans = {}
					if look.heading ~= "" then spans[1] = { text = look.heading .. " ", token = tokens.heading } end
					spans[#spans + 1] = { text = words.progress:format(done, total), token = tokens.progress }
					return spans
				end

				local folded = collapsed
				if folded == nil then folded = look.collapsed end
				local room = ctx.height > 0 and ctx.height or math.huge
				if folded or room < 3 then
					local spans, now = heading(), nil
					for _, item in ipairs(items) do
						if item.status == "active" then now = item break end
						if item.status == "open" then now = now or item end
					end
					if now then
						spans[#spans + 1] = { text = look.separator, token = tokens.rail }
						spans = item_spans(now, spans)
					end
					add(spans)
				else
					if look.heading ~= "" then add(heading()) end
					room = math.min(look.max_rows, room - #lines)
					if #items > room then room = math.max(room - 1, 1) end
					local shown, hidden_done, hidden_open = choose(items, room)
					local more = {}
					if hidden_open > 0 then more[1] = words.open:format(hidden_open) end
					if hidden_done > 0 then more[#more + 1] = words.done:format(hidden_done) end
					for index, item in ipairs(shown) do
						local last = index == #shown and #more == 0
						add(item_spans(item, { { text = last and look.rail.last or look.rail.row, token = tokens.rail } }))
					end
					if #more > 0 then
						add({ { text = look.rail.last, token = tokens.rail },
							{ text = table.concat(more, look.separator), token = tokens.more } })
					end
				end
				local out = { lines = lines }
				if look.render then
					ctx.collapsed = folded
					out = look.render(public(), ctx, out)
				end
				return out
			end

			mote.register_view({ id = VIEW, area = "above-composer", render = function(ctx)
				return in_margin(mote, style().margin, ctx, draw)
			end })
			-- A view is drawn without the history, so it shows what is known by then.
			mote.ui.after("load", 0, function()
				current()
				refresh()
			end)
			if opts.key then
				mote.register_action("toggle", function()
					if collapsed == nil then collapsed = style().collapsed end
					collapsed = not collapsed
					refresh()
				end, { scope = "global", shortcut = opts.key })
			end
		end

		mote.register_export("get", public)
		mote.register_export("change", function(changes)
			change(changes)
			return public()
		end)
	end,
}
