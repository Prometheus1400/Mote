-- mote.dashboard: what an empty new session shows above the composer, with
-- items from any plugin. See README.md for the options and types.lua for the
-- types.

local restyle = require("bundled.look")

local DEFAULTS = {
	rows = { "logo", "title", "cwd", "branch", "model", "*", "", "hints" },
	-- The particle mark in half blocks, which are square.
	logo = { "     ███", "     ▀▀▀", "  ██    ", "▄       " },
	logo_beside = 3,
	mark = "",
	title = "Mote",
	version = " %s",
	no_model = "none connected",
	labels = { cwd = "cwd", branch = "branch", model = "model" },
	gap = 2,
	hints = {
		{ "/login", "connect a model", when = "no_model" },
		{ "/model", "choose model", when = "model" },
		{ "/help", "commands" },
	},
	stacked = false,
	separator = "   ",
	frame = false,
	margin = nil,
	items = {},
	tokens = {
		mark = "accent",
		title = "accent",
		version = "text.muted",
		logo = "accent",
		label = "text.muted",
		value = "text.secondary",
		model = "text.primary",
		missing = "text.muted",
		command = "accent",
		hint = "text.muted",
		frame = "text.muted",
		error = "error",
	},
	render = nil,
}

-- Columns a path needs beside the logo to say anything.
local PATH_ROOM = 16

-- A fact on one row, or nil without one.
local function fact(value)
	if type(value) ~= "string" then return nil end
	local text = mote.ui.strip_ansi(value):gsub("[%c%s]+", " "):match("^ ?(.-) ?$")
	return text ~= "" and text or nil
end

-- What an item or a `render` returned, as spans.
local function spans_of(content, token)
	if not content or content == "" then return {} end
	if type(content) == "string" then content = { text = content } end
	local out = {}
	for index, span in ipairs(content.spans or { content }) do
		if type(span) == "string" then span = { text = span } end
		out[index] = {
			text = (span.text or ""):gsub("[\r\n\t]", " "),
			token = span.token or token,
			attributes = span.attributes,
		}
	end
	return out
end

-- A path says more at its end, so that is what stays.
local function path(text, width)
	local home = mote.env.home()
	if home and home ~= "" and (text .. "/"):sub(1, #home + 1) == home .. "/" then text = "~" .. text:sub(#home + 1) end
	if mote.ui.display_width(text) <= width then return text end
	while text ~= "" and mote.ui.display_width(text) >= width do
		text = text:sub(utf8.offset(text, 2) or #text + 1)
	end
	return "…" .. text
end

return {
	setup = function(given)
		local function draw(ctx)
			local opts = restyle.options(mote, "mote.dashboard", DEFAULTS, given)
			local tokens, frame = opts.tokens, opts.frame
			local border = frame and (frame.border or { "╭", "─", "╮", "│", "╰", "╯" })
			local width = math.max(1, ctx.width - (frame and 4 or 0))
			-- What the entry being added has: less beside the logo.
			local space = width

			-- An item is a list of rows. One with a `label` lines up with the
			-- other items that have one.
			local builtin = {}
			function builtin.logo()
				local rows = {}
				for index, text in ipairs(opts.logo or {}) do
					rows[index] = spans_of(text, tokens.logo)
				end
				return { rows = rows }
			end
			function builtin.title()
				local version = fact(ctx.version)
				local spans = { { text = opts.title, token = tokens.title, attributes = { bold = true } } }
				if opts.mark ~= "" then table.insert(spans, 1, { text = opts.mark, token = tokens.mark }) end
				if version and opts.version then
					spans[#spans + 1] = { text = opts.version:format(version), token = tokens.version }
				end
				return { rows = { spans } }
			end
			function builtin.cwd()
				local cwd = fact(ctx.cwd)
				return cwd and { rows = { { { text = cwd, token = tokens.value } } }, path = true }
			end
			function builtin.branch()
				local branch = fact(ctx.branch)
				return branch and { rows = { { { text = branch, token = tokens.value } } } }
			end
			function builtin.model()
				local model, provider = fact(ctx.model), fact(ctx.provider)
				if not model then return { rows = { { { text = opts.no_model, token = tokens.missing } } } } end
				local spans = { { text = model, token = tokens.model } }
				if provider then spans[2] = { text = " · " .. provider, token = tokens.value } end
				return { rows = { spans } }
			end
			function builtin.hints()
				local each, state = {}, fact(ctx.model) and "model" or "no_model"
				for _, hint in ipairs(opts.hints) do
					if not hint.when or hint.when == state then
						each[#each + 1] = {
							{ text = hint[1], token = tokens.command },
							{ text = " " .. hint[2], token = tokens.hint },
						}
					end
				end
				local one = {}
				for index, spans in ipairs(each) do
					if index > 1 then one[#one + 1] = { text = opts.separator, token = tokens.hint } end
					table.move(spans, 1, #spans, #one + 1, one)
				end
				if #each == 0 then return nil end
				return { rows = (opts.stacked or mote.ui.spans_width(one) > space) and each or { one } }
			end

			-- What other plugins offer, in the order of their names.
			local offered, named, failures = {}, {}, {}
			for _, provider in ipairs(mote.extensions.providers("dashboard_items")) do
				local ok, items = pcall(provider.call, ctx)
				if not ok then
					failures[#failures + 1] = ("%s: %s"):format(provider.owner, tostring(items):match("^[^\n]*"))
				end
				for _, item in ipairs(ok and items or {}) do
					offered[#offered + 1] =
						{ owner = provider.owner, name = provider.owner .. "/" .. item.id, item = item }
				end
			end
			for _, entry in ipairs(opts.rows) do
				named[entry] = true
			end

			local blocks = {}
			local function add(name, block)
				local settings = opts.items[name]
				if settings == false or not block then return end
				settings = settings or {}
				local label = settings.label or opts.labels[name] or block.label
				blocks[#blocks + 1] =
					{ rows = block.rows, path = block.path, label = label, settings = settings, logo = name == "logo" }
			end
			local function add_offered(wanted)
				for _, one in ipairs(offered) do
					if
						wanted == one.name
						or wanted == one.owner and not named[one.name]
						or wanted == "*" and not named[one.name] and not named[one.owner]
					then
						local rows = {}
						for index, row in ipairs(one.item.rows or { one.item }) do
							rows[index] = spans_of(row, tokens.value)
						end
						add(one.name, { rows = rows, label = one.item.label })
					end
				end
			end
			local function widest(rows)
				local most = 0
				for _, spans in ipairs(rows) do
					most = math.max(most, mote.ui.spans_width(spans))
				end
				return most
			end
			for _, entry in ipairs(opts.rows) do
				if entry == "" then
					space = width
					blocks[#blocks + 1] = { rows = { {} }, settings = {}, blank = true }
				elseif type(entry) == "function" then
					add("", { rows = { spans_of(entry(ctx), tokens.value) } })
				elseif builtin[entry] then
					local block = builtin[entry]()
					add(entry, block)
					if entry == "logo" and opts.logo_beside and #block.rows > 0 then
						space = math.max(1, width - widest(block.rows) - opts.logo_beside)
					end
				else
					add_offered(entry)
				end
			end
			for _, text in ipairs(failures) do
				add("", { rows = { { { text = text, token = tokens.error } } } })
			end

			local rows, label_width = {}, 0
			for _, block in ipairs(blocks) do
				label_width = math.max(label_width, mote.ui.display_width(block.label or ""))
			end

			-- The logo goes left of the rows after it, up to a blank one, when
			-- they fit there. A path is cut to fit, so it needs only some room.
			local beside
			for index, block in ipairs(blocks) do
				if block.logo and opts.logo_beside and #block.rows > 0 then
					local logo_width = widest(block.rows)
					local room = width - logo_width - opts.logo_beside
					local last = index
					while blocks[last + 1] and not blocks[last + 1].blank and not blocks[last + 1].logo do
						last = last + 1
					end
					local fits = last > index
					for next = index + 1, last do
						local one = blocks[next]
						local lead = one.label and label_width + opts.gap or 0
						fits = fits and lead + (one.path and PATH_ROOM or widest(one.rows)) <= room
					end
					if fits then beside = { first = index, last = last, width = logo_width, room = room } end
					break
				end
			end

			-- The rows of a block, styled, labelled and cut to `room`.
			local function draw_block(block, room, into)
				if block.path then
					local first = block.rows[1][1]
					first.text = path(first.text, math.max(1, room - label_width - opts.gap))
				end
				for index, spans in ipairs(block.rows) do
					local token, render = block.settings.token, block.settings.render
					if render then spans = spans_of(render({ spans = spans }, ctx), tokens.value) end
					for _, span in ipairs(spans) do
						span.token = token or span.token
					end
					if block.label and #spans > 0 then
						local label = index == 1 and block.label or ""
						local pad = (" "):rep(label_width - mote.ui.display_width(label) + opts.gap)
						table.insert(spans, 1, { text = label .. pad, token = tokens.label })
					end
					into[#into + 1] = mote.ui.truncate_spans(spans, room, true)
				end
				return into
			end

			local index = 1
			while index <= #blocks do
				if beside and index == beside.first then
					local mark = draw_block(blocks[index], width, {})
					local text = {}
					for next = index + 1, beside.last do
						draw_block(blocks[next], beside.room, text)
					end
					for row = 1, math.max(#mark, #text) do
						local spans = {}
						table.move(mark[row] or {}, 1, #(mark[row] or {}), 1, spans)
						if text[row] then
							local pad = beside.width + opts.logo_beside - mote.ui.spans_width(spans)
							spans[#spans + 1] = { text = (" "):rep(pad) }
							table.move(text[row], 1, #text[row], #spans + 1, spans)
						end
						rows[#rows + 1] = spans
					end
					index = beside.last + 1
				else
					draw_block(blocks[index], width, rows)
					index = index + 1
				end
			end

			local lines = {}
			if frame then
				local inner = frame.full and width or 0
				for _, spans in ipairs(rows) do
					inner = math.max(inner, mote.ui.spans_width(spans))
				end
				local function edge(left, right)
					return { spans = { { text = left .. border[2]:rep(inner + 2) .. right, token = tokens.frame } } }
				end
				lines[1] = edge(border[1], border[3])
				for _, spans in ipairs(rows) do
					local pad = (" "):rep(inner - mote.ui.spans_width(spans))
					local line = { { text = border[4] .. " ", token = tokens.frame }, table.unpack(spans) }
					line[#line + 1] = { text = pad .. " " .. border[4], token = tokens.frame }
					lines[#lines + 1] = { spans = line }
				end
				lines[#lines + 1] = edge(border[5], border[6])
			else
				for index, spans in ipairs(rows) do
					lines[index] = #spans > 0 and { spans = spans } or { type = "blank" }
				end
			end
			local out = { lines = lines }
			if opts.render then out = opts.render(out, ctx) end
			return out
		end

		mote.ui.register_startup(function(ctx)
			local margin = restyle.options(mote, "mote.dashboard", DEFAULTS, given).margin
			return restyle.in_margin(mote, margin, ctx, draw)
		end)
	end,
}
