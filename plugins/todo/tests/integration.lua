-- The tool, the widget and the reminder in a real session.

local function todo(session, args, answers)
	local text, status = session:call("todo", args, answers)
	eq(status, "succeeded", text)
	return text
end

test("the model reads the list it changed", function()
	local s = open({ plugins = "'mote.todo'" })
	eq(todo(s, { add = { "Read it", "Write it" } }), "0 of 2 done\n1  open  Read it\n2  open  Write it")
	eq(todo(s, { done = { 1 }, start = { 2 } }), "1 of 2 done\n1  done  Read it\n2  now   Write it")
	eq(todo(s, {}), "1 of 2 done\n1  done  Read it\n2  now   Write it")
end)

test("a call with a mistake fails and changes nothing", function()
	local s = open({ plugins = "'mote.todo'" })
	todo(s, { add = { "Read it" } })
	local text, status = s:call("todo", { done = { 1, 7 } })
	eq(status, "failed")
	has(text, "there is no todo 7")
	eq(todo(s, {}), "0 of 1 done\n1  open  Read it")
end)

for _, store in ipairs({ "sqlite", "jsonl" }) do
	test("the list is that of the session, also after a restart, on " .. store, function()
		local s = open({ plugins = "'mote.todo'", store = store })
		todo(s, { add = { "Read it", "Write it" } })
		local before = s:through()
		todo(s, { done = { 1, 2 } })
		s:restart()
		eq(todo(s, {}), "2 of 2 done\n1  done  Read it\n2  done  Write it")

		-- A fork has the list of then, and what changes there stays there.
		local fork = s:fork(before)
		eq(todo(s, {}), "0 of 2 done\n1  open  Read it\n2  open  Write it")
		todo(s, { remove = { 1 } })
		s:switch("s1")
		eq(todo(s, {}), "2 of 2 done\n1  done  Read it\n2  done  Write it")
		s:switch(fork)
		eq(todo(s, {}), "0 of 1 done\n2  open  Write it")
	end)
end

local function toggled(s, t, full)
	t:press("ctrl+shift+t")
	t:shows("Todo 2/6 · ▸ five", "three")
	t:press("ctrl+shift+t")
	t:shows(full)
end

test("the list is above the composer until the turn after the last one", function()
	local s = open({ plugins = "{ 'mote.todo', opts = { widget = { max_rows = 4 } } }" })
	local t = s:terminal()
	todo(s, { add = { "one", "two", "three", "four", "five", "six" } })
	todo(s, { done = { 1, 2 }, start = { 5 } })
	local full = "Todo 2/6\n│ ○ three\n│ ○ four\n│ ▸ five\n╰ 1 more · 2 done"
	t:shows(full)
	toggled(s, t, full)
	t:reload()
	t:shows(full)
	todo(s, { done = { 3, 4, 5 } })
	t:shows("Todo 5/6\n│ ✓ four\n│ ✓ five\n│ ○ six\n╰ 3 done")
	todo(s, { done = { 6 } })
	t:shows("Todo 6/6")
	s:turn("next")
	t:hides("Todo")
	t:reload()
	t:hides("Todo")
end)

test("a finished list stays through a retry, which is no new message", function()
	local s = open({ plugins = "'mote.todo'" })
	local t = s:terminal()
	todo(s, { add = { "one" } })
	s:expect_call("todo", { done = { 1 } })
	s:expect_failure()
	assert(not pcall(s.run, s, "finish"), "the turn to retry fails")
	t:shows("Todo 1/1")
	s:expect_answers(1)
	s:retry()
	s:idle()
	s:heard()
	-- Long enough to draw again, if the list were to go.
	s:linger(300)
	t:shows("Todo 1/1")
end)

test("a retry is reminded of what the turn before it left", function()
	local s = open({ plugins = "{ 'mote.todo', opts = { remind = true } }" })
	s:expect_call("todo", { add = { "one", "two" } })
	s:expect_failure()
	assert(not pcall(s.run, s, "go"), "the turn to retry fails")
	local before = #s:requests()
	-- The answer, and another one after the reminder.
	s:expect_answers(2)
	s:retry()
	s:idle()
	eq(#s:requests() - before, 2)
end)

test("it reminds once a turn, and only when asked to", function()
	local function reminders(s)
		local requests = s:requests()
		return { #requests, select(2, requests[#requests]:gsub("with todos left", "")) }
	end
	local s = open({ plugins = "'mote.todo'" })
	todo(s, { add = { "Read it" } })
	eq(reminders(s), { 2, 0 })

	s = open({ plugins = "{ 'mote.todo', opts = { remind = true } }" })
	todo(s, { add = { "Read it" } }, 2)
	eq(reminders(s), { 3, 1 })
	s:turn("a question")
	eq(reminders(s)[1], 4, "this turn has not touched the list")
	todo(s, { done = { 1 } })
	eq(reminders(s)[1], 6)

	s = open({
		plugins = "{ 'mote.todo', opts = { remind = function(list) return 'LEFT ' .. list.total - list.done end } }",
	})
	todo(s, { add = { "a", "b" } }, 2)
	has(s:requests()[3], "LEFT 2")
end)

for name, case in pairs({
	["a heading"] = { "heading = 'Mine'", "Mine 0/2\n│ ○ one\n╰ ○ two" },
	["a margin"] = { "margin = { left = 3 }", "   Todo 0/2\n   │ ○ one\n   ╰ ○ two" },
	["a drawing"] = {
		"render = function(list) return { text = ('%d left of %d'):format(list.total - list.done, list.total) } end",
		"2 left of 2",
	},
}) do
	test("the user chooses " .. name, function()
		local s = open({ plugins = "{ 'mote.todo', opts = { widget = { " .. case[1] .. " } } }" })
		local t = s:terminal()
		todo(s, { add = { "one", "two" } })
		t:shows(case[2])
	end)
end

test("a look can turn the list off, and another brings it back", function()
	local s = open({
		plugins = [[{ 'mote.todo' }, { 'mote.ui.presets', opts = { looks = {
			bare = function() return { todo = { widget = false } } end,
		} } }]],
	})
	local t = s:terminal()
	local text, status = s:call("todo", { add = { "Read it" } })
	eq(status, "succeeded", text)
	t:shows("○ Read it")
	t:send("/preset bare")
	t:hides("○ Read it")
	t:press("ctrl+shift+t")
	t:handled()
	t:send("/preset mote")
	t:shows("○ Read it")
end)
