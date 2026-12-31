-- The row through a whole turn: its numbers, the call that runs and the wait
-- before another request.

local SEEN = [[{ name = "me.seen", setup = function()
	local tools = {}
	mote.on("activity.changed", function(turn)
		if turn.text and turn.text.tools then tools[#tools + 1] = turn.text.tools end
	end)
	mote.extensions.export("activity_label", function()
		local turn = mote.extensions.get("mote.activity", "get")()
		return turn and turn.call and turn.call.argument == "label.txt" and "waiting" or nil
	end)
	mote.ui.register_view({ id = "seen", area = "above-composer", render = function()
		local turn = mote.extensions.get("mote.activity", "get")()
		-- Its own field, because the order of keys in JSON is not fixed.
		local between = turn ~= nil and turn.step == 1 and #turn.running == 0
		return { text = mote.json.encode({ tools = tools, turn = turn, between = between }) }
	end })
end },]]

local function start(opts, files)
	return open({
		plugins = ("{ 'mote.activity', opts = %s }"):format(opts),
		entries = SEEN,
		files = files,
	})
end

local function row(s, now_ms, width, turn)
	local rows = s:view("activity", { width = width or 80, now_ms = now_ms, data = { turn = turn or {} } })
	local last = rows[#rows]
	eq(#rows, last == "" and 1 or 2)
	eq(utf8.len(last) <= (width or 80), true, last)
	return last
end

-- What the plugin says about the turn now, as JSON.
local function seen(s) return (s:view("seen", {}))[1] end

local function wait_for(s, part)
	s:eventually(function() has(seen(s), part) end)
end

test("the numbers and the time of a turn while it runs and after it", function()
	local s = start("{}", { ["a.txt"] = "body\n" })
	s:expect({
		calls = { { "read", { path = "a.txt" } } },
		usage = { input_tokens = 10000, cached_tokens = 5000, output_tokens = 200 },
	})
	local gate = s:expect({
		text = "done",
		thinking = "thinking is not activity text",
		usage = { input_tokens = 12000, cached_tokens = 11500, output_tokens = 1060 },
		hold = true,
	})
	eq(row(s, 0), "")
	s:start("go")
	s:eventually(function()
		has(seen(s), '"between":true')
		has(seen(s), '"tools":["read"]')
	end)
	eq(row(s, 1000), "⡠  working · 0s · 200 out")
	eq(row(s, 63300), "⡠⠛ working · 1m 02s · 200 out")

	gate:release()
	wait_for(s, '"status":"completed"')
	local elapsed = seen(s):match('"elapsed":"([^"]+)"')
	local full = "22K in · 1.3K out · cache 75% · " .. elapsed
	eq(row(s, 70000), full)
	eq(row(s, 260000), full .. " · 3m ago")
	eq(row(s, 260000, 15), elapsed .. " · 3m ago")
	lacks(seen(s), "thinking is not activity text")
end)

-- With `working.call` the row says what runs, for how long and what waits, and
-- keeps the last call until the next reply.
test("the running call has its own time", function()
	local wait = "until [ -e go ]; do sleep 0.01; done; exit 3"
	local s = start("{ working = { call = { icons = { shell = '$', read = 'R' } } } }")
	s:expect({ calls = { { "shell", { command = wait } }, { "read", { path = "missing.txt" } } } })
	local second = s:expect({ calls = { { "read", { path = "label.txt" } } }, hold = true })
	local last = s:expect({ text = "done", hold = true })
	s:start("go")
	s:eventually(function()
		has(seen(s), '"status":"running"')
		has(seen(s), '"call":{')
	end)
	eq(row(s, 1000), "⡠  0s · $ " .. wait .. " · +1")
	eq(row(s, 5000), " ⠛ 4s · $ " .. wait .. " · 4s · +1")
	eq(row(s, 5000, 32), " ⠛ 4s · $ until [ -e … · 4s · +1", "the command is what gets cut")

	s:write_file("go", "")
	wait_for(s, '"status":"failed"')
	eq(row(s, 6000), "⡀  5s · R missing.txt")
	-- Its time stands still once it is done.
	eq(row(s, 9000), "⠠⠛ 8s · R missing.txt")

	-- What another plugin says comes before the call.
	second:release()
	wait_for(s, '"argument":"label.txt"')
	eq(row(s, 9000), "⠠⠛ waiting · 8s")

	last:release()
	wait_for(s, '"status":"completed"')
	lacks(seen(s), '"call":{')
end)

test("the row shows the arguments of a tool Mote knows nothing about", function()
	local s = start("{ working = { call = true } }")
	-- An unknown name fails at once, and the failed call stays on the row.
	s:expect({ calls = { { "lookup", { query = "retry" } } } })
	local last = s:expect({ text = "done", hold = true })
	s:start("go")
	wait_for(s, '"status":"failed"')
	has(row(s, 1000), 'lookup query="retry"')
	last:release()
	wait_for(s, '"status":"completed"')
end)

test("a wait before another request says why and counts down", function()
	local s = start("{ working = { parts = { 'retry', 'elapsed' } } }")
	s:retry_after(20)
	s:expect_failure({ status = 429, provider = "openai" })
	s:start("go")
	wait_for(s, '"retry":{')
	local function counting(frame, left, elapsed)
		return ("%s working · openai rate limited · retrying in %ds · attempt 2 of 5 · %ds"):format(
			frame,
			left,
			elapsed
		)
	end
	-- The countdown is Mote's own, and gone from the data once it is over.
	local waiting = { retry = { reason = "openai rate limited", attempt = 2, max_attempts = 5, due_ms = 21000 } }
	eq(row(s, 1000, 90, waiting), counting("⡠ ", 20, 0))
	eq(row(s, 16000, 90, waiting), counting("⡀ ", 5, 15))
	eq(row(s, 21000, 90), "⡀  working · 20s")
	s:interrupt(1)
end)
