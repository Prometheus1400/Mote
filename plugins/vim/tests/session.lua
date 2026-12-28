-- Vim in a session.

test("what is typed during a reload is there after it", function()
	local s = open({ plugins = "'mote.vim'" })
	local t = s:terminal()
	t:send("/reload")
	t:write("a draft")
	t:printed("reloaded")
	t:press("escape")
	t:write("cb")
	t:write("new ")
	t:shows("a new ▏t")
end)
