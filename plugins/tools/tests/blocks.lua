-- The layout with a header for each call.

test("a script with no known result does not read as if it ran to its end", function()
	local s = open({ plugins = "{ 'mote.tools', opts = { layout = 'blocks' } }" })
	local rows = s:group({ { "codemode", { code = "return 1" }, "unresolved", "cancelled" } }, { width = 80 })
	has(table.concat(rows, "\n"), "Stopped return 1")
end)

test("a call of an unknown tool keeps the start of its arguments at any width", function()
	local s = open({ plugins = "{ 'mote.tools', opts = { layout = 'blocks' } }" })
	local calls = { { "lookup", { query = "the queue drops a message when it is full" } } }
	has(table.concat(s:group(calls, { width = 80 }), "\n"), 'query="the queue drops')
	has(table.concat(s:group(calls, { width = 30 }), "\n"), 'query="')
end)
