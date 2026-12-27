-- mote.ask: questions the model asks while it works. A question takes the place
-- of the composer, and the last row is for an answer in your own words. See
-- README.md for the options and types.lua for the types.

local VIEW = "ask"
-- How long to wait for a terminal before the tool is taken to have none.
local TERMINAL_MS = 300
local MAX_QUESTIONS, MAX_OPTIONS = 4, 6
-- Above what other plugins do with the same keys.
local PRIORITY = 10

local DEFAULTS = {
	about = "Ask the user to decide something that you cannot find out yourself and that changes what you do next. Do not ask "
		.. "for permission to go on, or what a look at the code would tell you. Put the option you would take first and say why. "
		.. "The user can also answer in their own words. Give options a preview if one has to see them to compare them. Ask everything you need in one call.",
	guard_ms = 400,
	keys = { up = "up", down = "down", answer = "enter", check = "space", back = "left", skip = "escape" },
	widget = {
		mark = "? ",
		marker = "▸ ",
		indent = "  ",
		numbers = true,
		frame = { top = "", bottom = "", background = "message.userBackground" },
		cursor = "▏",
		preview = { beside = 90, max_rows = 12, border = { "╭", "─", "╮", "│", "╰", "╯" } },
		icons = { answered = "✓", checked = "◉", unchecked = "○" },
		separator = " · ",
		words = {
			progress = "%d of %d", select = "↑/↓ select", check = "space check", answer = "enter answer",
			own = "Type your own answer", open = "Type your answer", back = "← back", skip = "esc skip",
			waiting = "waiting for you", more = "%d more rows", no_preview = "no preview",
		},
		hint = true,
		tokens = {
			mark = "accent", question = "text.primary", answered = "text.muted",
			marker = "accent", selected = "accent", option = "text.primary", description = "text.muted", hint = "text.muted",
			preview = "text.secondary", border = "text.muted", frame = "composer.border",
			text = "text.primary", placeholder = "composer.placeholder",
		},
		render = nil,
	},
}

local SCHEMA = {
	type = "object",
	properties = {
		questions = {
			type = "array",
			minItems = 1,
			maxItems = MAX_QUESTIONS,
			items = {
				type = "object",
				properties = {
					question = { type = "string", description = "The whole question, clear without the conversation" },
					name = { type = "string", description = "What it is about, in one or two words, such as Cache" },
					options = {
						type = "array",
						minItems = 2,
						maxItems = MAX_OPTIONS,
						items = {
							type = "object",
							properties = {
								label = { type = "string", description = "One to five words" },
								description = { type = "string", description = "What it means or costs, in one sentence" },
								preview = {
									type = "string",
									description = "What it looks like, as plain text with line breaks: a mockup, code, a diagram or a config. The user "
										.. "sees that of one option at a time. Best under 60 columns and 12 rows",
								},
							},
							required = { "label" },
							additionalProperties = false,
						},
						description = "Leave it out for a question with an open answer",
					},
					multiple = { type = "boolean", description = "The user may choose several" },
				},
				required = { "question", "name" },
				additionalProperties = false,
			},
		},
	},
	required = { "questions" },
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

local function one_line(text) return (text:gsub("%s+", " "):match("^ ?(.-) ?$")) end

-- A preview without tabs, control characters and the fence around it.
local function preview_of(text)
	if type(text) ~= "string" or not text:find("%S") then return nil end
	text = text:gsub("\r\n?", "\n"):gsub("\t", "    "):gsub("[%z\1-\9\11-\31\127]", ""):gsub("^%s*\n", ""):gsub("%s+$", "")
	return (text:gsub("^```[^\n]*\n(.*)\n```$", "%1"))
end

-- The questions of a call, checked and tidied up.
local function questions_of(spec)
	local out = {}
	for index, given in ipairs(type(spec) == "table" and spec.questions or {}) do
		if type(given.question) ~= "string" or not given.question:find("%S") then error("a question needs a text", 0) end
		local question = {
			question = given.question:match("^%s*(.-)%s*$"),
			name = given.name and one_line(given.name) or "Question " .. index,
			multiple = given.multiple == true, options = {},
		}
		for number, option in ipairs(given.options or {}) do
			if type(option) == "string" then option = { label = option } end
			if type(option.label) ~= "string" or not option.label:find("%S") then error("an option needs a label", 0) end
			question.options[number] = {
				label = one_line(option.label),
				description = option.description and one_line(option.description) or "",
				preview = preview_of(option.preview),
			}
		end
		out[index] = question
	end
	if #out == 0 then error("there is no question", 0) end
	return out
end

-- `text` as rows of at most `width` cells, broken between words where it can.
local function wrap(mote, text, width)
	local rows = {}
	width = math.max(width, 1)
	for line in (text .. "\n"):gmatch("(.-)\n") do
		local row = ""
		for word in line:gmatch("%S+") do
			local joined = row == "" and word or row .. " " .. word
			if mote.ui.display_width(joined) <= width then
				row = joined
			else
				if row ~= "" then rows[#rows + 1] = row end
				row = ""
				for _, code in utf8.codes(word) do
					local letter = utf8.char(code)
					if row ~= "" and mote.ui.display_width(row .. letter) > width then
						rows[#rows + 1] = row
						row = ""
					end
					row = row .. letter
				end
			end
		end
		rows[#rows + 1] = row
	end
	return rows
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
		local terminal = mote.promise()
		mote.ui.after("terminal", 0, function() terminal:resolve() end)

		-- What is on screen: { questions, index, answers, cursor, checked, ready,
		-- result, closed }.
		local open = nil

		local function refresh() mote.ui.request_refresh(VIEW) end

		-- Show question `index`, with the answer it had before. Returns what goes
		-- into the row for the user's own words.
		local function look_at(index)
			local before = open.answers[index]
			open.index, open.cursor, open.checked = index, 1, {}
			for number, option in ipairs(open.questions[index].options) do
				for _, label in ipairs(before and before.chosen or {}) do
					if label == option.label then
						if open.questions[index].multiple then open.checked[number] = true end
						open.cursor = number
					end
				end
			end
			refresh()
			return { draft = before and before.text or "" }
		end

		-- Ask, and wait for the answers. Calls take turns.
		local function ask(spec)
			local mine = { questions = questions_of(spec), answers = {}, result = mote.promise(), closed = mote.promise() }
			if not terminal:value() then error("nobody is at the terminal to answer", 0) end
			while open do open.closed:wait() end
			open = mine
			-- Also when the user stops the turn.
			local _ <close> = setmetatable({}, { __close = function()
				open = nil
				mine.closed:resolve()
				refresh()
				mote.emit("ask.closed", {})
			end })
			look_at(1)
			mote.ui.after("ready", opts.guard_ms, function() mine.ready = true end)
			mote.emit("ask.opened", { questions = mine.questions })
			return mine.result:wait()
		end

		local function finish(skipped)
			local answers = {}
			for index, question in ipairs(open.questions) do
				local answer = open.answers[index]
				if answer then
					answers[#answers + 1] = { question = question.question, name = question.name, chosen = answer.chosen, text = answer.text }
				end
			end
			open.result:resolve({ skipped = skipped, answers = answers })
			return { draft = "" }
		end

		local function answer(chosen, text)
			open.answers[open.index] = { chosen = chosen, text = text }
			if open.index == #open.questions then return finish(false) end
			return look_at(open.index + 1)
		end

		local function labels(numbers)
			local out = {}
			for number, option in ipairs(open.questions[open.index].options) do
				if numbers[number] then out[#out + 1] = option.label end
			end
			return out
		end

		-- "2", or "1, 3" where several can be chosen. Anything else is an
		-- answer in the user's own words.
		local function numbers_in(text)
			local question = open.questions[open.index]
			if not text:find("^[%d%s,]+$") then return nil end
			local numbers, count = {}, 0
			for digits in text:gmatch("%d+") do
				local number = tonumber(digits)
				if not question.options[number] then return nil end
				if not numbers[number] then numbers[number], count = true, count + 1 end
			end
			return (count == 1 or count > 1 and question.multiple) and numbers or nil
		end

		local function text_of(result)
			if result.skipped and #result.answers == 0 then
				return "The user closed the question without an answer. Go on if you can do so safely, or ask in your reply."
			end
			local lines = {}
			for _, item in ipairs(result.answers) do
				local parts = { table.unpack(item.chosen) }
				if item.text then parts[#parts + 1] = item.text .. " (in the user's own words)" end
				lines[#lines + 1] = item.name .. ": " .. table.concat(parts, "; ")
			end
			if result.skipped then lines[#lines + 1] = "The user closed the rest without an answer." end
			return table.concat(lines, "\n")
		end

		mote.register_tool({
			name = "ask",
			description = opts.about,
			display = { label = "ask", describe = require("./describe.lua") },
			schema = SCHEMA,
			execute = function(call) return text_of(ask(call.args)) end,
		})
		mote.register_tool_filter(function(info)
			return info.name ~= "ask" or terminal:wait(TERMINAL_MS) ~= nil
		end)

		-- ---------------------------------------------------------------
		-- The question in place of the composer
		-- ---------------------------------------------------------------

		-- The options now: a look can offer some, and the user's win.
		local function style()
			local out, owners = DEFAULTS.widget, {}
			for owner, exports in pairs(mote.extensions.exports()) do
				if type(exports.ask_options) == "function" then owners[#owners + 1] = owner end
			end
			table.sort(owners)
			for _, owner in ipairs(owners) do
				local offered = mote.extensions.get(owner, "ask_options")()
				out = with_defaults(out, offered and offered.widget)
			end
			return with_defaults(out, type(given) == "table" and given.widget or nil)
		end

		local function draw(ctx, look)
			-- The question is of the open session, and not of one on screen instead.
			if not open or ctx.shown then return nil end
			local question = open.questions[open.index]
			local tokens, words, icons = look.tokens, look.words, look.icons
			local width_of = mote.ui.display_width
			local lines, room = {}, ctx.width
			-- The row after the options is for the user's own words. It has the
			-- cursor as soon as there are some.
			local own = #question.options + 1
			local typing = (ctx.data or {}).draft_empty == false
			local cursor = typing and own or open.cursor
			local function add(spans, option)
				local line = { spans = mote.ui.truncate_spans(spans, room, true) }
				if option then line.key, line.action = tostring(option), "pick" end
				lines[#lines + 1] = line
			end
			local function add_text(text, first, rest, token, option, bold)
				for index, row in ipairs(wrap(mote, text, room - width_of(rest))) do
					local spans = index == 1 and first or { { text = rest } }
					spans[#spans + 1] = { text = row, token = token, bold = bold }
					add(spans, option)
				end
			end

			for index = 1, open.index - 1 do
				local before, parts = open.answers[index], {}
				for _, label in ipairs(before.chosen) do parts[#parts + 1] = label end
				if before.text then parts[#parts + 1] = one_line(before.text) end
				add({
					{ text = icons.answered .. " ", token = tokens.answered },
					{ text = open.questions[index].name .. look.separator .. table.concat(parts, ", "), token = tokens.answered },
				})
			end
			local asked = question.question
			add_text(asked, { { text = look.mark, token = tokens.mark } }, (" "):rep(width_of(look.mark)), tokens.question, nil, true)

			local function start_of(number, option)
				local chosen = number == cursor
				local token = chosen and tokens.selected or tokens.option
				local spans = {
					{ text = look.indent },
					{ text = chosen and look.marker or (" "):rep(width_of(look.marker)), token = tokens.marker },
				}
				if question.multiple then
					spans[#spans + 1] = { text = (open.checked[number] and icons.checked or icons.unchecked) .. " ", token = token }
				end
				if look.numbers then spans[#spans + 1] = { text = number .. " ", token = tokens.description } end
				return spans, { text = option.label, token = token }
			end
			-- Mote draws the text itself, after what every option starts with. The
			-- cursor and the blank after it are as wide as a number.
			local input
			local function add_input()
				local prompt = look.indent .. (cursor == own and look.marker or (" "):rep(width_of(look.marker)))
				if question.multiple then prompt = prompt .. (typing and icons.checked or icons.unchecked) .. " " end
				input = {
					after = #lines,
					prompt = prompt:gsub(" $", ""),
					placeholder = own > 1 and words.own or words.open,
					cursor = cursor == own and look.cursor or " ",
					tokens = {
						prompt = cursor == own and tokens.marker or tokens.option,
						cursor = tokens.marker, text = tokens.text, placeholder = tokens.placeholder,
					},
				}
			end
			-- Descriptions go beside the labels if all of them fit there.
			local column, longest, needed = 0, 0, 0
			for number, option in ipairs(question.options) do
				local spans, label = start_of(number, option)
				needed = math.max(needed, mote.ui.spans_width(spans) + math.max(width_of(label.text), width_of(option.description)))
				spans[#spans + 1] = label
				column = math.max(column, mote.ui.spans_width(spans) + 2)
				longest = math.max(longest, width_of(option.description))
			end

			-- The preview of the option under the cursor, in a box that is as large
			-- as the largest one needs, so that nothing moves with the cursor.
			local boxed = look.preview and look.preview.max_rows > 0
			local previews, tallest, widest = {}, 0, 0
			for number, option in ipairs(question.options) do
				if boxed and option.preview then
					local rows = {}
					for row in (option.preview .. "\n"):gmatch("(.-)\n") do
						rows[#rows + 1] = row
						widest = math.max(widest, width_of(row))
					end
					previews[number], tallest = rows, math.max(tallest, #rows)
				end
			end
			boxed = tallest > 0
			tallest = math.min(tallest, boxed and look.preview.max_rows or 0)
			open.preview_rows = tallest
			for number = 1, boxed and #question.options or 0 do
				local rows = previews[number]
				local note = not rows and words.no_preview or #rows > tallest and words.more:format(#rows - tallest + 1) or ""
				widest = math.max(widest, width_of(note))
			end
			local function box(width)
				local corner, inner = look.preview.border, math.max(math.min(widest, width - 4), 1)
				local rows, side = previews[open.cursor] or {}, { text = look.preview.border[4], token = tokens.border }
				local function edge(left, right)
					return { { text = left .. corner[2]:rep(inner + 2) .. right, token = tokens.border } }
				end
				local out = { edge(corner[1], corner[3]) }
				for index = 1, tallest do
					local text, token = rows[index] or "", tokens.preview
					if #rows == 0 and index == 1 then text, token = words.no_preview, tokens.hint end
					if index == tallest and #rows > tallest then
						text, token = words.more:format(#rows - tallest + 1), tokens.hint
					end
					local cell = mote.ui.pad_spans(mote.ui.truncate_spans({ { text = text, token = token } }, inner, true), inner)
					out[#out + 1] = { side, { text = " " }, table.unpack(cell) }
					table.insert(out[#out], { text = " " })
					table.insert(out[#out], side)
				end
				out[#out + 1] = edge(corner[5], corner[6])
				return out
			end
			local split = boxed and ctx.width >= look.preview.beside
			local first_option = #lines + 1
			if split then
				-- What the options need, as far as the preview leaves it, and never
				-- more than half.
				local spare = math.max(column, ctx.width - widest - 6)
				room = math.min(math.max(math.min(needed, spare), 24), ctx.width // 2)
			end

			local beside = column + longest <= room
			for number, option in ipairs(question.options) do
				local spans, label = start_of(number, option)
				local before = mote.ui.spans_width(spans)
				spans[#spans + 1] = label
				if beside then
					spans[#spans + 1] = { text = (" "):rep(column - mote.ui.spans_width(spans)) }
					spans[#spans + 1] = { text = option.description, token = tokens.description }
					add(spans, number)
				else
					add(spans, number)
					if option.description ~= "" then
						local inset = (" "):rep(before)
						add_text(option.description, { { text = inset } }, inset, tokens.description, number)
					end
				end
			end

			if split then
				local left = room
				room = ctx.width
				for index, row in ipairs(box(ctx.width - left - 2)) do
					local at = first_option + index - 1
					local line = lines[at] or { spans = {} }
					line.spans = mote.ui.pad_spans(line.spans, left + 2)
					for _, span in ipairs(row) do line.spans[#line.spans + 1] = span end
					lines[at] = line
				end
			end
			add_input()
			if boxed and not split then
				local inset = { text = look.indent }
				for _, row in ipairs(box(ctx.width - width_of(look.indent))) do add({ inset, table.unpack(row) }) end
			end

			if look.hint then
				local parts = {}
				if #open.questions > 1 then parts[1] = words.progress:format(open.index, #open.questions) end
				if own > 1 and not typing then
					parts[#parts + 1] = words.select
					if question.multiple then parts[#parts + 1] = words.check end
				end
				parts[#parts + 1] = words.answer
				if open.index > 1 and not typing then parts[#parts + 1] = words.back end
				parts[#parts + 1] = words.skip
				-- Rows end between two keys.
				local row = look.indent
				for index, part in ipairs(parts) do
					local joined = index == 1 and row .. part or row .. look.separator .. part
					if index > 1 and width_of(joined) > ctx.width then
						add({ { text = row, token = tokens.hint } })
						joined = look.indent .. part
					end
					row = joined
				end
				add({ { text = row, token = tokens.hint } })
			end
			local out = { lines = lines, input = input }
			if look.render then
				out = look.render({
					question = question, index = open.index, count = #open.questions,
					cursor = cursor, checked = labels(open.checked),
				}, ctx, out)
			end
			return out
		end

		-- The margin, and the frame around it from side to side.
		local function framed(ctx, look)
			local out = in_margin(mote, look.margin, ctx, function(inner) return draw(inner, look) end)
			if type(out) ~= "table" or not out.lines then return out end
			local frame, lines = look.frame or {}, {}
			local function edge(glyph)
				if not glyph then return end
				lines[#lines + 1] = { text = glyph:rep(ctx.width), token = look.tokens.frame }
			end
			edge(frame.top)
			local above = #lines
			table.move(out.lines, 1, #out.lines, #lines + 1, lines)
			edge(frame.bottom)
			if frame.background then
				for index, line in ipairs(lines) do
					if type(line) == "string" then line = { text = line } end
					line.background = line.background or frame.background
					lines[index] = line
				end
			end
			out.lines = lines
			if out.input then
				local left, right = margins(mote, look.margin)
				out.input = with_defaults({ padding = { left = left, right = right }, background = frame.background or nil }, out.input)
				out.input.after = out.input.after + above
			end
			return out
		end
		mote.register_view({ id = VIEW, area = "composer", render = function(ctx)
			local look = style()
			local out = framed(ctx, look)
			-- In a low terminal the preview makes room for the options.
			local excess = out and out.lines and ctx.height > 0 and #out.lines - ctx.height or 0
			if excess > 0 and look.preview and look.preview.max_rows > 0 then
				local rows = math.min(look.preview.max_rows, open.preview_rows or 0) - excess
				look = with_defaults(look, { preview = { max_rows = math.max(rows, 0) } })
				out = framed(ctx, look)
			end
			return out
		end })

		-- ---------------------------------------------------------------
		-- Keys
		-- ---------------------------------------------------------------

		-- The keys are still those of the composer, so these count only while the
		-- question is on screen, and most of them only while nothing is typed.
		local function bind(name, key, run, ...)
			if not key then return end
			mote.register_action(name, function(ctx)
				if open then return run(ctx) end
			end, { view = VIEW, scope = "global", shortcut = key, priority = PRIORITY, when = { "view_visible", "main", ... } })
		end
		local function step(by)
			return function()
				local count = #open.questions[open.index].options + 1
				open.cursor = (open.cursor - 1 + by) % count + 1
				refresh()
			end
		end
		local function check(number)
			open.checked[number] = not open.checked[number] or nil
			open.cursor = number
			refresh()
		end

		bind("up", opts.keys.up, step(-1), "draft_empty")
		bind("down", opts.keys.down, step(1), "draft_empty")
		bind("check", opts.keys.check, function()
			local question = open.questions[open.index]
			if question.multiple and question.options[open.cursor] then return check(open.cursor) end
			return { draft = " " }
		end, "draft_empty")
		bind("back", opts.keys.back, function()
			if open.index > 1 then return look_at(open.index - 1) end
		end, "draft_empty")
		bind("answer", opts.keys.answer, function()
			-- The question may have come just as the user pressed Enter.
			if not open.ready then return end
			local chosen = labels(open.checked)
			if #chosen == 0 then chosen = labels({ [open.cursor] = true }) end
			if #chosen > 0 then return answer(chosen) end
		end, "draft_empty")
		bind("write", opts.keys.answer, function(ctx)
			if not open.ready then return end
			-- Commands still go to Mote.
			local text = ctx.draft:match("^%s*(.-)%s*$")
			if text:find("^/[%w-]+$") or text:find("^/[%w-]+%s") then return { submit = "send" } end
			if text == "" then return { draft = "" } end
			local numbers = numbers_in(text)
			return answer(labels(numbers or open.checked), not numbers and text or nil)
		end, "draft_present")
		bind("skip", opts.keys.skip, function() return finish(true) end)
		-- A click.
		mote.register_action("pick", function(ctx)
			local number = open and math.tointeger(tonumber(ctx.target_id))
			if not number then return end
			if open.questions[open.index].multiple then return check(number) end
			return answer(labels({ [number] = true }))
		end, { view = VIEW })

		mote.register_export("ask", ask)
		-- For whichever plugin draws the working row, such as mote.activity.
		mote.register_export("activity_label", function() return open and style().words.waiting or nil end)
	end,
}
