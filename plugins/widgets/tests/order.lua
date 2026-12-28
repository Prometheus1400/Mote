-- Where the views of three plugins go. The hook itself is tested in Rust.

local INIT = [[
	local function plugin(name, views)
		return { name = name, setup = function()
			for _, id in ipairs(views) do
				mote.ui.register_view({ id = id, area = "above-composer", render = function() return { lines = { name .. " " .. id } } end })
			end
		end }
	end
	A, B, C = plugin("me.a", { "one", "two" }), plugin("me.b", { "list" }), plugin("me.c", { "last" })
	LOOK = { name = "me.look", setup = function()
		mote.extensions.export("ui.options", function(name)
			return name == "mote.widgets" and { order = { "me.c", "me.a" }, gap = 1 } or nil
		end)
	end }
	HIDE = { name = "me.hide", setup = function() mote.ui.register_hidden_view("me.b/list") end }
]]

-- Checks the rows above the composer, with `_` for a blank one.
local function check(wanted, opts, look, more)
	local s = open({
		init = INIT,
		entries = "A, B, C," .. (look and "LOOK," or "") .. (more and more .. "," or ""),
		plugins = ("{ 'mote.widgets', opts = %s }"):format(opts),
	})
	local t = s:terminal()
	-- Views are drawn one by one, so wait for each before looking for more.
	for row in wanted:gmatch("%a %a+") do
		t:shows("me." .. row)
	end
	t:handled()
	local rows = {}
	for row in t:shows("Write a message"):gmatch("([^\n]*)\n?") do
		if row:find("Write a message", 1, true) then break end
		rows[#rows + 1] = row == "" and "_" or (row:gsub("^me%.", ""))
	end
	-- The space above the composer is not theirs.
	eq((table.concat(rows, "|"):gsub("[|_]+$", "")), wanted)
end

for name, case in pairs({
	["all of them in the order of the plugins"] = { "nil", "_|a one|a two|b list|c last" },
	["`*` is what is not named"] = {
		"{ order = { 'me.b', '*', { 'me.a/one', gap = 1 } } }",
		"_|b list|a two|c last|_|a one",
	},
	["a view named by itself is not also with its plugin"] = {
		"{ gap = 1, order = { 'me.a/two', 'me.a' }, views = { ['me.a'] = { gap = 0 } } }",
		"_|a two|a one",
	},
	["a view can need a size"] = {
		"{ views = { ['me.a'] = { min_width = 91 }, ['me.c'] = { min_height = 41 }, ['me.b/list'] = { min_width = 90 } } }",
		"_|b list",
	},
	["a view can get fewer rows"] = { "{ order = { 'me.c', { 'me.a', max_rows = 1 } } }", "_|c last|a one|a two" },
	["a view can be off"] = { "{ views = { ['me.a'] = false, ['me.c/last'] = false } }", "_|b list" },
	["a function has the last word"] = {
		-- Mote's own rows come first in the list, and are empty here.
		"{ layout = function(default) return { default[#default], default[3], default[1] } end }",
		"_|c last|a one",
	},
}) do
	test(name, function() check(case[2], case[1]) end)
end

test("a look offers an order and the user has the last word", function()
	check("_|c last|_|a one|_|a two", "nil", true)
	check("a one|_|a two", "{ order = { 'me.a' }, top = 0 }", true)
end)

test("a view that has the keys gets all its rows", function()
	local s = open({
		plugins = "{ 'mote.widgets', opts = { views = { ['me.list'] = { max_rows = 1 } } } }",
		init = [[LIST = { name = "me.list", setup = function()
			mote.ui.register_view({ id = "list", area = "above-composer", focusable = true, render = function(ctx)
				return { lines = { ctx.focused and "with keys" or "without keys", "row b" } }
			end })
			mote.ui.register_action("open", function() return { focus = "list" } end, { scope = "global", shortcut = "ctrl+t" })
			mote.ui.register_action("close", function() return { focus = "composer" } end, { view = "list", shortcut = "q" })
		end }]],
		entries = "LIST,",
	})
	local t = s:terminal()
	t:shows("without keys", "row b")
	t:press("ctrl+t")
	t:shows("with keys\nrow b")
	t:press("q")
	t:shows("without keys", "row b")
end)

-- `me.b/list` starts hidden, because a plugin suggests it.
for name, case in pairs({
	["`*` leaves a hidden view out"] = { "nil", "_|a one|a two|c last" },
	["naming a hidden view shows it"] = { "{ order = { 'me.b/list', '*' } }", "_|b list|a one|a two|c last" },
	["naming the plugin of a hidden view shows it"] = { "{ order = { 'me.b' } }", "_|b list" },
	["a hidden view can be on"] = { "{ views = { ['me.b/list'] = true } }", "_|a one|a two|b list|c last" },
	["settings alone do not show a hidden view"] = {
		"{ views = { ['me.b/list'] = { gap = 2 } } }",
		"_|a one|a two|c last",
	},
}) do
	test(name, function() check(case[2], case[1], nil, "HIDE") end)
end

test("the messages that wait are placed like any view", function()
	local s = open({
		init = INIT,
		entries = "C,",
		plugins = "{ 'mote.widgets', opts = { order = { 'me.c', { 'mote', gap = 1, max_rows = 1 } } } }",
	})
	local t = s:terminal()
	s:expect_call("shell", { command = "while [ ! -e done ]; do sleep 0.02; done" })
	s:expect_answers(3)
	t:send("go")
	s:until_asked(1)
	for _, text in ipairs({ "one later", "two later" }) do
		t:write(text)
		t:press("alt+enter")
	end
	t:shows("me.c last\n\n ↳ 1. one later\n", "two later")
	s:write_file("done", "")
	s:settled_after(4)
end)
