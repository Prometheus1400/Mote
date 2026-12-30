-- The layout with a header for each call.

test("a script with no known result does not read as if it ran to its end", function()
	local s = open({ plugins = "{ 'mote.tools', opts = { layout = 'blocks' } }" })
	local rows = s:group({ { "codemode", { code = "return 1" }, "unresolved", "cancelled" } }, { width = 80 })
	has(table.concat(rows, "\n"), "Stopped return 1")
end)
