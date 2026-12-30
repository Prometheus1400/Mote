-- The rows of the footer. Two more plugins give it items, and one of them fails
-- while the phase is `bad`.

local OTHERS = [[
	local function items(name, get)
		return { name = name, setup = function() mote.extensions.export("line_items", get) end }
	end
	OTHERS = {
		items("me.files", function()
			return {
				{ id = "behind", text = "2 behind", token = "warning" },
				{ id = "changed", spans = { { text = "+3", token = "success" }, { text = "\n-1", token = "error" } } },
			}
		end),
		items("me.weak", function(ctx)
			if ctx.phase == "bad" then error("no network", 0) end
			return {}
		end),
	}
]]

local function start(opts, more)
	return open({
		init = OTHERS,
		entries = "OTHERS[1], OTHERS[2],",
		plugins = ("{ 'mote.line', opts = %s }%s"):format(opts or "{}", more or ""),
	})
end

local FACTS = {
	surface = "status",
	height = 24,
	theme = "default-dark",
	now_ms = 5000,
	active = false,
	phase = "idle",
	step = 0,
	attempt = 1,
	queued_count = 0,
	cwd = "~/mote",
	branch = "main",
	provider = "openai",
	model = "gpt-5",
	effort = "medium",
	effort_effective = "medium",
	thinking_visible = false,
	context_window = 200000,
	context_used = 50000,
}

-- `false` in `fields` is a fact that is not known.
local function draw(s, width, fields)
	local ctx = { width = width }
	for key, value in pairs(FACTS) do
		ctx[key] = value
	end
	for key, value in pairs(fields or {}) do
		if value == false then
			ctx[key] = nil
		else
			ctx[key] = value
		end
	end
	local rows, spans = s:draw("status", ctx)
	for _, row in ipairs(rows) do
		eq(utf8.len(row) <= width, true, row)
	end
	return rows, spans
end

local function token(row, text)
	for _, span in ipairs(row) do
		if span.text:find(text, 1, true) == 1 then return span.token end
	end
	error("no span " .. text)
end

test("it shows facts and the items of every plugin", function()
	local s = start()
	local rows, spans = draw(s, 90)
	eq(#rows, 1)
	eq(rows[1]:find("~/mote · on main · 2 behind · +3 -1   ", 1, true), 1)
	eq(rows[1]:sub(-#" gpt-5 · medium · 25% context"), " gpt-5 · medium · 25% context")
	eq(utf8.len(rows[1]), 90)
	eq({ token(spans[1], "2 behind"), token(spans[1], "+3") }, { "warning", "success" })

	-- When it is too narrow, the longest items on the left are shortened first,
	-- so a deep directory does not push out what comes after it.
	rows = draw(s, 80, { cwd = "~/work/a-long-name/.worktrees/topic" })
	eq(rows[1]:find("…name/.worktrees/topic · on main · 2 behind · +3 -1 ", 1, true), 1)
	has(rows[1], "gpt-5 · medium · 25% context")
	eq(utf8.len(rows[1]), 80)
	eq(#draw(s, 20), 1)
end)

test("an item marked first comes before the entries on its side", function()
	local entries = [[{ name = "me.lead", setup = function()
		mote.extensions.export("line_items", function() return {
			{ id = "mode", text = "NORMAL", first = true }, { id = "other", text = "other" },
		} end)
	end },]]
	local s = open({ entries = entries, plugins = "'mote.line'" })
	local rows = draw(s, 90)
	eq(rows[1]:find("NORMAL · ~/mote · on main · other ", 1, true), 1)
	eq(rows[1]:sub(-#" gpt-5 · medium · 25% context"), " gpt-5 · medium · 25% context")

	-- An entry that names it chooses its place.
	local named = open({
		entries = entries,
		plugins = "{ 'mote.line', opts = { lines = { { left = { 'cwd', 'me.lead/mode' } } } } }",
	})
	eq(draw(named, 90), { "~/mote · NORMAL" })
end)

test("thinking visibility follows effort in every look", function()
	for _, look in ipairs({ "default", "codex", "claude-code" }) do
		local preset = look ~= "default" and (", { 'mote.ui.presets', opts = { preset = '%s' } }"):format(look)
		local s = start("{}", preset)
		local rows, spans = draw(s, 120, { thinking_visible = true })
		has(rows[1], "medium · thinking visible")
		eq(token(spans[1], "thinking visible"), "message.thinking")
		lacks(draw(s, 120)[1], "thinking visible")
	end
end)

test("what is not known is left out, and nothing at all takes no row", function()
	local rows = draw(start(), 90, { branch = false, effort = false, context_used = false })
	eq(rows[1]:find("~/mote · 2 behind", 1, true), 1)
	eq(rows[1]:sub(-#" gpt-5 · 200k window"), " gpt-5 · 200k window")
	eq(draw(start("{ lines = { { left = { 'queued', 'phase', 'elapsed', 'me.weak' } } } }"), 90), {})
end)

test("the hint of a nearly full context can be changed or left out", function()
	local function shown(settings)
		local s = start("{ lines = { { left = { 'context' } } }, items = { context = " .. settings .. " } }")
		return draw(s, 90, { context_used = 190000 })[1]
	end
	has(shown("{ hint = '/handoff' }"), "95% context · /handoff")
	local bare = shown("{ hint = false }")
	has(bare, "95% context")
	lacks(bare, "·")
end)

test("the context warns as it fills and says why it is not known", function()
	local s = start("{ lines = { { left = { 'context' } } } }")
	for _, case in ipairs({
		{ { context_used = 158000 }, "79% context", "text.muted" },
		{ { context_used = 160000 }, "80% context", "warning" },
		{ { context_used = 180000 }, "90% context · /compact", "error" },
		{ { context_used = false, context_unknown = "compacted" }, "context compacted", "text.muted" },
		{ { context_used = false, context_unknown = "uncounted" }, "context unknown", "text.muted" },
	}) do
		local rows, spans = draw(s, 60, case[1])
		eq({ (rows[1]:gsub("%s+$", "")), spans[1][#spans[1]].token }, { case[2], case[3] })
	end
end)

test("rows, items and their settings can be chosen", function()
	local s = start([[{
		margin = 0,
		separator = ' | ',
		lines = {
			{ left = { 'me.files/changed', function(ctx) return ctx.model .. '!' end } },
			{ left = { 'queued' } },
			{ left = { { '*', label = 'files ' } }, right = { { 'provider', min_width = 60 }, 'elapsed' }, separator = ' ' },
		},
		items = { ['me.files'] = { token = 'accent' } },
	}]])
	local rows, spans = draw(s, 60, { active = true, now_ms = 1000 })
	eq(#rows, 2, "the row without items takes no space")
	eq(rows[1], "+3 -1 | gpt-5!")
	eq(token(spans[1], "+3"), "accent")
	eq(rows[2]:find("files 2 behind ", 1, true), 1)
	eq(rows[2]:sub(-10), " openai 0s")

	rows = draw(s, 59, { active = true, now_ms = 66000, queued_count = 2 })
	eq(rows[2], "2 queued")
	eq(rows[3]:sub(-7), " 1m 05s")
	lacks(rows[3], "openai")
end)

test("an item can be hidden or drawn by the user, and so can the footer", function()
	local rows = draw(
		start([[{ items = {
		context = false,
		['me.files/behind'] = false,
		model = { render = function(default) return default.spans[1].text:upper() end },
	} }]]),
		90
	)
	eq(rows[1]:find("~/mote · on main · +3 -1  ", 1, true), 1)
	eq(rows[1]:sub(-#" GPT-5 · medium"), " GPT-5 · medium")
	eq((draw(start("{ render = function(default) return 'own ' .. #default.lines end }"), 90)), { "own 1" })
end)

test("an item is about the open session unless it says otherwise", function()
	local items = {}
	for _, when in ipairs({ "main", "shown", "always" }) do
		items[#items + 1] = ("{ id = '%s', text = '%s', when = '%s' }"):format(when, when, when)
	end
	local s = open({
		entries = ("{ name = 'me.when', setup = function() mote.extensions.export('line_items', function() return { %s } end) end },"):format(
			table.concat(items, ", ")
		),
		plugins = "{ 'mote.line', opts = { lines = { { left = { '*' } } } } }",
	})
	eq((draw(s, 90, { shown = false })), { "main · always" })
	eq((draw(s, 90, { shown = true })), { "shown · always" })
end)

test("an item that fails is named and the rest stays", function()
	local s = start("{ lines = { { left = { 'model', '*', function() error('oops', 0) end } } } }")
	eq((draw(s, 90, { phase = "bad" })), { "gpt-5 · 2 behind · +3 -1", "me.weak: no network", "mote.line: oops" })
end)

test("it tells plugins that it shows their line items", function()
	local s = open({
		entries = [[{ name = "me.sees", setup = function()
			mote.extensions.export("line_items", function()
				local shown = #mote.extensions.providers("shows_line_items") > 0
				return { { id = "seen", text = shown and "shown" or "hidden" } }
			end)
		end },]],
		plugins = "{ 'mote.line', opts = { lines = { { left = { '*' } } } } }",
	})
	eq((draw(s, 90)), { "shown" })
end)

test("the footer is drawn again as the time of a turn passes", function()
	local s = open({ plugins = "{ 'mote.line', opts = { lines = { { left = { 'elapsed' } } } } }" })
	local t = s:terminal_with_clock()
	local gate = s:expect({ text = "done", hold = true })
	t:send("work")
	t:shows("0s")
	t:advance(2000)
	t:shows("2s")
	gate:release()
	t:printed("done")
	t:hides("2s")
end)
