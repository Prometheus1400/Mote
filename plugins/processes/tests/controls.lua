-- What the user can do about processes, with a dock or without.

local PROCESSES = "'mote.processes', 'mote.line'"

local function start(plugins)
	local s = open({ plugins = plugins or PROCESSES })
	return s, s:terminal()
end

local function run(s, command)
	local text, status = s:call("process", { action = "start", name = "web", command = command, wait_seconds = 0 })
	eq(status, "succeeded", text)
end

test("without a dock the footer counts what runs, and /ps stops it", function()
	local s, t = start()
	t:hides("process")
	run(s, "echo listening; sleep 30")
	t:shows("1 process · /ps")

	t:send("/ps")
	t:shows({ "Processes", "web (p1)", "running", "listening" })
	t:press("enter")
	t:shows({ "Stop", "Back" })
	t:press("down", "enter")
	t:shows({ "Processes", "web (p1)" })
	t:press("enter")
	t:shows("Stop")
	t:press("enter")
	t:hides("1 process")
	-- The agent reads it with the next prompt.
	s:turn("next")
	eq(s:message("stopped"), "The user stopped process web (p1).")
	t:send("/ps")
	t:shows({ "web (p1)", "stopped" })
end)

test("/ps says when there is nothing", function()
	local _, t = start()
	t:send("/ps")
	t:shows("no processes")
end)

test("with a dock the footer leaves the processes to it", function()
	local s, t = start(PROCESSES .. ", 'mote.dock'")
	run(s, "sleep 30")
	t:shows("1 process · down to open")
	t:hides("/ps")
end)

test("the footer item and the command can be changed or left out", function()
	local s, t =
		start("{ 'mote.processes', opts = { command = 'jobs', line = { words = { one = 'job: %d' } } } }, 'mote.line'")
	run(s, "sleep 30")
	t:shows("job: 1 · /jobs")

	s, t = start("{ 'mote.processes', opts = { command = false, line = false } }, 'mote.line'")
	run(s, "sleep 30")
	t:handled()
	t:hides("process")
end)

test("/ps works while a turn runs", function()
	local s, t = start()
	run(s, "sleep 30")
	s:expect_call("shell", { command = "while [ ! -e done ]; do sleep 0.02; done" })
	s:expect_answers(1)
	t:send("go")
	s:until_asked(1)
	t:send("/ps")
	t:shows({ "Processes", "web (p1)" })
	t:press("escape")
	s:write_file("done", "")
	s:settled_after(2)
end)
