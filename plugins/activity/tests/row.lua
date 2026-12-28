-- The row for the turn. The events it is built on are tested in Rust.

local function start(opts)
	return open({ plugins = ("{ 'mote.activity', opts = %s }"):format(opts or "{}") })
end

local function row(s, now_ms, width)
	local rows = s:view("activity", { width = width or 80, now_ms = now_ms, data = {} })
	local last = rows[#rows]
	-- The same place during and after a turn, so the composer stays put.
	eq(#rows, last == "" and 1 or 2)
	eq(utf8.len(last) <= (width or 80), true, last)
	return last
end

test("a turn has a row while it runs and a summary after", function()
	local s = start()
	local t = s:terminal()
	eq(row(s, 0), "")
	s:expect_call("shell", { command = "while [ ! -e done ]; do sleep 0.02; done" })
	s:expect_reply("done", { input_tokens = 22000, cached_tokens = 16500, output_tokens = 1260 })
	t:send("go")
	t:shows("shell · ")
	s:write_file("done", "")
	s:settled_after(2)
	t:shows("22K in · 1.3K out · cache 75% · ")
end)

test("the summary gives up parts when it is narrow and says how old it is", function()
	local s = start()
	s:expect_reply("done", { input_tokens = 22000, cached_tokens = 16500, output_tokens = 1260 })
	s:run("go")
	local full = row(s, 70000)
	eq(full:find(" 22K in · 1.3K out · cache 75% · ", 1, true), 1, full)
	eq(row(s, 260000), full .. " · 3m ago")
	local elapsed = full:match("([^ ]+)$")
	eq(row(s, 260000, 15), " " .. elapsed .. " · 3m ago")
end)

test("a failed turn says so, and the user can draw it", function()
	local s = start([[{ separator = " | ", working = false, summary = {
		parts = { "status", "elapsed" },
		render = function(turn, ctx, default)
			return { spans = { { text = "[" .. turn.status .. "] " }, default.spans[1] } }
		end,
	} }]])
	local t = s:terminal()
	s:expect_failure()
	t:send("go")
	t:shows("[failed] failed | ")
end)
