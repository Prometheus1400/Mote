-- Where the views of three plugins go. The hook itself is tested in Rust.

local INIT = [[
	local function plugin(name, views)
		return { name = name, setup = function()
			for _, id in ipairs(views) do
				mote.register_view({ id = id, area = "above-composer", render = function() return { lines = { name .. " " .. id } } end })
			end
		end }
	end
	A, B, C = plugin("me.a", { "one", "two" }), plugin("me.b", { "list" }), plugin("me.c", { "last" })
	LOOK = { name = "me.look", setup = function()
		mote.register_export("widgets_options", function() return { order = { "me.c", "me.a" }, gap = 1 } end)
	end }
]]

-- The rows above the composer, with `_` for a blank one.
local function views(opts, look)
	local s = open({
		init = INIT,
		entries = "A, B, C," .. (look and "LOOK," or ""),
		plugins = ("{ 'mote.widgets', opts = %s }"):format(opts),
	})
	local t = s:terminal()
	t:handled()
	local rows = {}
	for row in t:shows("Write a message"):gmatch("([^\n]*)\n?") do
		if row:find("Write a message", 1, true) then break end
		rows[#rows + 1] = row == "" and "_" or (row:gsub("^me%.", ""))
	end
	-- The space above the composer is not theirs.
	return (table.concat(rows, "|"):gsub("[|_]+$", ""))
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
		"{ layout = function(default) return { default[#default], default[1] } end }", "_|c last|a one",
	},
}) do
	test(name, function() eq(views(case[1]), case[2]) end)
end

test("a look offers an order and the user has the last word", function()
	eq(views("nil", true), "_|c last|_|a one|_|a two")
	eq(views("{ order = { 'me.a' }, top = 0 }", true), "a one|_|a two")
end)
