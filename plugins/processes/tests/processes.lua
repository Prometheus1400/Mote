-- The process tool with real commands.

local function start(opts) return open({ plugins = ("{ 'mote.processes', opts = %s }"):format(opts or "{}") }) end

-- A command that waits until the test makes `file`. A process held like this
-- cannot end while a turn runs, so the number of requests is known.
local function until_made(file) return ("while [ ! -e %s ]; do sleep 0.02; done"):format(file) end

test("the agent is told when a process prints or ends", function()
	local s = start("{ grace_ms = 0 }")
	local text, status = s:call("process", {
		action = "start",
		name = "web",
		input = true,
		notify = { log_matches = { { pattern = "ready" } } },
		command = ("echo booting; %s; printf '\\033[32mready\\033[0m on 80\\n'; read line; %s; echo got $line; exit 4"):format(
			until_made("ready"),
			until_made("end")
		),
	})
	eq(status, "succeeded")
	eq(text:find("Process web (p1): running, pid ", 1, true), 1, text)
	s:expect_answers(1)
	s:write_file("ready", "")
	eq(s:message("ready"), 'Process web (p1) printed\n"ready": ready on 80')

	has((s:call("process", { action = "list" })), "p1  web  running")
	eq(select(2, s:call("process", { action = "write", id = "web", text = "hi\n" })), "succeeded")
	s:expect_answers(1)
	s:write_file("end", "")
	local told = s:message("exit code 4")
	eq(told:find("Process web (p1) failed with exit code 4 after ", 1, true), 1, told)
	has(told, "Last output:\nbooting\nready on 80\ngot hi")
	has((s:call("process", { action = "output", id = "p1", containing = "got" })), "Output:\ngot hi")
end)

test("a call that waits reports the end itself", function()
	local s = start("{ max_running = 1 }")
	local function run(command, wait)
		return s:call("process", { action = "start", command = command, wait_seconds = wait })
	end
	local text, status = run("echo no; exit 2", 5)
	eq(status, "failed")
	has(text, "failed with exit code 2")
	has(text, "no")
	text, status = run("echo yes", 5)
	eq(status, "succeeded")
	has(text, "succeeded")

	eq(select(2, run("sleep 30", 0)), "succeeded")
	text, status = run("sleep 30", 0)
	eq(status, "failed")
	has(text, "which is the limit")
	eq((s:call("process", { action = "stop", id = "p3" })), "Process sleep (p3): stopped.")
	text, status = s:call("process", { action = "output", id = "p9" })
	eq(status, "failed")
	has(text, "there is no process p9")
	-- A message that came late would be in this request.
	s:turn("next")
	eq(s:messages(), {})
end)

test("a shell command may not leave something behind", function()
	local s = start()
	for _, command in ipairs({ "sleep 1 &", "nohup sleep 1", "(sleep 1 &) ; true", "true; setsid true" }) do
		local text, status = s:call("shell", { command = command })
		eq(status, "rejected", command)
		has(text, "process tool")
	end
	for _, command in ipairs({
		"true && echo a 2>&1",
		"echo 'Q & A' \"b & c\" d\\&e",
		"sleep 0.01 & sleep 0.01 & wait",
		"echo one >&2; echo two &> /dev/null",
		"cat <<'EOF'\nsalt & pepper\nEOF",
		"true # this & that",
	}) do
		eq(select(2, s:call("shell", { command = command })), "succeeded", command)
	end
end)

test("without the tool, a refused command is told to run in the foreground", function()
	local s = open({
		plugins = "'mote.processes'",
		init = "mote.tools.register_filter(function(tool) return tool.name ~= 'process' end)",
	})
	local text, status = s:call("shell", { command = "sleep 1 &" })
	eq(status, "rejected")
	has(text, "Run it in the foreground")
	lacks(text, "process tool")
end)

test("a refused command names the process tool only where there is one", function()
	local s = open({
		plugins = "'mote.processes'",
		entries = "{ name = 'hide', setup = function() mote.tools.register_filter(function(info) return info.name ~= 'process' end) end },",
	})
	local text, status = s:call("shell", { command = "sleep 1 &" })
	eq(status, "rejected")
	lacks(text, "process tool")
	has(text, "in the foreground")
end)

test("notify decides what the agent hears", function()
	local s = start([[{ grace_ms = 0, notify = function(process, event)
		if process.name == "silent" then return false end
		if process.name == "calm" then return "quiet" end
		return { text = process.name .. " " .. event.kind .. " " .. event.exit.code }
	end }]])
	for name, file in pairs({ silent = "others", calm = "others", loud = "loud" }) do
		s:call("process", { action = "start", name = name, command = until_made(file) })
	end
	s:write_file("others", "")
	repeat
		local running = select(2, s:call("process", { action = "list" }):gsub("running", ""))
	until running == 1
	s:expect_answers(1)
	s:write_file("loud", "")
	eq(s:message("loud"), "loud succeeded 0")
	local all = s:messages()
	eq(#all, 2)
	eq(all[1]:find("^Process calm %(p%d%) succeeded"), 1, all[1])
end)

test("a process whose call was stopped still reports its end", function()
	local s = start()
	local t = s:terminal()
	s:expect_call("process", {
		action = "start",
		name = "job",
		wait_seconds = 60,
		command = ("touch started; %s; echo done"):format(until_made("end")),
	})
	t:send("go")
	s:until_file("started")
	t:press("interrupt")
	s:idle()
	s:expect_answers(1)
	s:write_file("end", "")
	has(s:message("Process job (p1) succeeded"), "Last output:\ndone")
end)

test("the user sees a short heading and the output, and the agent the whole text", function()
	local s = start("{ grace_ms = 0 }")
	local t = s:terminal()
	s:call("process", {
		action = "start",
		name = "web",
		notify = { log_matches = { { pattern = "ready" } } },
		command = ("%s; echo ready on 80; %s; echo port in use; exit 4"):format(until_made("ready"), until_made("end")),
	})
	s:expect_answers(1)
	s:write_file("ready", "")
	t:printed(' ◇ Process web printed "ready"\n   ready on 80')
	s:message("ready")
	s:expect_answers(1)
	s:write_file("end", "")
	-- It may have run for a second or two on a busy computer.
	t:printed("s\n   ready on 80\n   port in use")
	t:printed(" ◇ Process web exited with code 4 after ")
	local told = s:message("exit code 4")
	has(told, "Process web (p1) failed with exit code 4 after ")
	has(told, ".\nLast output:\nready on 80")
end)

test("output is a snapshot even while a process is held", function()
	local s = start("{ grace_ms = 0 }")
	s:call("process", { action = "start", command = until_made("end") })
	local text, status = s:call("process", { action = "output", id = "p1" })
	eq(status, "succeeded")
	has(text, "No output yet.")
	has(text, "Use watches instead of polling.")
	text, status = s:call("process", { action = "output", id = "p1", wait_seconds = 60 })
	eq(status, "failed")
	has(text, "wait_seconds is only for start")
end)

test("regex watches filter streams and repeat; literal watches fire once", function()
	local s = start("{ grace_ms = 0 }")
	local ready = [[^(ready|listening) on \d+$]]
	local text, status = s:call("process", {
		action = "start",
		name = "web",
		command = ("%s; echo ready on 80; echo '[boot]' >&2; echo ready on 81 >&2; %s; echo '[boot]' >&2; echo listening on 82 >&2; %s"):format(
			until_made("first"),
			until_made("second"),
			until_made("end")
		),
		notify = {
			log_matches = {
				{ pattern = ready, mode = "regex", stream = "stderr", ["repeat"] = true },
				{ pattern = "[boot]", on = "context" },
			},
		},
	})
	eq(status, "succeeded", text)
	s:expect_answers(1)
	s:write_file("first", "")
	lacks(s:message("ready on 81"), "ready on 80")
	s:idle()
	s:expect_answers(1)
	s:write_file("second", "")
	has(s:message("listening on 82"), "Process web (p1) printed")
	local boot = 0
	for _, message in ipairs(s:messages()) do
		if message:find('"[boot]": [boot]', 1, true) then boot = boot + 1 end
	end
	eq(boot, 1)
end)

test("update appends, removes, replaces, and clears watches atomically", function()
	local s = start("{ grace_ms = 0 }")
	s:call("process", {
		action = "start",
		command = until_made("end"),
		notify = { log_matches = { { pattern = "first" } } },
	})
	local function update(mode, items)
		return s:call("process", { action = "update", id = "p1", watches = { mode = mode, items = items } })
	end
	local text, status = update("append", { { pattern = "second" } })
	eq(status, "succeeded", text)
	has(text, "2 active watches")
	text, status = update("replace", { { pattern = "replacement" }, { pattern = "(", mode = "regex" } })
	eq(status, "failed")
	has(text:lower(), "regex")
	text, status = update("remove", { { pattern = "first" } })
	eq(status, "succeeded", text)
	has(text, "1 active watches")
	has(text, '"second"')
	lacks(text, '"first"')
	text, status = update("replace", { { pattern = "third" } })
	eq(status, "succeeded", text)
	has(text, '"third"')
	lacks(text, '"second"')
	text, status = update("clear")
	eq(status, "succeeded", text)
	has(text, "0 active watches")
end)

test("per-process attention can silence success and queue failure without waking", function()
	local s = start("{ grace_ms = 0 }")
	for _, job in ipairs({ { "good", 0 }, { "bad", 4 } }) do
		local name, code = job[1], job[2]
		local text, status = s:call("process", {
			action = "start",
			name = name,
			command = ("%s; echo ignore-this; exit %d"):format(until_made("end"), code),
			notify = { exit = "ignore", log_matches = { { pattern = "ignore-this", on = "ignore" } } },
		})
		eq(status, "succeeded", text)
	end
	s:write_file("end", "")
	repeat
		local text = s:call("process", { action = "list" })
	until not text:find("running", 1, true)
	s:turn("next")
	local messages = s:messages()
	eq(#messages, 1)
	has(messages[1], "bad (p2) failed with exit code 4")
end)

test("the prompt explains choosing process and watching output", function()
	local s = start("{ grace_ms = 0 }")
	s:turn("next")
	local prompt = s:requests()[1]
	has(prompt, "Choose `shell` for quick commands")
	has(prompt, "more than about 30 seconds")
	has(prompt, "do not sleep, poll or hold the turn")
	has(prompt, "notify.log_matches")
	has(prompt, "repeat for recurring errors or progress")
	has(prompt, "update instead of restarting")

	local hidden = open({
		plugins = "'mote.processes'",
		entries = "{ name = 'hide', setup = function() mote.tools.register_filter(function(info) return info.name ~= 'process' end) end },",
	})
	hidden:turn("next")
	lacks(hidden:requests()[1], "Choose `shell` for quick commands")
end)
