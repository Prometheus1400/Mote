-- The prompt list over saved sessions of several folders. The other sessions
-- are written by hand, which only the JSONL store allows.

local function save(s, id, folder, prompts)
	local rows = { ('{"mote_header":1,"id":"%s","directory":"%s"}'):format(id, folder) }
	for pos, text in ipairs(prompts) do
		rows[#rows + 1] = ('{"pos":%d,"entry":{"kind":"user","text":"%s"}}'):format(pos, (text:gsub("\n", "\\n")))
	end
	s:write_file("../store/" .. id .. ".jsonl", table.concat(rows, "\n") .. "\n")
end

-- A session in `work`, with others saved in `work/sub` and `other`.
local function start(opts, more, files)
	local s =
		open({ store = "jsonl", files = files, plugins = ("{ 'mote.history', opts = %s }%s"):format(opts, more or "") })
	s:write_file("sub/file", "")
	s:write_file("../other/file", "")
	save(s, "a", s:work() .. "/sub", { "from below", "fix the retry countdown\n\none\ntwo\nthree\nfour\nfive\nsix" })
	save(s, "b", s:work():gsub("/work$", "/other"), { "elsewhere" })
	s:turn("first here")
	s:turn("second here")
	return s, s:terminal()
end

-- What makes the work folder a repository.
local REPOSITORY = { [".git/HEAD"] = "ref: refs/heads/main\n", [".git/refs/x"] = "", [".git/objects/x"] = "" }

test("Up on an empty composer finds a prompt by any word in it", function()
	local s, t = start("{}", "", REPOSITORY)
	t:press("up")
	local live = t:shows(
		{ "Prompt history · repo", "first here", "from below", "Tab all" },
		{ "elsewhere", "loading" }
	)
	eq(live:find("second here") < live:find("first here"), true, "the newest first")
	t:press("tab")
	live = t:shows({ "Prompt history · all", "elsewhere" }, "loading")
	for prompt, folder in pairs({ elsewhere = "other", ["from below"] = "sub" }) do
		eq(live:match(prompt .. "[^\n]*"):sub(-#folder), folder, live)
	end
	t:press("tab")
	t:shows({ "Prompt history · session", "second here" }, { "below", "loading" })

	-- Found by what is not in its first line, and read before it is taken.
	t:press("tab")
	t:write("five")
	t:shows({ "fix the retry countdown", "two" }, { "second here", "six" })
	t:press("enter")
	t:shows({ "3 more draft lines", "six" }, "Prompt history")
	eq(#s:requests(), 2, "it is not sent")

	-- With text in the composer, Up is Up.
	t:press("up", "escape")
	t:shows("Write a message", "six")
	t:write("draft")
	t:press("up")
	t:shows("second here", "Prompt history")
end)

test("it works outside a repository and beside the queue", function()
	local s, t = start("{ command = 'history' }", ", 'mote.queue'")
	t:send("/history below")
	t:shows({ "Prompt history · repo", "from below" }, "here")
	t:press("escape")
	t:hides("Prompt history")

	s:expect_call("shell", { command = "while [ ! -e done ]; do sleep 0.02; done" })
	t:send("go")
	t:shows("sleep 0.02")
	t:send("waits")
	t:shows("↳ 1 queued")
	t:press("up")
	t:shows("▸ queue waits", "Prompt history")
	-- The rest of the turn, and then the queued message.
	s:expect_answers(2)
	s:write_file("done", "")
	s:settled_after(5)
end)

test("its parts can be changed", function()
	local _, t = start([[{ key = 'ctrl+x', tabs = { 'all' }, tab = 'all', preview_rows = 0, hint = 'hint of mine',
		words = { title = 'Earlier', all = '' }, style = { max_rows = 2 },
		row = function(prompt, scope, row) row.title = '<' .. row.title .. '>' return row end }]])
	t:press("ctrl+x")
	local live = t:shows({ "Earlier", "<second here>", "hint of mine" }, "·")
	eq(select(2, live:gsub("<", "")), 2, live)
	t:press("enter")
	t:shows("second here", "<")
end)

test("the sessions of the SQLite store are found too", function()
	local s = open({ plugins = "'mote.history'" })
	s:turn("asked before")
	s:create("s2")
	s:turn("asked now")
	local t = s:terminal()
	t:press("up")
	t:shows({ "Prompt history · repo", "asked before", "asked now" }, "loading")
end)
