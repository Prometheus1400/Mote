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
	t:shows("a new ‸t")
end)

test("the cursor is a bar in Insert mode and a block in the others", function()
	local s = open({ plugins = "'mote.vim'" })
	local t = s:terminal()
	t:shows("‸")
	eq(t:cursor(), "bar", "before the first key")
	t:write("hi")
	t:press("escape")
	t:shows("NORMAL")
	eq(t:cursor(), "block")
	t:write("v")
	t:shows("VISUAL")
	eq(t:cursor(), "block")
	t:press("escape")
	t:write("i")
	t:hides({ "NORMAL", "VISUAL" })
	eq(t:cursor(), "bar", "after i")
	t:press("escape")
	t:shows("NORMAL")
	-- A submit starts a new prompt, in Insert mode.
	s:expect_reply("done")
	t:press("enter")
	t:printed("done")
	t:hides("NORMAL")
	eq(t:cursor(), "bar", "after a submit")
end)

test("the footer shows the mode all the way on the left when mote.line is enabled", function()
	local s = open({
		-- mote.line loads after vim, so vim checks for it when it answers a key.
		plugins = "'mote.vim', 'mote.line'",
	})
	local t = s:terminal()
	local function count(text, part)
		local _, found = text:gsub(part, "")
		return found
	end
	local function at_left(text, part)
		for line in text:gmatch("[^\n]+") do
			if line:find(part, 1, true) then return line:sub(1, #part) == part end
		end
		return false
	end
	local live = t:shows("INSERT")
	eq(count(live, "INSERT"), 1, "the composer does not also show it")
	eq(at_left(live, "INSERT"), true, "the mode is at the left")
	t:write("hi")
	t:press("escape")
	live = t:shows("NORMAL")
	eq(count(live, "NORMAL"), 1, "the composer does not also show it")
	eq(at_left(live, "NORMAL"), true, "the mode is at the left")
	t:hides("INSERT")
	eq(t:cursor(), "block")
	t:write("v")
	live = t:shows("VISUAL")
	eq(at_left(live, "VISUAL"), true, "the mode is at the left")
	t:hides({ "NORMAL", "INSERT" })
	t:press("escape")
	t:write("i")
	live = t:shows("INSERT")
	eq(at_left(live, "INSERT"), true, "the mode is at the left")
	t:hides({ "NORMAL", "VISUAL" })
	eq(t:cursor(), "bar")
	-- A submit from Normal starts a new prompt, in Insert mode, and the footer
	-- follows it before the next key.
	t:press("escape")
	live = t:shows("NORMAL")
	eq(at_left(live, "NORMAL"), true, "the mode is at the left")
	s:expect_reply("done")
	t:press("enter")
	t:printed("done")
	live = t:shows("INSERT")
	eq(at_left(live, "INSERT"), true, "the mode is at the left")
	t:hides("NORMAL")
	eq(t:cursor(), "bar", "after a submit")
end)

test("the footer labels of the modes can be changed or hidden", function()
	local s = open({
		plugins = "{ 'mote.vim', opts = { labels = { insert = 'I-MODE', normal = false } } }, "
			.. "{ 'mote.line', opts = { lines = { { left = { 'mote.vim' } } } } }",
	})
	local t = s:terminal()
	t:shows("I-MODE")
	t:hides("INSERT")
	t:write("hi")
	t:press("escape")
	t:hides({ "I-MODE", "NORMAL" })
	eq(t:cursor(), "block")
end)

test("insert mode accepts a mention", function()
	local s = open({ plugins = "'mote.vim'", files = { ["src/composer.rs"] = "" } })
	local t = s:terminal()
	-- Vim keeps its Normal mode across drafts, and starts in Insert.
	t:write("@comp")
	t:shows("src/composer.rs")
	t:press("enter")
	t:shows("@src/composer.rs")
end)
