local function lines(count)
	local out = {}
	for line = 1, count do
		out[line] = "line " .. line
	end
	return table.concat(out, "\n")
end

local function start(opts, more)
	local s = open({ plugins = ("{ 'mote.paste', opts = %s }%s"):format(opts or "{}", more or "") })
	return s, s:terminal()
end

test("a large paste is a chip, and is sent in full", function()
	local s, t = start()
	t:write("why ")
	t:paste(lines(11))
	t:shows("why [Pasted text #1, 11 lines]", "line 1")
	t:press("ctrl+u")
	t:paste(("x"):rep(1001))
	t:shows("[Pasted text #1, 1001 characters]", "xxx")
	s:expect({ text = "ok" })
	t:press("enter")
	s:until_asked(1)
	eq(s:asked()[1][1], ("x"):rep(1001))
end)

test("a small paste stays text", function()
	local _, t = start()
	t:paste(lines(10))
	t:shows("line 10", "[Pasted")
end)

test("what is large and what the chip says can be changed", function()
	local _, t = start("{ lines = 2, label = 'Log', words = { lines = 'rows' }, format = '<{label} {n}: {detail}>' }")
	t:paste(lines(3))
	t:shows("<Log 1: 3 rows>", "line 1")
end)

test("render draws the chip", function()
	local _, t = start([[{ lines = 2, render = function(paste, chip)
		if paste.lines > 3 then return nil end
		chip.detail = paste.chars .. " bytes"
		return chip
	end }]])
	t:paste(lines(3))
	t:shows("[Pasted text #1, 20 bytes]")
	t:press("ctrl+u")
	t:paste(lines(4))
	t:shows("line 4", "[Pasted")
end)

test("image files are left to mote.image, however long their list", function()
	local s = open({
		plugins = "{ 'mote.paste', opts = { lines = 1 } }, 'mote.image'",
		files = { ["a.gif"] = "GIF89a......", ["b.gif"] = "GIF89a......" },
	})
	local t = s:terminal()
	t:paste("a.gif\nb.gif")
	t:shows("[Image #1, a.gif] [Image #2, b.gif]", "Pasted")
end)

test("each look words the chip its own way, and the user's options win", function()
	for look, chip in pairs({
		codex = "[Pasted Content 78 chars]",
		["claude-code"] = "[Pasted text #1 +11 lines]",
		["mote-minimal"] = "[paste #1 · 11 lines]",
	}) do
		local _, t = start("{}", (", { 'mote.ui.presets', opts = { preset = '%s' } }"):format(look))
		t:paste(lines(11))
		t:shows(chip)
	end
	local _, t = start("{ format = '({n})' }", ", { 'mote.ui.presets', opts = { preset = 'claude-code' } }")
	t:paste(lines(11))
	t:shows("(1)")
end)

test("the sent message shows the paste, or the chip if asked to", function()
	for keep, shows in pairs({ [false] = "line 11", [true] = "[Pasted text #1, 11 lines]" }) do
		local s, t = start(("{ keep_chip = %s }"):format(tostring(keep)))
		t:paste(lines(11))
		s:expect({ text = "ok" })
		t:press("enter")
		s:until_asked(1)
		eq(s:asked()[1][1], lines(11), "the model reads it all")
		t:printed(shows)
	end
end)
