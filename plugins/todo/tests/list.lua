local List = require("../list.lua")

-- The list after each change in turn, as the model reads it.
local function after(changes, list)
	list = list or List.new()
	for _, change in ipairs(changes) do
		list = List.changed(list, change)
	end
	return List.text(list), list
end

test(
	"titles are one line, and each gets the next number",
	function()
		eq(
			after({ { add = { "Read it", "  Write\n tests " } } }),
			"0 of 2 done\n1  open  Read it\n2  open  Write tests"
		)
	end
)

test("one change can finish, start and add", function()
	local text = after({
		{ add = { "Read it", "Write tests" }, start = { 1 } },
		{ done = { 1 }, start = { 2 }, add = { "Fix it" }, before = 2 },
	})
	eq(text, "1 of 3 done\n1  done  Read it\n3  open  Fix it\n2  now   Write tests")
end)

test(
	"a change can start what it adds",
	function()
		eq(
			after({ { add = { "Read it", "Write it" }, start = { 1 } } }),
			"0 of 2 done\n1  now   Read it\n2  open  Write it"
		)
	end
)

test("starting one puts the other back", function()
	local text = after({ { add = { "a", "b" }, start = { 1 } }, { start = { 2 } } })
	eq(text, "0 of 2 done\n1  open  a\n2  now   b")
	eq(after({ { add = { "a", "b" }, start = { 1, 2 } }, { start = {} } }), "0 of 2 done\n1  open  a\n2  open  b")
end)

test(
	"removing one keeps the numbers of the others",
	function() eq(after({ { add = { "a", "b", "c" } }, { remove = { 2 } } }), "0 of 2 done\n1  open  a\n3  open  c") end
)

test("a finished list makes room for a new one", function()
	local text = after({ { add = { "a", "b" } }, { done = { 1, 2 } }, { add = { "Next" } } })
	eq(text, "0 of 1 done\n3  open  Next")
end)

test("what is finished stays when the same change starts it again", function()
	local text = after({ { add = { "a", "b" } }, { done = { 1, 2 } }, { start = { 2 }, add = { "c" } } })
	eq(text, "1 of 3 done\n1  done  a\n2  now   b\n3  open  c")
end)

test("a change with a mistake leaves the list as it was", function()
	local _, list = after({ { add = { "Read it" } } })
	for _, case in ipairs({
		{ { done = { 1, 7 } }, "there is no todo 7" },
		{ { start = { 1 }, remove = { 8 } }, "there is no todo 8" },
		{ { add = { "x" }, before = 9 }, "there is no todo 9" },
		{ { done = { 1 }, add = { "  " } }, "needs a title" },
		{ { before = 1 }, "`before` needs `add`" },
	}) do
		fails(case[2], List.changed, list, case[1])
	end
	eq(list, { items = { { id = 1, title = "Read it", status = "open" } }, next = 2 })
end)

test("after a change, only what is left and what it touched is said", function()
	local _, list = after({ { add = { "a", "b", "c" } }, { done = { 1 } } })
	local changed, touched = List.changed(list, { done = { 2 } })
	eq(List.text(changed, touched), "2 of 3 done\n2  done  b\n3  open  c")
	eq(List.text(List.new()), "No todos.")
end)
