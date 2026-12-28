-- The dock with the processes in it.

test("the dock lists, opens and stops a process", function()
	local s =
		open({ plugins = "{ 'mote.processes', opts = { grace_ms = 0 } }, { 'mote.dock', opts = { marker = '> ' } }" })
	local t = s:terminal()
	t:handled()
	t:hides("process")
	for _, name in ipairs({ "one", "two" }) do
		s:call("process", { action = "start", name = name, command = ("echo from %s; sleep 60"):format(name) })
	end
	t:shows("2 processes · down to open")
	t:press("down")
	t:shows({ "> one · running", "enter details · x stop · escape back" })
	t:press("down")
	t:shows("> two · running")
	t:press("enter")
	-- It takes the place of the composer, and the list makes room.
	t:shows(
		{ "Status:  running", "Command: echo from two; sleep 60", "PID:     ", "Output:", "│ from two" },
		{ "> one", "Write a message" }
	)
	t:press("escape")
	t:shows({ "> two · running", "Write a message" }, "Output:")
	t:press("x")
	t:shows("> one", "two ·")
	t:press("x")
	t:hides("> one")
	-- An empty dock gives the keys back.
	t:write("a draft")
	t:shows("a draft")

	-- The agent hears of it with its next turn, and is not woken.
	eq(#s:requests(), 4)
	s:turn("next")
	eq(#s:requests(), 5)
	eq(s:messages(), { "The user stopped process two (p2).", "The user stopped process one (p1)." })
end)

test("the open process scrolls, keeps its place, and stays to show how it ended", function()
	local s = open({
		plugins = "{ 'mote.processes', opts = { grace_ms = 0 } }, { 'mote.dock', opts = { inspect_rows = 3 } }",
	})
	local t = s:terminal()
	s:call("process", {
		action = "start",
		name = "job",
		command = "for i in 1 2 3 4 5 6 7 8; do echo line-$i; done; while [ ! -e more ]; do sleep 0.02; done; "
			.. "echo line-9; while [ ! -e end ]; do sleep 0.02; done; echo "
			.. ("w"):rep(150)
			.. "; exit 3",
	})
	t:shows("1 process")
	t:press("down")
	t:press("enter")
	t:shows({ "line-6", "line-8", "lines 6–8 of 8 · up/down scroll · x stop" }, "line-5")
	t:press("up")
	t:shows({ "line-5", "line-7", "lines 5–7 of 8" }, "line-8")
	s:write_file("more", "")
	t:shows({ "line-5", "line-7", "lines 5–7 of 9" }, "line-8")
	t:press("pageup")
	t:press("pageup")
	t:press("pageup")
	t:shows({ "line-1", "lines 1–3 of 9" }, "line-4")
	t:press("pagedown")
	t:shows("lines 3–5 of 9")
	for _ = 1, 3 do
		t:press("pagedown")
	end
	t:shows({ "line-9", "lines 7–9 of 9" })

	s:expect_answers(1)
	s:write_file("end", "")
	-- A long line takes the rows it needs.
	t:shows({ "Status:  failed with exit code 3", "line-9", "│ www", "lines 9–10 of 10", "escape back" }, "x stop")
	s:message("failed with exit code 3")
	t:press("escape")
	t:hides("line-9")
	t:write("a draft")
	t:shows("a draft")
end)

test("in a low terminal what Enter shows gives up its frame and keeps the keys", function()
	local entries = [[{ name = 'me.job', setup = function()
		mote.extensions.export('dock_rows', function()
			return { { id = 'a', label = 'server', inspect = function()
				local fields = { { label = 'Command', value = 'serve' }, { label = 'PID', value = '4711' } }
				return { status = 'running', fields = fields, lines = { 'request 1', 'request 2' } }
			end } }
		end)
	end },]]
	local p = launch({ plugins = "'mote.dock'", entries = entries, width = 60, height = 7 })
	p:shows("1 task")
	p:press("down")
	p:shows("enter details")
	p:press("enter")
	p:shows({ "Command: serve", "  request 2", "escape back" }, { "Output:", "PID:" })
	p:press("escape")
	p:press("escape")
	p:quit()
end)
