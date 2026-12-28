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
]]

-- Checks the rows above the composer, with `_` for a blank one.
local function check(wanted, opts, look)
	local s = open({
		init = INIT,
		entries = "A, B, C," .. (look and "LOOK," or ""),
		plugins = ("{ 'mote.widgets', opts = %s }"):format(opts),
	})
	local t = s:terminal()
	-- Views are drawn one by one, so wait for each before looking for more.
	for row in wanted:gmatch("%a %a+") do t:shows("me." .. row) end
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
	["`*` is what is not named"] = { "{ order = { 'me.b', '*', { 'me.a/one', gap = 1 } } }", "_|b list|a two|c last|_|a one" },
	["a view named by itself is not also with its plugin"] = {
		"{ gap = 1, order = { 'me.a/two', 'me.a' }, views = { ['me.a'] = { gap = 0 } } }", "_|a two|a one",
	},
	["a view can need a size"] = {
		"{ views = { ['me.a'] = { min_width = 91 }, ['me.c'] = { min_height = 41 }, ['me.b/list'] = { min_width = 90 } } }", "_|b list",
	},
	["a view can be off"] = { "{ views = { ['me.a'] = false, ['me.c/last'] = false } }", "_|b list" },
	["a function has the last word"] = {
		-- Mote's own rows come first in the list, and are empty here.
		"{ layout = function(default) return { default[#default], default[3], default[1] } end }", "_|c last|a one",
	},
}) do
	test(name, function() check(case[2], case[1]) end)
end

test("a look offers an order and the user has the last word", function()
	check("_|c last|_|a one|_|a two", "nil", true)
	check("a one|_|a two", "{ order = { 'me.a' }, top = 0 }", true)
end)
