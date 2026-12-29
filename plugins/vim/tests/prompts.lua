-- Vim with the prompts of the session. Its keys are in `keys.lua`.

test("vim walks prompts from the first and last rows", function()
	local s = open({ plugins = "'mote.vim'" })
	-- Both turns are over before the terminal opens, so it takes its prompts from
	-- the session.
	s:expect_reply("one")
	s:run("older")
	s:expect_reply("two-done")
	s:run("two\nrows")
	local t = s:terminal()
	t:printed("two-done")
	t:write("draft")
	t:shows("draft")

	-- Up in Insert mode is Mote's own.
	t:press("up")
	t:shows({ "two", "rows" }, "draft")
	t:press("escape")
	t:shows("NORMAL")

	-- Normal mode: older, newer, then the draft again.
	t:press("k")
	t:shows("older", "rows")
	t:press("j")
	t:shows({ "two", "rows" }, "older")
	t:press("j")
	t:shows("draft", "rows")
	-- The walk left Vim in Normal mode, where `k` is not typed.
	t:press("up")
	t:shows({ "two", "rows" }, "draft")
end)
