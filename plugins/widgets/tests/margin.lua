-- One margin for the views and the footer of every plugin, up to both edges of
-- the terminal.

local INIT = [[
	JOBS = { name = "me.jobs", setup = function()
		mote.extensions.export("dock_rows", function() return { { id = "a", label = ("x"):rep(200) } } end)
		mote.extensions.export("line_items", function() return { { id = "edge", text = "edge" } } end)
	end }
]]

-- The blank cells at both sides of a row. The terminal has 90 columns.
local function edges(row)
	local text = row:gsub("%s+$", "")
	return { #text:match("^ *"), 90 - utf8.len(text) }
end

for _, case in ipairs({
	{ "nil", "nil", "below-composer", 0, 0 },
	{ "nil", "nil", "above-composer", 0, 0 },
	{ "{ left = 1 }", "nil", "below-composer", 1, 0 },
	{ "2", "nil", "below-composer", 2, 2 },
	{ "{ left = 0, right = 3 }", "nil", "above-composer", 0, 3 },
	{ "{ right = 3 }", "nil", "below-composer", 0, 3 },
	{ "4", "{ left = 0 }", "below-composer", 0, 4 },
}) do
	local all, own, area = case[1], case[2], case[3]
	test(("margin %s, of the plugin %s, %s"):format(all, own, area), function()
		local s = open({
			init = INIT,
			entries = "JOBS,",
			plugins = ([[{ 'mote.widgets', opts = { margin = %s } },
				{ 'mote.dock', opts = { margin = %s, area = '%s', marker = '' } },
				{ 'mote.line', opts = { margin = %s, lines = { { left = { 'me.jobs' }, right = { 'me.jobs' } } } } }]]):format(
				all,
				own,
				area,
				own
			),
		})
		local t = s:terminal()
		t:shows("edge")
		t:press("down")
		local job, footer
		for row in (t:shows("xxx") .. "\n"):gmatch("([^\n]*)\n") do
			if row:find("xxx", 1, true) then job = row end
			if row:find("edge", 1, true) then footer = row end
		end
		eq(edges(job), { case[4], case[5] }, "the dock")
		eq(edges(footer), { case[4], case[5] }, "the footer")
	end)
end
