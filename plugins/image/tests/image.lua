-- A GIF is told by its first six bytes, which a test can write as text.
local GIF = "GIF89a......"

local function start(opts)
	local s = open({
		plugins = ("{ 'mote.image', opts = %s }"):format(opts or "{}"),
		files = { ["shot.gif"] = GIF, ["two words.gif"] = GIF, ["notes.gif"] = "not an image", ["a.txt"] = GIF },
	})
	return s, s:terminal(), s:work()
end

local function sent(s, t, shown)
	s:expect({ text = "ok" })
	t:press("enter")
	s:until_asked(1)
	t:printed(shown)
	return s:asked()[1][1]
end

test("a pasted image path is a chip, and its full path is sent", function()
	local s, t = start()
	t:write("look at")
	t:paste("shot.gif")
	t:shows("look at [Image #1, shot.gif]", "look atshot")
	t:write("please")
	local text = sent(s, t, "please")
	assert(text:match("^look at /.-/work/shot%.gif please$"), text)
end)

test("dropped files are a chip each, whether escaped or quoted", function()
	local s, t, work = start()
	t:paste(("%s/two\\ words.gif '%s/shot.gif' "):format(work, work))
	t:shows("[Image #1, two words.gif] [Image #2, shot.gif]")
	eq(sent(s, t, "shot.gif"), ('"%s/two words.gif" %s/shot.gif'):format(work, work))
end)

test("a path with spaces and a file URL are found too", function()
	local _, t, work = start()
	t:paste(work .. "/two words.gif")
	t:shows("[Image #1, two words.gif]")
	t:press("ctrl+u")
	t:paste("file://" .. work .. "/two%20words.gif")
	t:shows("[Image #1, two words.gif]")
end)

test("one deletion takes the whole chip", function()
	local _, t = start()
	t:paste("shot.gif")
	t:shows("[Image #1, shot.gif]")
	t:press("backspace", "backspace")
	t:hides("[Image #1")
end)

test("anything else stays text", function()
	local _, t = start()
	for _, text in ipairs({ "notes.gif", "a.txt", "missing.gif", "see shot.gif" }) do
		t:paste(text)
		t:shows(text, "[Image")
		t:press("ctrl+u")
	end
	t:write("!open ")
	t:paste("shot.gif")
	t:shows("open shot.gif", "[Image")
end)

test("its words can be changed", function()
	local _, t = start("{ label = 'Picture', name = false }")
	t:paste("shot.gif")
	t:shows("[Picture #1]", "shot.gif")
end)

test("render draws the chip", function()
	local _, t = start([[{ render = function(file, default)
		if file.name == "shot.gif" then
			default.detail = "screenshot"
			return default
		end
	end }]])
	t:paste("shot.gif")
	t:shows("[Image #1, screenshot]")
	t:press("ctrl+u")
	t:paste("two words.gif")
	t:shows("two words.gif", "[Image")
end)

test("the sent message keeps the chip, and the model reads the path", function()
	for keep, shows in pairs({ [true] = "compare [Image #1, a.gif]", [false] = "a.gif" }) do
		local s = open({
			plugins = ("{ 'mote.image', opts = { keep_chip = %s } }"):format(tostring(keep)),
			files = { ["a.gif"] = "GIF89a......" },
		})
		local t = s:terminal()
		t:write("compare ")
		t:paste("a.gif")
		s:expect({ text = "ok" })
		t:press("enter")
		s:until_asked(1)
		assert(s:asked()[1][1]:find("/a.gif", 1, true), s:asked()[1][1])
		t:printed(shows)
		if keep then t:printed("ok") end
	end
end)
