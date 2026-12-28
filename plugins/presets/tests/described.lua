-- A tool that says what its calls do, drawn by each look. The words are the
-- tool's, and the look puts them in its own style.

-- `fetch` and `count` say what the call's arguments tell them to.
local TOOLS = [==[
	for _, name in ipairs({ "fetch", "count" }) do
		mote.tools.register({
			name = name,
			description = "A tool of the test",
			schema = { type = "object" },
			execute = function() return "" end,
			display = { label = name, describe = function(call)
				local verbs = call.args.verbs
				local verb = call.status == "running" and verbs[1] or call.status == "error" and verbs[3] or verbs[2]
				local body = call.output ~= "" and call.output or false
				return { verb = verb, subject = call.args.subject, detail = call.args.detail, body = body }
			end },
		})
	end
]==]

local LOOKS = { "mote", "codex", "claude-code", "quiet" }

local function on(look)
	return open({
		init = TOOLS,
		plugins = ("'mote.tools', { 'mote.ui.presets', opts = { preset = '%s' } }"):format(look),
	})
end

local START = { verbs = { "Starting", "Started", "Could not start" }, subject = "web", detail = "npm run dev" }
local STOP = { verbs = { "Stopping", "Stopped", "Could not stop" }, subject = "web" }
local TELL = { verbs = { "Telling", "Told", "Could not tell" }, subject = "reviewer", detail = "also web.rs" }

-- One of each: running, worked, failed and without a detail.
local CALLS = {
	{ "fetch", START },
	{ "fetch", START, "succeeded", "listening on 80" },
	{ "fetch", START, "failed", "port in use" },
	{ "fetch", STOP, "succeeded", "" },
	{ "count", TELL, "succeeded", "reviewer reads this at its next step." },
}

local function joined(rows)
	local out = {}
	for index, row in ipairs(rows) do
		out[index] = (row:gsub("%s+$", ""))
	end
	return "\n" .. table.concat(out, "\n") .. "\n"
end

-- Each call by itself, one after the other.
local function each(s, calls, options)
	local out = {}
	for _, call in ipairs(calls) do
		for _, row in ipairs(s:group({ call }, options)) do
			out[#out + 1] = row
		end
	end
	return joined(out)
end

local function width_of(row) return utf8.len(row) end

test("codex puts the detail after the subject, in brackets", function()
	local shown = each(on("codex"), CALLS, { width = 100 })
	for _, row in ipairs({
		"• Starting web (npm run dev)",
		"• Started web (npm run dev)",
		"  └ listening on 80",
		"• Could not start web (npm run dev)",
		"  └ port in use",
		"• Stopped web",
		"• Told reviewer (also web.rs)",
	}) do
		assert(shown:find("\n" .. row .. "\n", 1, true), row .. " in" .. shown)
	end
	lacks(shown, "Called")
end)

test("claude-code names the tool and says what it did below", function()
	local shown = each(on("claude-code"), CALLS, { width = 100 })
	for _, row in ipairs({
		"⏺ Fetch(web)",
		"  ⎿  Starting web…",
		"  ⎿  Started web (npm run dev)",
		"     listening on 80",
		"  ⎿  Could not start web (npm run dev)",
		"     port in use",
		"⏺ Count(reviewer)",
		"  ⎿  Told reviewer (also web.rs)",
	}) do
		assert(shown:find("\n" .. row .. "\n", 1, true), row .. " in" .. shown)
	end
end)

test("quiet keeps one row for a call, and groups by tool", function()
	local s = on("quiet")
	local shown = each(s, CALLS, { width = 100 })
	for _, text in ipairs({
		"starting web · npm run dev · 1 running",
		"started web · npm run dev",
		"could not start web · npm run dev",
		"told reviewer · also web.rs",
	}) do
		has(shown, text)
	end
	local together = { table.unpack(CALLS) }
	together[#together + 1] = CALLS[#CALLS]
	local first = s:group(together, { width = 120 })[1]
	for _, text in ipairs({ "fetch 4", "count 2", "1 failed", "1 running" }) do
		has(first, text)
	end
end)

test("every look fits every call and keeps a subject at every width", function()
	for _, look in ipairs(LOOKS) do
		local s = on(look)
		for _, width in ipairs({ 20, 40, 100 }) do
			local together = s:group(CALLS, { width = width })
			local alone = each(s, CALLS, { width = width })
			has(alone:lower(), "web")
			for _, row in ipairs(together) do
				assert(width_of(row) <= width, ("%s at %d: %s"):format(look, width, row))
			end
			for row in alone:gmatch("[^\n]+") do
				assert(width_of(row) <= width, ("%s at %d: %s"):format(look, width, row))
			end
		end
	end
end)

test("an expanded call shows all of its output in every look", function()
	local output =
		"Process web (p1): running, pid 7.\nOutput:\nlistening on 80\none\ntwo\nthree\nfour\nfive\nsix\nseven"
	for _, look in ipairs(LOOKS) do
		local s = on(look)
		for _, status in ipairs({ "succeeded", "failed" }) do
			local shown = joined(s:group({ { "fetch", START, status, output } }, { width = 200, expanded = true }))
			for line in output:gmatch("[^\n]+") do
				assert(shown:find(line, 1, true), ("%s lost %q in%s"):format(look, line, shown))
			end
		end
	end
end)

test("a described call reads the same next to a shell command", function()
	for _, look in ipairs(LOOKS) do
		local shown = joined(on(look):group({
			{ "shell", { command = "ls" }, "succeeded", "src\nexit 0" },
			{ "fetch", START, "succeeded", "running, pid 7\nlistening on 80" },
		}, { width = 100, expanded = true }))
		for _, text in ipairs({ "src", "running, pid 7", "listening on 80" }) do
			assert(shown:find(text, 1, true), ("%s lost %q in%s"):format(look, text, shown))
		end
		has(shown:lower(), "started web")
	end
end)

test("a stopped call is not told as done in any look", function()
	for _, look in ipairs(LOOKS) do
		local shown = joined(on(look):group({ { "fetch", START, "cancelled", "" } }, { width = 100 })):lower()
		lacks(shown, "started")
		has(shown, "web")
		eq(select(2, shown:gsub("npm run dev", "")), 1, look .. shown)
		assert(shown:find("cancelled", 1, true) or shown:find("interrupted", 1, true), look .. shown)
	end
end)
