-- A question in the terminal of a real session.

-- Without the time in which a new question ignores Enter.
local QUICK = "{ 'mote.ask', opts = { guard_ms = 0 } }"

local CACHE = {
	question = "Where should it keep the cache?",
	name = "Cache",
	options = {
		{ label = "In memory", description = "Fast" },
		{ label = "On disk", description = "Survives a restart" },
	},
}
local PARTS = {
	question = "Which parts?",
	name = "Parts",
	multiple = true,
	options = { { label = "Parser" }, { label = "Store" }, { label = "Terminal" } },
}

local function start(plugins)
	local s = open({ plugins = plugins or QUICK })
	return s, s:terminal()
end

-- Ask, do `act` when the first question shows, and return what the model gets.
local function answered(s, t, questions, act)
	local count = #s:requests()
	local id = s:expect_call("ask", { questions = questions })
	s:expect_answers(1)
	t:send("go")
	-- With its mark: the row of the running call has the same words.
	local first = "? " .. questions[1].question
	t:shows(first)
	-- The timer of `guard_ms` ends with the next frame.
	t:handled()
	act()
	s:settled_after(count + 2)
	t:hides(first)
	local text, status = s:result(id)
	eq(status, "succeeded", text)
	return text
end

test("an option is chosen with the arrows or by its number", function()
	local s, t = start()
	eq(
		answered(s, t, { CACHE }, function()
			t:shows({
				"? Where should it keep the cache?",
				"  ▸ 1 In memory  Fast",
				"    2 On disk    Survives a restart",
				"      Type your own answer",
				"enter answer",
			}, { "space check", "1 of" })
			t:press("down")
			t:shows("▸ 2 On disk")
			t:press("down", "up", "enter")
		end),
		"Cache: On disk"
	)
	eq(answered(s, t, { CACHE }, function() t:send("2") end), "Cache: On disk")
end)

test("what the user types is an answer and a command is not", function()
	local s, t = start()
	eq(
		answered(s, t, { CACHE }, function()
			t:send("/nothing-like-this")
			t:printed("nothing-like-this")
			t:shows("? Where should it")
			t:press("ctrl+u")
			t:send("3 of them, on tape")
		end),
		"Cache: 3 of them, on tape (in the user's own words)"
	)
	eq(
		answered(s, t, { { question = "What is it called?", name = "Name" } }, function()
			t:shows({ "▸ ‸Type your answer", "  enter answer · esc skip" }, { "select", "own" })
			t:press("enter")
			t:send("Mote")
		end),
		"Name: Mote (in the user's own words)"
	)
end)

test("several questions come in order, with a way back", function()
	local s, t = start()
	eq(
		answered(s, t, { CACHE, PARTS }, function()
			t:shows("1 of 2", "back")
			t:press("enter")
			t:shows({ "✓ Cache · In memory", "Which parts?", "2 of 2", "← back" })
			t:press("left")
			t:shows("▸ 1 In memory", "✓ Cache")
			t:send("on tape")
			t:shows("✓ Cache · on tape")
			t:press("left")
			t:shows("▸   on tape‸", "✓ Cache")
			t:press("ctrl+u", "down", "enter")
			t:shows({ "✓ Cache · On disk", "space check" })
			t:press("space", "down", "down", "space")
			t:shows({ "◉ 1 Parser", "○ 2 Store", "◉ 3 Terminal" })
			t:send("and the docs")
		end),
		"Cache: On disk\nParts: Parser; Terminal; and the docs (in the user's own words)"
	)
	eq(answered(s, t, { PARTS }, function() t:send("1, 3") end), "Parts: Parser; Terminal")
end)

test("Escape closes it and the turn goes on", function()
	local s, t = start()
	local text = answered(s, t, { CACHE, PARTS }, function() t:press("escape") end)
	eq(text:find("The user closed the question without an answer.", 1, true), 1, text)
	eq(
		answered(s, t, { CACHE, PARTS }, function()
			t:press("enter")
			t:shows("Which parts?")
			t:press("escape")
		end),
		"Cache: In memory\nThe user closed the rest without an answer."
	)
end)

test("stopping the turn takes the question away", function()
	local s, t = start()
	s:expect_call("ask", { questions = { CACHE } })
	t:send("go")
	t:shows("? Where should it")
	t:press("interrupt")
	t:hides("? Where should it")
	s:idle()
	-- Nothing is left behind that would hold up the next one.
	eq(answered(s, t, { CACHE }, function() t:press("enter") end), "Cache: In memory")
end)

test("a new question ignores Enter for a moment", function()
	local s = open({ plugins = "{ 'mote.ask', opts = { guard_ms = 600 } }" })
	local t = s:terminal_with_clock()
	eq(
		answered(s, t, { CACHE }, function()
			t:press("enter", "down")
			t:shows("▸ 2 On disk")
			t:advance(599)
			t:handled()
			t:press("enter")
			t:handled()
			t:shows("▸ 2 On disk")
			t:advance(1)
			t:handled()
			t:press("enter")
		end),
		"Cache: On disk"
	)
end)

test("it works with the queue, the history and Vim", function()
	local s, t = start(QUICK .. ", 'mote.queue', 'mote.history', 'mote.vim', 'mote.widgets', 'mote.activity'")
	eq(
		answered(s, t, { CACHE }, function()
			t:press("up", "up")
			t:shows({ "waiting for you", "▸ 2 On disk" }, "Prompt history")
			t:press("enter")
		end),
		"Cache: On disk"
	)
	eq(
		answered(s, t, { PARTS }, function()
			t:press("space")
			t:shows("◉ 1 Parser")
			t:send("not the store")
		end),
		"Parts: Parser; not the store (in the user's own words)"
	)
end)

test("the terminal hears that the turn waits for an answer", function()
	local s, t = start()
	local heard = { "idle" }
	local function reports(...)
		for _, status in ipairs({ ... }) do
			heard[#heard + 1] = status
		end
		t:reported(table.unpack(heard))
	end
	t:reported("idle")
	for _, key in ipairs({ "enter", "escape" }) do
		answered(s, t, { CACHE }, function()
			reports("working", "question")
			t:press(key)
		end)
		reports("working", "done")
		-- The next key says that the result was seen.
		t:press("left")
		reports("idle")
	end
	s:expect_call("ask", { questions = { CACHE } })
	t:send("go")
	reports("working", "question")
	t:press("interrupt")
	s:idle()
	t:printed("interrupted")
	t:close()
	-- The question may go before the turn does.
	local ok = pcall(reports, "idle", "clear")
	if not ok then
		heard[#heard - 1], heard[#heard] = "working", "idle"
		reports("clear")
	end
end)

test("the tool exists only with a terminal", function()
	local s = open({ plugins = QUICK })
	local text, status = s:call("ask", { questions = { CACHE } })
	eq(status ~= "succeeded", true)
	lacks(text, "Cache")
end)

test("another plugin can ask and a user can draw it", function()
	local s = open({
		init = [[mote.tools.register_check('shell', function(ctx)
			local result = mote.extensions.get('mote.ask', 'ask')({ questions = { {
				question = 'Run ' .. ctx.tool.args.command .. '?', options = { 'Yes', 'No' } } } })
			local answer = result.answers[1]
			if not answer or answer.chosen[1] ~= 'Yes' then return { rejected = true, content = 'the user said no' } end
		end)]],
		plugins = [[{ 'mote.ask', opts = { guard_ms = 0, widget = { mark = '¿ ', hint = false,
			render = function(shown, ctx, default)
				default.lines[#default.lines + 1] = { text = shown.index .. ' von ' .. shown.count }
				return default
			end } } }]],
	})
	local t = s:terminal()
	for index, case in ipairs({ { { "enter" }, "succeeded" }, { { "down", "enter" }, "rejected" } }) do
		local id = s:expect_call("shell", { command = "true" })
		s:expect_answers(1)
		t:send("go")
		t:shows({ "¿ Run true?", "1 von 1" }, "esc skip")
		t:handled()
		t:press(table.unpack(case[1]))
		s:settled_after(2 * index)
		t:hides("¿ Run true?")
		eq(select(2, s:result(id)), case[2])
	end
end)

-- The rows of the question, without those around it.
local function question(live)
	local rows, inside = {}, false
	for row in live:gmatch("[^\n]+") do
		inside = (inside or row:find("? Which layout?", 1, true) ~= nil) and not row:find("esc skip", 1, true)
		if inside then rows[#rows + 1] = row end
	end
	return rows
end

local long = {}
for row = 1, 20 do
	long[row] = "row " .. row
end
local LAYOUTS = {
	question = "Which layout?",
	name = "Layout",
	options = {
		{
			label = "Split",
			description = "Files stay in view",
			preview = "```text\n+--+-----+\n|a\t| b |\n+--+-----+\n```",
		},
		{ label = "Long", preview = table.concat(long, "\n") },
		{ label = "Plain" },
	},
}

-- The terminal of these tests has 90 columns.
for beside, where in pairs({ [90] = "beside", [91] = "below" }) do
	test("a preview is " .. where .. " the options and keeps its size", function()
		local s, t = start(([[{ 'mote.ask', opts = { guard_ms = 0, widget = { margin = 0,
			preview = { beside = %d, max_rows = 4 } } } }]]):format(beside))
		local text = answered(s, t, { LAYOUTS }, function()
			local live = t:shows({ "+--+-----+", "│ |a    | b |" }, "```")
			local first = question(live)
			eq(first[2]:find("Split", 1, true) ~= nil and first[2]:find("╭", 1, true) ~= nil, where == "beside", live)
			t:press("down")
			live = t:shows({ "17 more rows", "│ row 3" }, "row 4 ")
			local second = question(live)
			t:press("down")
			local third = question(t:shows("no preview"))
			-- The composer stays where it is.
			eq({ #first, #second }, { #third, #third })
			for _, rows in ipairs({ first, second, third }) do
				local edge
				for _, row in ipairs(rows) do
					eq(utf8.len(row) <= 90, true, row)
					if row:find("╭", 1, true) or row:find("╰", 1, true) or row:find("│", 1, true) then
						edge = edge or utf8.len(row)
						eq(utf8.len(row), edge, "the box is straight")
					end
				end
			end
			t:press("enter")
		end)
		eq(text, "Layout: Plain", "the model wrote the preview itself")
	end)
end

test("previews can be off", function()
	local s, t = start("{ 'mote.ask', opts = { guard_ms = 0, widget = { preview = false } } }")
	answered(s, t, { LAYOUTS }, function()
		t:shows("1 Split", { "+--+", "╭" })
		t:press("enter")
	end)
end)

-- The column on screen where `text` starts.
local function column_of(rows, text)
	for row in (rows .. "\n"):gmatch("(.-)\n") do
		local at = row:find(text, 1, true)
		if at then return utf8.len(row:sub(1, at - 1)) end
	end
	error(("no %q in\n%s"):format(text, rows))
end

test("the text of the user's own row starts where the labels do", function()
	for _, look in ipairs({ "mote", "codex", "claude-code" }) do
		for _, numbers in ipairs({ true, false }) do
			local s, t = start(
				("{ 'mote.ask', opts = { guard_ms = 0, widget = { numbers = %s } } }, "):format(numbers)
					.. ("{ 'mote.ui.presets', opts = { preset = '%s' } }"):format(look)
			)
			for _, case in ipairs({ { CACHE, "In memory" }, { PARTS, "Parser" } }) do
				local question, label = case[1], case[2]
				local about = ("%s, numbers %s, %s"):format(look, numbers, question.name)
				-- Each look has a mark of its own, so not `answered`.
				local count = #s:requests()
				s:expect_call("ask", { questions = { question } })
				s:expect_answers(1)
				t:send("go")
				t:shows({ question.question, label })
				t:handled()
				-- Up from the first option is the row for the user's own words.
				t:press("up")
				local rows = t:shows("‸Type your own answer")
				eq(column_of(rows, "‸"), column_of(rows, label), about)
				t:paste("xyz")
				rows = t:shows("xyz‸")
				eq(column_of(rows, "xyz"), column_of(rows, label), about)
				t:press("escape")
				s:settled_after(count + 2)
				t:hides("Type your")
			end
		end
	end
end)

test("it takes the place of the composer and gives the draft back", function()
	local s, t = start()
	-- The turn starts with the draft in place, so not by typing.
	s:expect_call("shell", { command = "while [ ! -e done ]; do sleep 0.02; done" })
	local id = s:expect_call("ask", { questions = { CACHE } })
	s:expect_answers(1)
	t:send("go")
	s:until_asked(1)
	t:paste("half a message")
	t:press("left", "left")
	t:shows("half a messa‸ge")
	eq(t:cursor(), "default")
	s:write_file("done", "")
	t:shows({ "▸ 1 In memory", "Type your own answer" }, "half a")
	t:handled()
	eq(t:cursor(), nil, "the keys act on the options")
	-- Up from the first option is the row for the user's own words.
	t:press("up", "enter")
	t:shows({ "▸   ‸Type your own answer", "  1 In memory" })
	eq(t:cursor(), "default")
	t:press("down")
	t:shows("▸ 1 In memory", "‸")
	eq(t:cursor(), nil)
	-- Typing from an option goes into the row of the user's own words.
	t:paste("on tape")
	t:shows({ "▸   on tape‸", "    1 In memory" }, { "select", "▸ 1" })
	eq(t:cursor(), "default")
	t:press("escape")
	s:settled_after(3)
	eq(s:result(id):find("The user closed", 1, true), 1)
	t:shows("half a messa‸ge", { "on tape", "own answer" })
end)
