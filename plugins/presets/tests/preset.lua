-- The `/preset` command, its saved choice and each look's message prefixes.

local function start(opts, entries, files)
	return open({
		plugins = ("'mote.tools', { 'mote.ui.presets', opts = %s }"):format(opts or "{}"),
		-- After the presets, to which it adds a look.
		init = entries and "ADDS = " .. entries or nil,
		after = entries and "ADDS," or nil,
		files = files,
	})
end

local function adds(name, body)
	return ([[{ name = "me.%s", setup = function()
		mote.extensions.get("mote.ui.presets", "add")("%s", function(mote) %s end)
	end }]]):format(name, name, body or "")
end

-- The rows of a failed command, or nil in the native look.
local function drawn(s)
	return (
		s:draw("tool_group", {
			width = 100,
			calls = {
				{
					id = "1",
					name = "shell",
					kind = "command",
					status = "error",
					label = "shell",
					argument = "make",
					command = "make",
					exit = "exit 2",
					output = "no rule",
					output_lines = 1,
					children_count = 0,
				},
			},
		})
	)
end

local FRESH = {}
local function look(name)
	FRESH[name] = FRESH[name] or drawn(start(("{ preset = '%s' }"):format(name)))
	return FRESH[name]
end

-- What `/preset` says: one notice with `text`.
local function preset(s, level, text, ...)
	s:notices()
	s:command("preset", ...)
	local said = s:notices()
	eq({ #said, said[1] and said[1][1] }, { 1, level })
	has(said[1][2], text)
	return said[1][2]
end

test("each look draws thinking in its own transcript style", function()
	local s = start()
	eq(s:draw("messages", { role = "thinking" }), nil)
	for _, look in ipairs({
		{ "quiet", { " " } },
		{ "codex", { "• Thinking", "  " } },
		{ "claude-code", { "⏺ Thinking", "  ⎿  " } },
	}) do
		preset(s, "info", "preset: " .. look[1], look[1])
		local rows, spans = s:draw("messages", { role = "thinking" })
		eq(rows, look[2])
		for _, row in ipairs(spans) do
			for _, span in ipairs(row) do
				eq(span.token, "message.thinking")
			end
		end
		s:restart()
		eq(s:draw("messages", { role = "thinking" }), look[2])
	end
	preset(s, "info", "preset: mote", "mote")
	eq(s:draw("messages", { role = "thinking" }), nil)
end)

test("it lists every look and marks the current one", function()
	eq(
		preset(start(), "info", "presets"),
		"presets: mote (current), quiet, codex, claude-code, mote-minimal. Switch with /preset <name>."
	)
	eq(
		preset(start("{ preset = 'quiet' }"), "info", "presets"),
		"presets: mote, quiet (current), codex, claude-code, mote-minimal. Switch with /preset <name>."
	)
end)

test("it switches the look and says so once", function()
	local s = start()
	eq(drawn(s), nil, "no choice made, so the native look")
	preset(s, "info", "preset mote is already on", "mote")
	preset(s, "info", "preset: mote-minimal", "mote-minimal")
	eq(drawn(s), look("mote-minimal"))
	preset(s, "info", "already on", "mote-minimal")
	eq(drawn(s), look("mote-minimal"))
	preset(s, "info", "preset: codex", "codex")
	eq(drawn(s), look("codex"))
	preset(s, "info", "already on", "codex")
	eq(drawn(s), look("codex"))
	preset(s, "info", "preset: mote", "mote")
	eq(drawn(s), nil)
end)

test("the choice survives a restart, and init.lua comes before it", function()
	local s = start()
	preset(s, "info", "preset: claude-code", "claude-code")
	s:restart()
	eq(drawn(s), look("claude-code"))

	s = start("{ preset = 'codex' }")
	preset(s, "info", "preset: quiet", "quiet")
	s:restart()
	eq(drawn(s), look("codex"))
end)

test("an unknown name warns and changes nothing", function()
	local s = start("{ preset = 'quiet' }")
	has(preset(s, "warning", 'no preset "nope"', "nope"), "codex")
	preset(s, "warning", "usage", "codex", "quiet")
	eq(drawn(s), look("quiet"))
end)

test("a switch that cannot be saved still switches", function()
	local s = start("{}", nil, { ["../settings"] = "a file where the folder would be" })
	preset(s, "warning", "not saved", "codex")
	eq(drawn(s), look("codex"))
end)

test("another plugin adds a look, which Tab offers and a restart finds", function()
	local s = start("{}", adds("loud", "mote.ui.register_tool_group(function() return { lines = { 'LOUD' } } end)"))
	has(preset(s, "info", "presets"), "loud")
	eq(s:complete("preset", ""), { "mote", "quiet", "codex", "claude-code", "mote-minimal", "loud" })
	eq(s:complete("preset", "co"), { "codex" })
	preset(s, "info", "preset: loud", "loud")
	eq(drawn(s), { "LOUD" })
	s:restart()
	eq(drawn(s), { "LOUD" })
	-- Without that plugin the saved name is unknown.
	s:rewrite_init("ADDS,", "")
	s:restart()
	eq(drawn(s), nil)
	local said = s:notices()[1]
	eq(said[1], "warning")
	has(
		said[2],
		'saved choice names no preset "loud"; using mote (valid: mote, quiet, codex, claude-code, mote-minimal)'
	)
end)

test("a look that fails keeps the one before", function()
	local s = start(
		"{ preset = 'quiet' }",
		adds(
			"broken",
			"mote.ui.register_tool_group(function() return { lines = { 'BROKEN' } } end) error('this look is broken')"
		)
	)
	preset(s, "error", "this look is broken", "broken")
	eq(drawn(s), look("quiet"))
	preset(s, "info", "preset: codex", "codex")
end)

test("a name for a new look has to be new, simple and not `mote`", function()
	local s = start(
		"{}",
		[[{ name = "me.names", setup = function()
		local add = mote.extensions.get("mote.ui.presets", "add")
		for _, name in ipairs({ "quiet", "Bad Name", "mote" }) do
			mote.ui.notify(select(2, pcall(add, name, function() end)))
		end
	end }]]
	)
	local said = s:notices()
	has(said[1][2], 'preset "quiet" is already defined')
	has(said[2][2], "lowercase letters")
	has(said[3][2], '"mote" is reserved')
end)

test("messages already sent change with the look", function()
	local s = open({ plugins = "{ 'mote.ui.presets', opts = { preset = 'quiet' } }" })
	local t = s:terminal()
	s:expect_answers(1)
	t:send("hello there")
	-- The shaded box has a row above and below the text, then comes the gap.
	t:printed("\nhello there\n\n\n ok")
	for _, case in ipairs({
		{ "codex", "\n› hello there\n\n\n• ok" },
		-- One shaded row.
		{ "claude-code", "> hello there\n\n⏺ ok" },
		{ "quiet", "\nhello there\n\n\n ok" },
	}) do
		t:send("/preset " .. case[1])
		t:printed(case[2])
	end
end)

test("without the plugin there is no `/preset` command", function()
	local s = open({ plugins = "'mote.tools'" })
	fails("Unavailable", function() s:command("preset") end)
	eq(drawn(s), nil)
end)

-- Nothing in it depends on where the plugin is.
test("a copy of the plugin beside init.lua switches the same way", function()
	local files = {}
	for _, name in ipairs({
		"init.lua",
		"looks/quiet.lua",
		"looks/codex.lua",
		"looks/claude-code.lua",
		"looks/mote-minimal.lua",
	}) do
		local file = assert(io.open("plugins/presets/" .. name))
		files["copy/" .. name] = file:read("a")
		file:close()
	end
	local s = open({
		plugins = "'mote.tools'",
		after = "{ name = './work/copy/init.lua', opts = { preset = 'codex' } },",
		files = files,
	})
	eq(drawn(s), look("codex"))
	preset(s, "info", "preset: quiet", "quiet")
	eq(drawn(s), look("quiet"))
end)

test("a look of the user's own, a changed copy of one, is listed and switched to", function()
	local file = assert(io.open("plugins/presets/looks/codex.lua"))
	local source = file:read("a")
	file:close()
	local changed, count =
		source:gsub('layout = "blocks",', 'layout = "blocks", blocks = { mark = "* ", explored = false },')
	eq(count, 1)
	local s = open({
		plugins = "'mote.tools', { 'mote.ui.presets', opts = { looks = { calm = require('./work/calm.lua') } } }",
		files = { ["calm.lua"] = changed },
	})
	has(preset(s, "info", "presets"), "calm")
	preset(s, "info", "preset: calm", "calm")
	eq(drawn(s)[1]:sub(1, 2), "* ")
end)

test("a look restyles somebody else's plugin until the next switch", function()
	local s = open({
		plugins = [[{ 'mote.ui.presets', opts = { looks = {
			fancy = function() return { margin = 3, ['you.clock'] = { mark = 'fancy' }, clock = { mark = 'no' } } end,
		} } }]],
		entries = [[{ name = "you.clock", setup = function()
			local restyle = require("bundled.look")
			mote.ui.register_view({ id = "clock", area = "above-composer", render = function(ctx)
				local opts = restyle.options(mote, "you.clock", { mark = "plain" })
				return restyle.in_margin(mote, nil, ctx, function() return { lines = { opts.mark } } end)
			end })
		end },]],
	})
	local function clock() return (s:view("clock", { width = 80, height = 24, now_ms = 0 }))[1] end
	eq(clock(), "plain")
	preset(s, "info", "preset: fancy", "fancy")
	eq(clock(), "   fancy")
	preset(s, "info", "preset: mote", "mote")
	eq(clock(), "plain")
end)
