-- What is typed while a turn runs. A turn runs for as long as its command does.

local function start(opts, more, init)
	local s = open({ init = init, plugins = ("{ 'mote.queue', opts = %s }%s"):format(opts or "{}", more or "") })
	local t = s:terminal()
	s:expect_call("shell", { command = "while [ ! -e done ]; do sleep 0.02; done; rm done" })
	t:send("go")
	s:until_asked(1)
	return s, t
end

local function finish(s) s:write_file("done", "") end

test("Enter queues, then steers, then stops the turn", function()
	local s, t = start()
	t:send("first")
	t:send("second\nline")
	local live =
		t:shows({ "↳ 2 queued", "queue first", "queue second line", "enter to steer · up to manage" }, "1. first")
	eq(select(2, live:gsub("first", "")), 1, live)
	-- While something is typed, Enter is about that.
	t:write("x")
	t:shows("↳ 2 queued", "enter to")
	t:press("backspace", "enter")
	t:shows({ "steer first", "steer second line", "enter to stop and send" }, "queue ")
	eq(#s:asked(), 1, "the turn still runs")
	s:expect_answers(1)
	t:press("enter")
	s:settled_after(2)
	eq(s:asked(), { { "go" }, { "first\n\nsecond\nline" } })
	t:hides({ "queued", "steer" })
end)

test("a steered message reaches the running turn and a queued one waits", function()
	local s, t = start()
	t:send("later")
	t:send("sooner")
	t:shows({ "queue later", "queue sooner" })
	-- The newest is selected first.
	t:press("up")
	t:shows({ "▸ queue sooner", "up/down select · enter steer" })
	t:press("enter")
	t:shows({ "▸ steer sooner", "queue later", "enter stop and send now" })
	t:press("escape")
	t:shows("steer sooner", "▸")
	s:expect_answers(2)
	finish(s)
	s:settled_after(3)
	eq(s:asked(), { { "go" }, { "sooner" }, { "later" } })
end)

test("messages are selected, edited and removed", function()
	local s, t = start("{ keys = { remove = 'x' } }")
	for _, text in ipairs({ "one", "two", "three" }) do
		t:send(text)
	end
	t:shows("↳ 3 queued")
	t:press("up", "up")
	t:shows({ "▸ queue two", "x remove" })
	t:press("x")
	-- The one that takes its place is selected.
	t:shows({ "↳ 2 queued", "▸ queue three" }, "two")
	t:press("up")
	t:shows("▸ queue one")
	t:press("e")
	t:shows({ "↳ 1 queued", "one", "queue three" }, { "queue one", "▸" })
	-- It is a draft now, and goes to the end when sent again.
	t:send(" more")
	t:shows("queue one more")
	s:expect_answers(3)
	finish(s)
	s:settled_after(4)
	eq({ s:asked()[3], s:asked()[4] }, { { "three" }, { "one more" } })
end)

test("a stopped turn leaves the queue until Enter sends it", function()
	local s, t = start()
	t:send("a")
	t:send("b")
	t:shows({ "queue a", "queue b" })
	t:press("escape")
	s:idle()
	t:shows({ "↳ 2 queued · paused", "enter to send now" })
	eq(#s:asked(), 1, "nothing is sent by itself")
	-- One of them, before the rest, which then follows by itself.
	s:expect_answers(2)
	t:press("up", "enter")
	s:settled_after(3)
	eq({ s:asked()[2], s:asked()[3] }, { { "b" }, { "a" } })
end)

test("Enter can go on steering", function()
	local s, t = start("{ enter = false, keys = { send = false } }")
	t:send("steers")
	t:shows("steer steers", "enter to")
	s:expect_answers(1)
	finish(s)
	s:settled_after(2)
end)

test("commands run at once and are not queued", function()
	local _, t = start()
	t:send("/followup by command")
	t:shows("queue by command", "/followup")
	t:send("!echo refused")
	t:shows("↳ 1 queued", "queue !echo")
end)

for look, case in pairs({
	["claude-code"] = { "⎿   Queued: idea", "queued" },
	codex = { "↳ idea", "queued" },
}) do
	test("the queue in the look " .. look, function()
		local _, t = start("{}", (", { 'mote.ui.presets', opts = { preset = '%s' } }"):format(look))
		t:send("idea")
		local live = t:shows(case[1], case[2])
		eq(select(2, live:gsub("idea", "")), 1, live)
	end)
end

test("the user chooses how it looks", function()
	local _, t =
		start([[{ max_rows = 1, hints = false, words = { follow_up = '' }, render = function(items, ctx, default)
		default.lines[#default.lines + 1] = 'own row for ' .. #items
		return default
	end }]])
	t:send("alpha")
	t:send("beta")
	t:shows({ "↳ 2 queued · 1 more", "    beta", "own row for 2" }, { "alpha", "to manage" })
end)

test("without a header the hint lines up with the messages", function()
	local _, t = start("{ header = false }")
	t:send("alpha")
	t:shows({ "queue alpha", "enter to steer" })
	local rows = t:live().rows
	local message, hint
	for _, row in ipairs(rows) do
		if row:find("queue alpha", 1, true) then message = row end
		if row:find("enter to steer", 1, true) then hint = row end
	end
	assert(message, "no message row")
	assert(hint, "no hint row")
	eq(message:find("queue", 1, true), 5)
	eq(message:find("queue", 1, true), hint:find("enter", 1, true))
end)

test("any plugin hears of the queue and can send the draft", function()
	local s, t = start(
		"{}",
		"",
		[[
		mote.on('queue_changed', function(event)
			local texts = {}
			for i, item in ipairs(event.items) do texts[i] = item.kind .. ' ' .. item.text end
			mote.ui.notify('waiting: ' .. table.concat(texts, ', ') .. '.')
		end)
		mote.ui.register_action('good', function() return { draft = 'from a key', submit = 'follow_up' } end,
			{ scope = 'global', shortcut = 'ctrl+x' })
		mote.ui.register_action('bad', function() return { submit = 'later' } end, { scope = 'global', shortcut = 'ctrl+l' })
	]]
	)
	t:press("ctrl+x")
	t:shows("queue from a key")
	t:press("ctrl+l")
	s:expect_answers(2)
	finish(s)
	t:printed("waiting: follow_up from a key.")
	t:printed("waiting: .")
	t:printed('submit is "send" or "follow_up", not "later"')
	s:settled_after(3)
end)

-- The rows for work in progress come from one place, whatever is installed.
for _, look in ipairs({ "claude-code", "codex", "mote" }) do
	test("the working row is that of the activity plugin in the look " .. look, function()
		local s, t = start(
			"{}",
			(", 'mote.activity', 'mote.tools', { 'mote.ui.presets', opts = { preset = '%s' } }"):format(look)
		)
		t:send("idea")
		t:shows("idea")
		-- The row comes once the plugin has heard of the turn.
		s:heard()
		t:handled()
		local live, working = t:shows("idea"), 0
		for row in live:gmatch("[^\n]+") do
			if not row:find("while [", 1, true) and (row:find("shell") or row:lower():find("working")) then
				working = working + 1
			end
		end
		eq(working, 1, live)
	end)
end

test("a queued message shows its chips, and is sent in full", function()
	-- Whatever makes them.
	local s = open({
		plugins = "'mote.queue'",
		after = [[{ name = "chips", setup = function()
			mote.ui.register_paste(function() return { label = "Chip", keep_chip = true } end)
		end },]],
	})
	local t = s:terminal()
	s:expect_call("shell", { command = "while [ ! -e done ]; do sleep 0.02; done; rm done" })
	t:send("go")
	s:until_asked(1)
	t:write("look at ")
	t:paste("secret")
	t:press("enter")
	t:shows("queue look at [Chip #1]", "secret")
	-- The running turn goes on, then the queued message starts one.
	s:expect_answers(2)
	finish(s)
	s:until_asked(3)
	eq(s:asked()[3], { "look at secret" })
	t:printed("look at [Chip #1]")
end)
