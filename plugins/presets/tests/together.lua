-- What a look gives to parts of Mote that other plugins use: messages sent to
-- the agent, command suggestions and pickers.

local function on(look, init)
	return open({
		init = init,
		plugins = ("'mote.tools', { 'mote.ui.presets', opts = { preset = '%s' } }"):format(look),
	})
end

test("a picker takes the look and keeps changes of its own", function()
	local s = on(
		"codex",
		[[mote.ui.register_action('open', function()
			mote.ui.pick({
				title = 'Fruit', preview_rows = 0, hint = 'pick one',
				style = { max_rows = 1, markers = { selected = '=>' } },
				rows = { { title = 'apple', preview = 'three' }, { title = 'banana' } },
				on_choose = function() end,
			})
		end, { scope = 'global', shortcut = 'ctrl+x' })]]
	)
	local t = s:terminal()
	t:press("ctrl+x")
	t:shows({ "=> apple", "pick one" }, { "banana", "three" })
end)

local FAILED_SERVER = [==[mote.ui.register_action('tell', function()
	mote.agent.send('for the model only', { wake = true, display = {
		title = 'Server exited with code 1', status = 'failed', tail = true,
		body = 'one\ntwo\nthree\nfour\nfive\nport in use',
	} })
end, { scope = 'global', shortcut = 'ctrl+x' })]==]

for _, case in ipairs({
	{ "mote", "◇ Server exited", "\n  … 1 earlier line", "\n  one\n" },
	{ "quiet", "◇ Server exited", "\n  … 1 earlier line", "\n  one\n" },
	{ "codex", "• Server exited", "\n  └ … +1 line", "\n  └ one\n" },
	{ "claude-code", "⏺ Server exited", "\n  ⎿  … +3 lines (ctrl+o", "\n  ⎿  one\n" },
}) do
	local look, heading, short, full = table.unpack(case)
	test("a message to the agent is drawn like a call in " .. look, function()
		local s = on(look, FAILED_SERVER)
		s:expect_answers(1)
		local t = s:terminal()
		t:press("ctrl+x")
		t:printed("port in use")
		t:printed(heading)
		t:printed(short)
		eq(s:message("for the model"), "for the model only")
		for _, write in ipairs(t:writes()) do
			lacks(table.concat(write.rows, "\n"), "for the model")
		end
		t:press("ctrl+o")
		t:printed(full)
	end)
end

for _, case in ipairs({
	{ "mote", "\n ▌ /probe-one    the first\n   /probe-three  the third", "▌ apple" },
	{ "quiet", "\n /probe-one    the first\n /probe-three  the third", "› apple" },
	{ "codex", "\n\n  /probe-one    the first\n  /probe-three  the third", "› apple" },
	{ "claude-code", "─\n  /probe-one    the first\n  /probe-three  the third", "❯ apple" },
}) do
	local look, menu, picked = table.unpack(case)
	test("suggestions and pickers follow " .. look, function()
		local s = on(
			look,
			[[mote.commands.register('probe-one', function() end, { description = 'the first' })
			mote.commands.register('probe-three', function() end, { description = 'the third' })
			mote.ui.register_action('open', function()
				mote.ui.pick({ title = 'Fruit', rows = { { title = 'apple' } }, on_choose = function() end })
			end, { scope = 'global', shortcut = 'ctrl+x' })]]
		)
		local t = s:terminal()
		t:write("/probe-")
		t:shows(menu)
		t:press("escape", "ctrl+x")
		t:shows(picked)
	end)
end
