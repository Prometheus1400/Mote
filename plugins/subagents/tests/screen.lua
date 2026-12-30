-- What the user sees of agents: the list above the composer, a conversation in
-- place of the main one, and the rows for the dock.

local MODELS = "models = { { name = 'm', connection = 'box', model = 'm' }, "
	.. "{ name = 'fast', connection = 'box', model = 'small' } }"

local COMMAND = [[{ name = "me.agents", setup = function()
	mote.commands.register("drive", function(ctx)
		mote.extensions.get("mote.subagents", ctx.arguments[1])(ctx.arguments[2])
	end, { description = "Show or stop an agent" })
end },]]

local BACK = "esc to go back"

local function start(opts, more)
	more = more or {}
	return open({
		plugins = ("{ 'mote.subagents', opts = { %s %s } }%s"):format(opts or "", MODELS, more.plugins or ""),
		entries = COMMAND,
		init = more.init,
		files = more.files,
		loopback = {},
	})
end

local function task(text, more)
	local args = { action = "start", task = text, title = "Look around", model = "m" }
	for key, value in pairs(more or {}) do
		args[key] = value
	end
	return args
end

local function ok(s, args)
	local text, status = s:call("agent", args)
	eq(status, "succeeded", text)
	return text
end

test("an agent's conversation replaces the transcript and takes what is typed", function()
	-- With a row for the turn, which has to be that of the agent.
	local s = start("", { plugins = ", 'mote.activity'" })
	ok(s, task("count to HOLD three"))
	s:until_loopback("count to HOLD three")

	local t = s:terminal()
	t:shows({}, BACK)
	t:write("for main")
	t:shows("for main")
	s:command("drive", "show", "a1")
	local transcript = t:printed("count to HOLD three")
	eq(transcript:find("── Agent general · m · Look around ──", 1, true), 1, transcript)
	-- The list of agents is about the main conversation.
	local live = t:shows(
		{ BACK, " Agent general · m · Look around ", "Message general…", "working" },
		{ "Agents\n", "1 agent", "for main" }
	)
	lacks(transcript, "started general")

	-- A correction from the user, while the main agent works on something else.
	t:send("also four")
	ok(s, { action = "list" })
	s:expect_answers(1)
	s:release_loopback()
	transcript = t:printed("answer to also four")
	lacks(transcript, "general  running")
	local message = s:message("Agent general (a1) finished")
	eq(message:sub(-#"answer to also four"), "answer to also four")

	-- What belongs to the main conversation is refused, and the text stays.
	t:send("/compact")
	t:printed("/compact belongs to the main conversation")
	t:shows("/compact")

	-- The finished agent goes on. The main agent hears of it, but does not start
	-- working for it.
	for _ = 1, #"/compact" do
		t:press("backspace")
	end
	local asked = s:attempts()
	t:send("and five")
	t:printed("answer to and five")
	t:write("for the agent")
	t:shows("for the agent")
	eq(s:attempts(), asked)

	t:press("escape")
	t:printed("started general")
	live = t:shows("for main", { BACK, "for the agent" })
	-- It hears of it a moment later, and reads it whenever it works next.
	s:eventually(function()
		ok(s, { action = "list" })
		local told
		for _, one in ipairs(s:messages()) do
			if one:find("The user wrote to this agent", 1, true) then told = one end
		end
		eq(assert(told, "the main agent hears of it"):sub(-#"answer to and five"), "answer to and five")
	end)
	t:hides({ "Agents\n", "1 agent" })

	-- Its process is gone, and it opens again with all it said and the draft.
	s:command("drive", "show", "a1")
	t:printed("answer to and five")
	t:shows("for the agent")
end)

test("the dock has the agents too, and Enter on one opens it", function()
	local s = start("", { plugins = ", 'mote.dock'" })
	ok(s, task("count to HOLD three"))
	s:until_loopback("count to HOLD three")
	local t = s:terminal()
	t:shows({ "1 agent", "Agents\n╰ ", " Look around · " })
	t:press("down")
	t:shows({ "general · running", "enter open" })
	t:press("enter")
	t:shows(BACK)

	-- The first row of the dock then goes back.
	t:press("down")
	t:shows({ "enter open", "main", "· open" })
	t:press("up")
	t:press("enter")
	t:hides(BACK)

	-- An agent that is stopped while it is on screen leaves the main one there.
	s:command("drive", "show", "a1")
	t:shows(BACK)
	s:command("drive", "stop", "a1")
	t:printed("Agent general has ended")
	t:hides(BACK)
end)

local function list(s, width, height)
	local rows, spans = s:view("agents", { width = width, height = height or 0, now_ms = 0 })
	return rows or {}, spans
end

test("/agents opens and stops an agent without a dock", function()
	local s = start()
	ok(s, task("count to HOLD three"))
	s:until_loopback("count to HOLD three")
	local t = s:terminal()
	t:send("/agents")
	t:shows({ "Agents", "general (a1)", "running", "Look around" })
	t:press("enter")
	t:shows({ "Open", "Stop", "Back" })
	t:press("enter")
	t:shows(BACK)
	t:press("escape")
	t:hides(BACK)

	t:send("/agents")
	t:shows("general (a1)")
	t:press("enter")
	t:shows({ "Open", "Stop" })
	t:press("down", "enter")
	s:eventually(function() eq(list(s, 80), {}) end)
	t:send("/agents")
	t:shows({ "general (a1)", "stopped" })
end)

test("the list of agents fits its width and height", function()
	local s = start("widget = { max_rows = 2, frames = { '*' } },", {
		files = { [".agents/agents/reviewer.md"] = "---\ndescription: x\ncolor: warning\n---\nHi" },
	})
	eq(list(s, 80), {}, "nothing runs")

	ok(s, task("HOLD one", { agent = "reviewer", title = "Check the whole session diff" }))
	local wide, spans = list(s, 80)
	eq(wide[1], "Agents")
	eq(wide[2]:find("╰ * reviewer · m · Check the whole session diff · ", 1, true), 1, wide[2])
	eq(wide[2]:sub(-#" · thinking"), " · thinking", wide[2])
	eq(spans[2][4], { text = "reviewer", token = "warning" })

	-- The name goes first, then the end of the title. The time stays.
	for _, width in ipairs({ 44, 36 }) do
		local narrow = list(s, width)[2]
		lacks(narrow, "reviewer")
		has(narrow, "Check")
		has(narrow, "s · ")
		assert(utf8.len(narrow) <= width, narrow)
	end

	ok(s, task("HOLD two"))
	ok(s, task("HOLD three"))
	local many = list(s, 80)
	eq(#many, 4)
	eq(many[3]:find("│ * m · Look around · ", 1, true), 1, many[3])
	eq(many[4], "╰ +1 more")

	-- With less room, the last row still says how many there are.
	for _, case in ipairs({ { 3, "╰ +2 more" }, { 2, "╰ +3 more" }, { 1, "╰ +3 more" } }) do
		local few = list(s, 80, case[1])
		eq({ #few, few[case[1]] }, { case[1], case[2] })
	end
end)

test("the list of agents takes other parts, words and a drawing of its own", function()
	local parts = "widget = { heading = '', frames = {}, separator = ' / ', rail = { last = '> ' }, "
		.. "parts = { 'id', 'title', 'activity', 'model' }, words = { thinking = 'busy' } },"
	local own = [[widget = { render = function(runs, ctx, default)
		return { text = #runs .. ' of ' .. ctx.width .. ' ' .. runs[1].title .. ' ' .. #default.lines }
	end },]]
	for _, case in ipairs({ { parts, { "> a1 / Look around / busy / m" } }, { own, { "1 of 60 Look around 2" } } }) do
		local s = start(case[1])
		ok(s, task("HOLD one"))
		eq(list(s, 60), case[2])
	end
	local s = start("widget = false,")
	ok(s, task("HOLD one"))
	fails("no view", function() list(s, 60) end)
end)

test("a look can draw the row that names another session", function()
	local own = "return { text = '<< ' .. ctx.title .. ' ' .. ctx.detail .. ' ' .. ctx.token .. "
		.. "(ctx.active and ' at work ' or ' ') .. ('x'):rep(200) }"
	local native = " Agent general · m · Look around "
	for _, case in ipairs({
		{ own, "<< Agent general m · Look around accent at work xx", false },
		{ "return nil", native, true },
		{ "return false", "Message general…", false },
		{ "error('no')", native, true },
	}) do
		local body, wanted = case[1], case[2]
		local s = start("widget = false,", { init = ("mote.ui.register_shown(function(ctx) %s end)"):format(body) })
		if body:find("error", 1, true) then s:expect_diagnostic("no") end
		ok(s, task("count to HOLD three"))
		s:until_loopback("count to HOLD three")
		local t = s:terminal()
		s:command("drive", "show", "a1")
		t:printed("count to HOLD three")
		local live = t:shows(wanted, ("x"):rep(100))
		eq(live:find(BACK, 1, true) ~= nil, case[3], body .. ": " .. live)
		t:press("escape")
		t:printed("started general")
		t:hides("<<")
	end
end)

test("a look can turn the list of agents off, and another brings it back", function()
	local s = start("", {
		plugins = [[, { 'mote.ui.presets', opts = { looks = {
			bare = function() return { subagents = { widget = false } } end,
		} } }]],
	})
	ok(s, task("HOLD one"))
	has(table.concat(list(s, 60), "\n"), "Look around")
	s:command("preset", "bare")
	eq(list(s, 60), {})
	s:command("preset", "mote")
	has(table.concat(list(s, 60), "\n"), "Look around")
end)
