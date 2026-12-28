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
	t:shows({ "> one · running", "enter look · x stop · escape back" })
	t:press("down")
	t:shows("> two · running")
	t:press("enter")
	t:shows({ "two · pid ", "  from two" }, "> one")
	t:press("escape")
	t:shows("> two · running")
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
