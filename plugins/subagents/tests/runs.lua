-- Agents that run: what they are told and may use, their answers, and what
-- limits, options and a reload change. Each is the real program with a scripted
-- model on loopback.

local MODELS = "models = { { name = 'm', connection = 'box', model = 'm' }, "
	.. "{ name = 'fast', connection = 'box', model = 'small' } }"

-- A command of the user's own, built on what the plugin exports.
local COMMAND = [[{ name = "me.agents", setup = function()
	mote.commands.register("drive", function(ctx)
		mote.extensions.get("mote.subagents", ctx.arguments[1])(ctx.arguments[2])
	end, { description = "Show or stop an agent" })
end },]]

local REVIEWER = [[
---
name: reviewer
description: Finds bugs
  in a diff
tools:
  - read
  - process
model: fast
---

Review only the diff.
]]

local function agent_file(header, body) return "---\n" .. header .. "\n---\n" .. (body or "Hi") end

-- A session with the plugin. `opts` are fields of its options, and `agents` are
-- files of the project.
local function start(opts, agents, more)
	local files = {}
	for name, text in pairs(agents or {}) do
		files[".agents/agents/" .. name] = text
	end
	more = more or {}
	return open({
		plugins = (more.before or "")
			.. ("{ 'mote.subagents', opts = { %s %s } }, 'mote.processes'"):format(opts or "", more.models or MODELS),
		entries = COMMAND .. (more.entries or ""),
		init = more.init,
		files = files,
		loopback = more.loopback or {},
	})
end

local function task(text, more)
	local args = { action = "start", task = text, title = "Look around", model = "m" }
	for key, value in pairs(more or {}) do
		args[key] = value
	end
	return args
end

local function waiting(text, more)
	local args = task(text, more)
	args.wait = true
	return args
end

local DEEP = 'CALL agent {"action":"start","task":"deep down","title":"Deep","model":"m"}'

local function set(list)
	local out = {}
	for _, item in ipairs(list) do
		out[item] = true
	end
	return out
end

local function ok(s, args)
	local text, status = s:call("agent", args)
	eq(status, "succeeded", text)
	return text
end

local function refused(s, args, part)
	local text, status = s:call("agent", args)
	eq(status, "failed", text)
	has(text, part)
end

local function ends_with(text, part) eq(text:sub(-#part), part, text) end

test("an agent answers with a message and goes on when told more", function()
	local s = start()
	eq(
		ok(s, task("count to HOLD three")),
		"Agent general (a1) started on m: Look around\nYou get a message with its answer."
	)
	has(ok(s, { action = "list" }), "a1  general  running, ")
	s:expect_answers(1)
	s:release_loopback()
	ends_with(s:message("Agent general (a1) finished after"), "s on m: Look around\n\nanswer to count to HOLD three")

	-- It is told who it is, and has neither `process` nor what hides it.
	local asked = s:asked_loopback("count to")[1]
	eq(asked.prompt:find("You are `general`, a subagent in Mote. ", 1, true), 1, asked.prompt)
	lacks(asked.prompt, "You are Mote")
	has(asked.prompt, "Say what you did not check")
	local tools = set(asked.tools)
	eq({ tools.read, tools.agent, tools.process }, { true, true })

	local text = ok(s, { action = "message", id = "a1", text = "and four?", wait = true })
	ends_with(text, "answer to and four?")
	lacks(text, "child thinking is not its answer")
	has(s:asked_loopback("and four?")[1].messages, "count to HOLD three")
	text = ok(s, { action = "output", id = "a1" })
	has(text, ": finished, m, ")
	has(text, ", 1.2k tokens, Look around\nAnswer:\nanswer to and four?")
	eq(#s:messages(), 1, "a waiting call reports itself")
end)

test("agents come from the nearest file and broken ones are named", function()
	local s = start("", {
		["reviewer.md"] = REVIEWER,
		["secret.md"] = agent_file("description: Not for you\nhidden: true", "Whisper."),
		["general.md"] = agent_file("description: 'Mine: all # of it' # really", "My own words."),
		["red.md"] = agent_file("description: x\ncolor: red"),
		["odd.md"] = agent_file("description: x\npermissionMode: plan", ""),
		["bare.md"] = "Just text",
		["none.md"] = agent_file("name: none"),
		["lost.md"] = agent_file("description: x\ntools: read, teleport"),
		["notes.txt"] = "not an agent",
	})
	ok(s, { action = "start", agent = "reviewer", task = "check", wait = true })
	local asked = s:asked_loopback("check")[1]
	eq(asked.model, "small")
	eq(asked.tools, { "read" }, "`hide` wins over the file")
	has(asked.messages, "Review only the diff.")

	local first = s:requests()[1]
	has(first, "- reviewer (fast): Finds bugs in a diff")
	has(first, "- general (needs a `model`): Mine: all # of it")
	lacks(first, "Not for you")

	refused(
		s,
		{ action = "start", agent = "odd", task = "x" },
		"there is no agent odd; there is: general, lost, reviewer"
	)
	local text = s:call("agent", { action = "start", agent = "lost", task = "x", model = "m" })
	has(text, "agent lost wants a tool that does not exist: teleport")
	ok(s, waiting("psst", { agent = "secret" }))
end)

test("an agent may start one more level and waits for it", function()
	local s = start()
	local text = ok(s, waiting(DEEP))
	has(text, "answer to Agent general (a1) finished after")
	ends_with(text, "answer to deep down")
	local upper = s:asked_loopback("CALL ")[1]
	local lower
	for _, asked in ipairs(s:asked_loopback("deep down")) do
		if asked.newest == "deep down" then lower = asked end
	end
	eq(set(upper.tools).agent, true)
	eq(set(lower.tools).agent, nil, "two levels, no more")
	has(upper.messages, "Do the work yourself")
	lacks(lower.messages, "Do the work yourself")
end)

test("limits queue a waiting call and refuse the others", function()
	local s = start("max_running = 1,")
	ok(s, task("HOLD one"))
	refused(s, task("two"), "1 agents are running, which is the limit")
	local id = s:expect_call("agent", waiting("three"))
	s:expect_answers(1)
	s:start("go")
	s:linger(300)
	eq(s:asked_loopback("three"), {}, "it waits for its place")
	s:release_loopback()
	s:eventually(function() s:result(id) end)
	local text, status = s:result(id)
	eq(status, "succeeded", text)
	eq(text:find("Agent general (a2) finished", 1, true), 1, text)
	s:message("Agent general (a1) finished")
end)

test("a running agent is corrected and stopped", function()
	local s = start()
	ok(s, task("HOLD on"))
	s:until_loopback("HOLD on")
	eq(ok(s, { action = "message", id = "a1", text = "be brief" }), "Agent general (a1) reads this at its next step.")
	eq(ok(s, { action = "stop", id = "a1" }), "Agent general (a1): stopped.")

	-- The agent knows what it stopped, but not what the user did.
	ok(s, task("HOLD again"))
	s:command("drive", "stop", "a2")
	s:linger(100)
	s:turn("next")
	eq(s:messages(), { "The user stopped agent general (a2): Look around" })
	refused(s, { action = "output", id = "a9" }, "there is no agent run a9")
end)

test("stopping the turn stops the agent it waits for", function()
	local s = start()
	s:expect_call("agent", waiting("HOLD here"))
	s:start("go")
	s:until_loopback("HOLD here")
	s:interrupt(1)
	s:idle()
	s:eventually(function() has(ok(s, { action = "list" }), "a1  general  stopped") end)
	eq(s:messages(), {})
end)

test("stopping a retried turn stops the agent it waits for", function()
	local s = start()
	s:expect_failure()
	assert(not pcall(s.run, s, "go"), "the turn to retry fails")
	s:expect_call("agent", waiting("HOLD here"))
	local turn = s:retry()
	s:until_loopback("HOLD here")
	s:interrupt(turn)
	s:idle()
	s:eventually(function() has(ok(s, { action = "list" }), "a1  general  stopped") end)
	eq(s:messages(), {})
end)

test("hidden tools are gone also for the agents an agent starts and after a reload", function()
	local s = start("", {
		["careful.md"] = agent_file("description: x\nhide: write, ed*, teleport"),
		["both.md"] = agent_file("description: x\ntools: read, edit\nhide: edit"),
	})
	ok(s, waiting(DEEP, { agent = "careful" }))
	local deep
	for _, asked in ipairs(s:asked_loopback("deep down")) do
		if asked.newest == "deep down" then deep = asked end
	end
	for _, asked in ipairs({ s:asked_loopback("CALL ")[1], deep }) do
		local tools = set(asked.tools)
		eq({ tools.read, tools.shell, tools.write, tools.edit, tools.process }, { true, true })
	end

	s:reload()
	ok(s, { action = "message", id = "a1", text = "go on", wait = true })
	eq(set(s:asked_loopback("go on")[1].tools).write, nil)

	ok(s, waiting("check", { agent = "both" }))
	eq(s:asked_loopback("check")[1].tools, { "read" }, "`hide` wins over `tools`")
	-- Only an agent that has the tool hears about starting agents.
	for _, case in ipairs({ { "CALL ", true }, { "check", false } }) do
		local prompt = s:asked_loopback(case[1])[1].prompt
		for _, about in ipairs({ "# Agents", "Start another agent" }) do
			eq(prompt:find(about, 1, true) ~= nil, case[2], case[1] .. ": " .. about)
		end
	end
	-- What one agent may not use, the main one still can.
	local text, status = s:call("write", { path = "a", content = "b" })
	eq(status, "succeeded", text)
end)

local function readme()
	local file = assert(io.open("plugins/subagents/README.md"))
	local text = file:read("a")
	file:close()
	return text
end

-- What the README says from `from` up to `to`.
local function part(from, to)
	local text = readme()
	local first = assert(text:find(from, 1, true), from)
	return text:sub(first, assert(text:find(to, first, true), to) - 1)
end

test("the recipe of the README leaves a plugin out of agents", function()
	local top = part("local text = os.getenv", "```")
	local every = part('{ "mote.infinite-context", enabled = os.getenv', "\n")
	local named = part('{ "mote.infinite-context", enabled = agent', "\n")
	for _, case in ipairs({ { every, false }, { named, true } }) do
		local entry, general_has_it = case[1], case[2]
		local s = start("", { ["reviewer.md"] = agent_file("description: x") }, { before = entry .. " ", init = top })
		for _, one in ipairs({ { "general", general_has_it }, { "reviewer", false } }) do
			ok(s, waiting("ask " .. one[1], { agent = one[1] }))
			local tools = set(s:asked_loopback("ask " .. one[1])[1].tools)
			eq(tools.read, true)
			eq(tools.infinite_context_search == true, one[2], one[1])
		end
		has(s:requests()[1], '"infinite_context_search"')
	end
end)

test("an agent from before a reload still answers and goes on", function()
	local s = start()
	ok(s, waiting("remember the number 7"))
	s:reload()
	eq(ok(s, { action = "list" }), "a1  general  saved, m  Look around")
	eq(
		ok(s, { action = "output", id = "a1" }),
		"Agent general (a1): saved, m, Look around\nAnswer:\nanswer to remember the number 7"
	)
	ok(s, { action = "message", id = "a1", text = "which number?", wait = true })
	has(s:asked_loopback("which number?")[1].messages, "remember the number 7")
	eq(ok(s, waiting("new")):find("Agent general (a2) finished", 1, true), 1)
end)

test("launch, prompt and notify change or refuse a run", function()
	local s = start([[
		launch = function(run)
			if run.task:find("forbidden") then return nil, "not today" end
			run.model, run.tools = "small", { "re*" }
			return run
		end,
		prompt = function(default, run) return "You are " .. run.agent .. "." end,
		notify = function(run, event) return { text = run.id .. " " .. event.kind .. " " .. run.answer } end,
	]])
	refused(s, task("forbidden fruit"), "not today")
	ok(s, task("HOLD it"))
	s:expect_answers(1)
	s:release_loopback()
	eq(s:message("a1"), "a1 finished answer to HOLD it")
	local asked = s:asked_loopback("HOLD it")[1]
	eq(asked.model, "small")
	eq(asked.tools, { "read" })
	has(asked.messages, "You are general.")
	lacks(asked.messages, "a subagent in Mote")
end)

test("an agent that cannot start says why", function()
	local s = start("launch = function(run) run.connection = 'nowhere' return run end,")
	local text, status = s:call("agent", task("anything"))
	eq(status, "failed", text)
	has(text, "agent general (a1) could not start: ")
	has(text, "nowhere")
	s:linger(200)
	eq(s:messages(), {})
end)

-- Another plugin starts an agent, follows it and shows its rows.
local FRIEND = [[{ name = "friend", setup = function()
	local seen = {}
	mote.on("subagents.changed", function(event) seen[#seen + 1] = event.what end)
	local function agents(name) return mote.extensions.get("mote.subagents", name) end
	mote.commands.register("ask", function(ctx)
		local run = agents("start")({ task = ctx.arguments[1], agent = "secret", connection = "box", model = "m" })
		assert(run.running and run.pid and run.title == "HOLD the line")
	end)
	mote.commands.register("tell", function(ctx) agents("message")("a1", ctx.arguments[1]) end)
	mote.ui.register_view({ id = "seen", area = "above-composer", render = function()
		local rows = agents("dock_rows")()
		local row = rows[1]
		local run = agents("list")()[1]
		return { text = mote.json.encode({ seen = table.concat(seen, " "), status = row and row.status,
			detail = row and row.detail, rows = #rows, answer = run and run.answer, can_stop = row and row.stop ~= nil }) }
	end })
end },]]

test("another plugin starts an agent, and silence is reported once", function()
	local s = start("quiet_after = 2,", nil, {
		entries = FRIEND,
		models = "",
	})
	s:write_file("../home/.agents/agents/secret.md", agent_file("description: Not for the model\nhidden: true"))
	s:reload()
	local function shown() return (s:view("seen", {}))[1] end
	local function warnings()
		local count = 0
		for _, message in ipairs(s:messages()) do
			if message:find("no progress", 1, true) then count = count + 1 end
		end
		return count
	end
	s:command("ask", "HOLD the line")
	local row = shown()
	has(row, '"status":"running, ')
	has(row, '"detail":"HOLD the line"')
	has(row, '"can_stop":true')

	s:until_loopback("HOLD the line")
	s:turn("not yet")
	eq(warnings(), 0)
	-- The report wakes the main agent. No terminal is attached: the runtime's
	-- clock alone gets here.
	s:expect_answers(1)
	ends_with(s:message("has shown no progress"), "s: HOLD the line\nLast: nothing yet")
	-- Once is enough while nothing changes.
	s:linger(3000)
	s:turn("still nothing")
	eq(warnings(), 1)

	s:expect_answers(1)
	s:release_loopback()
	ends_with(s:message("Agent secret (a1) finished"), "answer to HOLD the line")
	-- It answered, so its last sign of life starts no wait that ends.
	s:linger(3000)
	s:turn("after the end")
	eq(warnings(), 1)
	row = shown()
	has(row, '"answer":"answer to HOLD the line"')
	has(row, '"rows":0')
	has(row, '"seen":"started ')
	has(row, ' ended"')

	s:expect_answers(1)
	s:command("tell", "thanks")
	s:message("answer to thanks")
end)

local function exists(path) return (os.rename(path, path)) == true end

-- The recipe in the README, as it is written there.
test("the recipe of the README gives each run its own worktree", function()
	local launch = part("launch = function(run)\n", "\nend\n") .. "\nend"
	local s = start(launch .. ",")
	local setup = "git init -q && git -c user.name=t -c user.email=t@example.com commit -q --allow-empty -m one"
	local text, status = s:call("shell", { command = setup })
	eq(status, "succeeded", text)
	local work = s:work()
	local folders = {}
	for _ = 1, 2 do
		local answer = ok(s, waiting('CALL shell {"command":"pwd"}'))
		local folder = assert(answer:match("(" .. work:gsub("%p", "%%%0") .. "/%.worktrees/general%-[%d%-]+)"), answer)
		folders[folder] = true
		assert(not exists(folder .. "/.mote"))
	end
	local count = 0
	for _ in pairs(folders) do
		count = count + 1
	end
	eq(count, 2)
	assert(exists(work .. "/../store/agent-sessions/sessions.sqlite3"))
	assert(not exists(work .. "/.mote"))
	-- Both conversations can be reopened from the store of the main session.
	ends_with(ok(s, { action = "message", id = "a1", text = "more", wait = true }), "answer to more")
end)

test("a store override accepts paths from the session and from home", function()
	for _, case in ipairs({ { "custom agents", "/custom agents" }, { "~/custom agents", "/../home/custom agents" } }) do
		local s = start(("store = %q,"):format(case[1]))
		ok(s, waiting("where is this saved?"))
		assert(exists(s:work() .. case[2] .. "/sessions.sqlite3"), case[1])
		assert(not exists(s:work() .. "/../store/agent-sessions"))
	end
end)

test("the general agent needs a model unless an option gives one", function()
	local function count(model) return { action = "start", task = "count", wait = true, model = model } end
	local function models(s)
		local out = {}
		for _, asked in ipairs(s:asked_loopback("count")) do
			out[#out + 1] = asked.model
		end
		return out
	end
	local s = start()
	refused(s, count(), "agent general has no model of its own, so name a `model`: m, fast")
	-- With `models`, a call can name no other.
	local _, status = s:call("agent", count("huge"))
	eq(status, "rejected")
	eq(models(s), {})

	s = start("general = { model = 'fast' },")
	ok(s, count())
	eq(models(s), { "small" })
	has(s:requests()[1], "- general (fast): ")
	-- A call still has the last word.
	ok(s, count("m"))
	eq(models(s), { "small", "m" })

	-- The option is for the agent that comes with the plugin.
	s = start("general = { model = 'fast' },", { ["general.md"] = agent_file("description: Mine") })
	refused(s, count(), "agent general has no model")
end)

test("an agent can inherit the model and says which one it got", function()
	-- Without `models`, `/model` says which there are. The scripted model of the
	-- main session is none that an agent has.
	local s = start("general = { model = 'inherit' }", nil, { models = "", loopback = { model = "small" } })
	local args = { action = "start", task = "count to HOLD three", title = "Count", model = "huge" }
	refused(s, args, "an agent cannot have the model huge; there is: ")
	args.model = nil
	eq(ok(s, args):find("Agent general (a1) started on small: Count", 1, true), 1)
	eq(s:until_loopback("count to HOLD three").model, "small")
	eq(ok(s, { action = "list" }):find("a1  general  running, small, ", 1, true), 1)
	local first = s:requests()[1]
	has(first, "- general (your model): ")
	has(first, "Models an agent can have: ")
	has(first, " (yours)")
end)

test("the general agent can be left out", function()
	local s = start("general = false,", { ["reviewer.md"] = REVIEWER })
	refused(s, task("count"), "start needs an `agent`; there is: reviewer")
	local first = s:requests()[1]
	lacks(first, "- general")
	has(first, "- reviewer (fast): ")
end)

test("a call goes before the file, and the file before the model", function()
	local s = start(
		[[general = { effort = 'high' }, launch = function(run)
			return nil, table.concat({ run.connection or '-', run.model or '-', run.effort or '-' }, ' ')
		end,]],
		{
			["own.md"] = agent_file("description: x\nmodel: quick\neffort: max"),
			["same.md"] = agent_file("description: x\nmodel: inherit"),
			["other.md"] = agent_file("description: x\nmodel: anything"),
			["plain.md"] = agent_file("description: x\nmodel: quick"),
		},
		{
			models = "models = { { name = 'quick', connection = 'box', model = 'small', effort = 'low' }, "
				.. "{ connection = 'box', model = 'm' } }",
		}
	)
	for _, case in ipairs({
		{ "general", "m", nil, "box m high" },
		{ "general", "quick", nil, "box small low" },
		{ "general", "quick", "off", "box small off" },
		{ "own", nil, nil, "box small max" },
		{ "own", "m", nil, "box m max" },
		{ "plain", nil, nil, "box small low" },
		{ "same", nil, nil, "- - -" },
		{ "same", nil, "medium", "- - medium" },
		{ "other", nil, nil, "- anything -" },
	}) do
		local args = { action = "start", agent = case[1], task = "x", model = case[2], effort = case[3] }
		refused(s, args, "runtime error: " .. case[4])
	end
end)
