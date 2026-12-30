local KEY = "ctrl+shift+s"

local function start(opts)
	-- Only the stash is in the footer, so its text is not cut.
	local line = "{ 'mote.line', opts = { lines = { { left = { '*' } } } } }"
	local s = open({ plugins = ("{ 'mote.stash', opts = %s }, %s"):format(opts or "{}", line) })
	return s, s:terminal()
end

test("the key puts text aside, swaps it and takes it back", function()
	local _, t = start()
	t:press(KEY)
	t:paste("first\n  idea")
	t:shows({ "first", "idea" }, "stash")
	t:press(KEY)
	t:shows("stash · first idea", "  idea")

	t:write("second")
	t:press(KEY)
	t:shows({ "stash · second", "first" })
	-- The swap is one step of undo. The stash is not part of it.
	t:press("ctrl+-")
	t:shows("stash · second", "first")

	t:press("ctrl+u", KEY)
	t:shows("second", { "stash", "first" })
end)

test("the command takes it back or discards it", function()
	local _, t = start()
	t:write("an idea")
	t:press(KEY)
	t:shows("stash · an idea")
	t:send("/stash pop")
	t:shows("an idea", "stash")
	t:press(KEY)
	t:shows("stash · an idea")
	t:send("/stash clear")
	t:hides({ "stash", "an idea" })
	t:send("/stash what")
	t:printed("use /stash pop or /stash clear")
end)

for _, store in ipairs({ "sqlite", "jsonl" }) do
	test("what is stashed during a turn is there after a reload and a restart, on " .. store, function()
		local s = open({ plugins = "'mote.stash', 'mote.line'", store = store })
		local t = s:terminal()
		s:expect_call("shell", { command = "while [ ! -e done ]; do sleep 0.02; done" })
		s:expect_answers(1)
		t:send("go")
		s:until_asked(1)
		t:write("for later")
		t:press(KEY)
		t:shows("stash · for later")
		eq(#s:requests(), 1, "the turn still runs")
		s:write_file("done", "")
		s:settled_after(2)
		t:reload()
		t:shows("stash · for later")
		s:restart()
		t = s:terminal()
		t:shows("stash · for later")

		-- It stays gone too, and the model never reads it.
		t:press(KEY)
		t:shows("for later", "stash")
		t:press("ctrl+u")
		t:reload()
		t:press(KEY)
		t:handled()
		t:hides({ "stash", "for later" })
		s:turn("next")
		lacks(table.concat(s:requests()), "for later")
	end)
end

test("its key, words and item can be changed", function()
	local _, t =
		start("{ key = 'ctrl+y', command = 'aside', line = { label = 'kept', separator = ': ', preview_columns = 6 } }")
	t:write("a long idea")
	t:press("ctrl+y")
	t:shows("kept: a lon…", "stash")
	t:send("/aside pop")
	t:shows("a long idea", "kept")

	_, t = start("{ line = { render = function(text) return '[' .. #text .. ']' end } }")
	t:write("four")
	t:press(KEY)
	t:shows("[4]", "four")
end)

test("a collapsed paste is stashed in full and comes back collapsed", function()
	-- Whatever collapses it.
	local s = open({
		plugins = "'mote.stash', { 'mote.line', opts = { lines = { { left = { '*' } } } } }",
		after = [[{ name = "chips", setup = function()
			mote.ui.register_paste(function() return { label = "Chip" } end)
		end },]],
	})
	local t = s:terminal()
	local log = {}
	for line = 1, 40 do
		log[line] = "log " .. line .. "\n"
	end
	t:write("why ")
	t:paste(table.concat(log))
	local label = "why [Chip #1]"
	t:shows(label, "log 1")
	-- The plugin has the text itself, so it outlives this composer.
	t:press(KEY)
	t:shows("stash · why log 1", label)
	t:press(KEY)
	t:shows(label, "stash")
end)

test("a look can restyle the footer item or leave it out, and switching brings it back", function()
	local line = "{ 'mote.line', opts = { lines = { { left = { '*' } } } } }"
	local look = [[{ 'mote.ui.presets', opts = { looks = {
		kept = function() return { stash = { line = { label = 'kept' } } } end,
		bare = function() return { stash = { line = false } } end,
	} } }]]
	local function open_with(opts)
		local s = open({ plugins = ("{ 'mote.stash', opts = %s }, %s, %s"):format(opts, line, look) })
		return s:terminal()
	end
	local t = open_with("{}")
	t:write("an idea")
	t:press(KEY)
	t:shows("stash · an idea")
	t:send("/preset kept")
	t:shows("kept · an idea")
	t:send("/preset bare")
	t:hides({ "kept · an idea", "stash · an idea" })
	t:send("/preset mote")
	t:shows("stash · an idea")

	-- What the user set wins over a look that leaves it out.
	t = open_with("{ line = { separator = ': ' } }")
	t:send("/preset bare")
	t:write("an idea")
	t:press(KEY)
	t:shows("stash: an idea")
end)
