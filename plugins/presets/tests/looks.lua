-- What each look draws of tool calls, messages, the footer, notices and the
-- composer. The calls are records in the shape of the `tool_group` context.

local LOOKS = { "codex", "claude-code" }
local WIDTHS = { 20, 40, 100 }

-- A session on `look`, with the plugins that leave their drawing to it.
local function start(look)
	return open({
		plugins = ("'mote.line', 'mote.dashboard', 'mote.tools', { 'mote.ui.presets', opts = { preset = '%s' } }"):format(
			look
		),
	})
end

local function call(fields)
	local out = {
		name = "",
		label = "",
		server = "",
		arguments = "",
		body = "none",
		status = "success",
		argument = "",
		summary = "",
		nested = false,
		kind = "generic",
		path = "",
		command = "",
		code = "",
		output = "",
		output_total_bytes = 0,
		output_omitted_bytes = 0,
		output_recorded_omitted_bytes = 0,
		output_truncated = false,
		children_count = 0,
		children_failed = 0,
		added = 0,
		removed = 0,
		more = 0,
	}
	for key, value in pairs(fields) do
		out[key] = value
	end
	return out
end

local function diff(number, sign, text, changed)
	return { number = number, sign = sign, spans = { { text = text, token = "text.primary", changed = changed } } }
end

local function steps(first, last)
	local out = {}
	for step = first, last do
		out[#out + 1] = "step " .. step
	end
	return out
end

-- One call of each kind, in the order a group shows them.
local ORDER = {
	"read",
	"shell_ok",
	"shell_fail",
	"edit",
	"write",
	"unknown",
	"mcp",
	"running",
	"cancelled_edit",
	"nested",
	"failed_unknown",
}

local function calls(expanded)
	local found = {
		read = call({
			name = "read",
			label = "read",
			kind = "read",
			path = "src/lib.rs",
			argument = "src/lib.rs",
			summary = "lib.rs",
			body = "text",
			output = "pub mod a;\npub mod b;\n",
		}),
		shell_ok = call({
			name = "shell",
			label = "shell",
			kind = "shell",
			command = "cargo test",
			argument = "cargo test",
			exit = "exit 0",
			summary = "exit 0",
			body = "text",
			output = table.concat(steps(1, 12), "\n") .. "\n",
			detail = expanded and { { spans = { { text = "detail row alpha", token = "text.secondary" } } } } or nil,
		}),
		shell_fail = call({
			name = "shell",
			label = "shell",
			kind = "shell",
			status = "error",
			command = "cargo clippy",
			argument = "cargo clippy",
			exit = "exit 1",
			summary = "exit 1",
			body = "text",
			output = "error: unused variable\nerror: aborting due to 1 previous error\n",
		}),
		edit = call({
			name = "edit",
			label = "edit",
			kind = "edit",
			path = "src/x.rs",
			argument = "src/x.rs",
			summary = "Replaced 1 occurrence",
			added = 1,
			removed = 1,
			body = "diff",
			diff = { diff(3, "-", "let a = 1;"), diff(3, "+", "let a = 2;", true) },
		}),
		write = call({
			name = "write",
			label = "write",
			kind = "write",
			path = "notes/todo.md",
			argument = "notes/todo.md",
			summary = "todo.md",
			added = 2,
			body = "diff",
			diff = { diff(1, "+", "# todo"), diff(2, "+", "- ship it") },
		}),
		unknown = call({
			name = "fetch_weather",
			label = "fetch_weather",
			argument = "Oslo",
			arguments = "days=2 units=metric",
			summary = "sunny",
			body = "text",
			output = "sunny, 12C\n",
		}),
		mcp = call({
			name = "mcp__github__search_issues",
			label = "search_issues",
			server = "github",
			kind = "mcp",
			argument = "repo:mote",
			arguments = "per_page=5",
			summary = "3 issues",
			body = "text",
			output = "#1 first\n#2 second\n#3 third\n",
		}),
		running = call({
			name = "shell",
			label = "shell",
			kind = "shell",
			status = "running",
			command = "cargo build",
			argument = "cargo build",
			elapsed_ms = 1200,
		}),
		cancelled_edit = call({
			name = "edit",
			label = "edit",
			kind = "edit",
			status = "interrupted",
			path = "src/y.rs",
			argument = "src/y.rs",
			added = 1,
			body = "diff",
			diff = { diff(1, "+", "let b = 2;") },
		}),
		nested = call({
			name = "codemode",
			label = "codemode",
			kind = "codemode",
			code = "await fanout();",
			summary = "await fanout();",
			body = "text",
			output = "done\n",
			nested = true,
			children_count = 2,
			children_failed = 1,
			children = { { name = "read", status = "success" }, { name = "shell", status = "error" } },
		}),
		failed_unknown = call({
			name = "fetch_weather",
			label = "fetch_weather",
			status = "error",
			argument = "Paris",
			body = "text",
			output = "timeout after 30s\n",
		}),
	}
	return found
end

local function every_call()
	local found, out = calls(false), {}
	for _, name in ipairs(ORDER) do
		out[#out + 1] = found[name]
	end
	return out
end

local function group(s, width, expanded, list)
	return (s:draw("tool_group", { width = width, preceded_by_prose = false, expanded = expanded, calls = list }))
end

local function trimmed(rows)
	for index, row in ipairs(rows) do
		rows[index] = row:gsub("%s+$", "")
	end
	return rows
end

local function text(s, width, expanded, one) return table.concat(trimmed(group(s, width, expanded, { one })), "\n") end

local function fits(rows, width, about)
	for _, row in ipairs(rows) do
		if utf8.len(row) > width then error(("%s: wider than %d: %q"):format(about, width, row)) end
	end
end

test("every look fits every kind of call at every width", function()
	for _, look in ipairs(LOOKS) do
		local s = start(look)
		for _, expanded in ipairs({ false, true }) do
			for _, width in ipairs(WIDTHS) do
				for name, one in pairs(calls(expanded)) do
					fits(group(s, width, expanded, { one }), width, look .. " " .. name)
				end
			end
		end
	end
end)

test("failures and unknown tools are readable without colour", function()
	for _, look in ipairs(LOOKS) do
		local s, found = start(look), calls(false)
		for _, width in ipairs(WIDTHS) do
			local about = look .. " at " .. width
			local failed = text(s, width, false, found.shell_fail):lower()
			assert(failed:find("exit 1", 1, true) or failed:find("failed") or failed:find("error"), about .. failed)
			failed = text(s, width, false, found.failed_unknown):lower()
			assert(failed:find("failed") or failed:find("error") or failed:find("timeout"), about .. failed)
			local unknown = text(s, width, false, found.unknown)
			has(unknown, "fetch_weather")
			if width >= 40 then has(unknown, "Oslo") end
		end
	end
end)

test("a cancelled edit never reads as applied", function()
	for _, look in ipairs(LOOKS) do
		local s, cancelled = start(look), calls(false).cancelled_edit
		for _, width in ipairs(WIDTHS) do
			for _, expanded in ipairs({ false, true }) do
				local shown = text(s, width, expanded, cancelled):lower()
				assert(
					shown:find("cancel") or shown:find("interrupt") or shown:find("not applied"),
					look .. ": not marked: " .. shown
				)
				for _, applied in ipairs({ "edited", "added", "wrote", "updated", "(+", "let b = 2" }) do
					lacks(shown, applied)
				end
			end
		end
	end
end)

test("codex and claude-code show everything when expanded", function()
	for _, look in ipairs({ "codex", "claude-code" }) do
		local s = start(look)
		local collapsed = text(s, 100, false, calls(true).shell_ok)
		has(collapsed, "step 1")
		lacks(collapsed, "step 6")
		lacks(collapsed, "detail row alpha")
		-- Codex keeps the end of the output too, Claude Code only its start.
		eq(collapsed:find("step 12", 1, true) ~= nil, look == "codex", look)
		local expanded = text(s, 100, true, calls(true).shell_ok)
		for _, step in ipairs(steps(1, 12)) do
			has(expanded, step)
		end
		has(expanded, "detail row alpha")
	end
end)

-- The record carries only the start and the end of long output, so every count
-- of what is left out comes from the total.
test("cut counts come from the exact total of the output", function()
	local shell = call({
		name = "shell",
		label = "shell",
		kind = "shell",
		command = "seq 30",
		argument = "seq 30",
		exit = "exit 0",
		summary = "exit 0",
		body = "text",
		output_truncated = true,
		output_lines = 30,
		output = table.concat(steps(1, 12), "\n"),
		output_tail = steps(15, 30),
	})
	local codex = text(start("codex"), 100, false, shell)
	has(codex, "… +20 lines")
	has(codex, "step 30")
	local claude = text(start("claude-code"), 100, false, shell)
	has(claude, "… +27 lines (ctrl+o to expand)")
	lacks(claude, "step 30")
end)

test("claude-code says Error and then the output of a command without an exit code", function()
	local rows = group(start("claude-code"), 100, false, {
		call({
			name = "shell",
			label = "shell",
			kind = "shell",
			status = "error",
			command = "make",
			argument = "make",
			body = "text",
			output = "make: *** no rule\n",
		}),
	})
	eq({ rows[2], rows[3] }, { "  ⎿  Error", "     make: *** no rule" })
end)

test(
	"the rows of a group in codex",
	function()
		eq(trimmed(group(start("codex"), 100, false, every_call())), {
			"• Explored",
			"  └ Read src/lib.rs",
			"",
			"• Ran cargo test",
			"  └ step 1",
			"    step 2",
			"    step 3",
			"    step 4",
			"    step 5",
			"    … +2 lines",
			"    step 8",
			"    step 9",
			"    step 10",
			"    step 11",
			"    step 12",
			"",
			"• Exited (status 1) cargo clippy",
			"  └ error: unused variable",
			"    error: aborting due to 1 previous error",
			"",
			"• Edited src/x.rs (+1 -1)",
			"    3 - let a = 1;",
			"    3 + let a = 2;",
			"",
			"• Wrote notes/todo.md (+2 -0)",
			"    1 + # todo",
			"    2 + - ship it",
			"",
			"• Called fetch_weather(Oslo days=2 units=metric)",
			"  └ sunny, 12C",
			"",
			"• Called github.search_issues(repo:mote per_page=5)",
			"  └ #1 first",
			"    #2 second",
			"    #3 third",
			"",
			"• Running cargo build",
			"",
			"• Cancelled edit src/y.rs",
			"  └ not applied",
			"",
			"• Ran await fanout();",
			"  └ done",
			"    2 nested calls, 1 failed",
			"    └ read",
			"    └ shell · failed",
			"",
			"• Call failed fetch_weather(Paris)",
			"  └ timeout after 30s",
		})
	end
)

test(
	"the rows of a group in claude-code",
	function()
		eq(trimmed(group(start("claude-code"), 100, false, every_call())), {
			"⏺ Read(src/lib.rs)",
			"  ⎿  Read 2 lines",
			"",
			"⏺ Bash(cargo test)",
			"  ⎿  step 1",
			"     step 2",
			"     step 3",
			"     … +9 lines (ctrl+o to expand)",
			"",
			"⏺ Bash(cargo clippy)",
			"  ⎿  Error: exit 1",
			"     error: unused variable",
			"     error: aborting due to 1 previous error",
			"",
			"⏺ Update(src/x.rs)",
			"  ⎿  Added 1 line, removed 1 line",
			"     3 - let a = 1;",
			"     3 + let a = 2;",
			"",
			"⏺ Write(notes/todo.md)",
			"  ⎿  Wrote 2 lines to notes/todo.md",
			"     1 + # todo",
			"     2 + - ship it",
			"",
			"⏺ fetch_weather(Oslo, days=2 units=metric)",
			"  ⎿  sunny, 12C",
			"",
			"⏺ github - search_issues (MCP)(repo:mote, per_page=5)",
			"  ⎿  #1 first",
			"     #2 second",
			"     #3 third",
			"",
			"⏺ Bash(cargo build)",
			"  ⎿  Running…",
			"",
			"⏺ Update(src/y.rs)",
			"  ⎿  Cancelled; not applied",
			"",
			"⏺ Code(await fanout();)",
			"  ⎿  done",
			"     2 nested calls, 1 failed",
			"     ↳ read",
			"     ↳ shell · failed",
			"",
			"⏺ fetch_weather(Paris)",
			"  ⎿  Error: failed",
			"     timeout after 30s",
		})
	end
)

test("codex and claude-code mark messages and shape the composer their way", function()
	for _, case in ipairs({
		{ "codex", "› ", "• ", false },
		{ "claude-code", "> ", "⏺ ", true },
	}) do
		local s = start(case[1])
		local rows, spans = s:draw("messages", { role = "user" })
		eq(rows[#rows], case[2], case[1])
		for _, line in ipairs(spans) do
			assert(line.background, case[1] .. ": the message of the user is shaded")
		end
		rows = s:draw("messages", { role = "assistant" })
		eq(rows[#rows], case[3], case[1])
		-- The prompt of the composer, with a line above it or none.
		local t = s:terminal()
		local lined = "────\n" .. case[2]
		if case[4] then
			t:shows({ lined, "Write a message" })
		else
			t:shows({ "\n" .. case[2], "Write a message" }, lined)
		end
	end
end)

local function footer(s, width, fields)
	local ctx = {
		surface = "status",
		width = width,
		height = 1,
		theme = "bundled.theme.default-dark",
		active = false,
		phase = "idle",
		step = 0,
		attempt = 1,
		queued_count = 0,
		cwd = "/work/mote",
		model = "gpt-5",
		effort = "medium",
		effort_effective = "medium",
		context_window = 1000,
		context_used = 250,
	}
	for key, value in pairs(fields or {}) do
		ctx[key] = value or nil
	end
	return s:draw("status", ctx)
end

test("the footer of codex and claude-code is one line of model, directory and context", function()
	for _, look in ipairs({ "codex", "claude-code" }) do
		local s = start(look)
		for _, width in ipairs(WIDTHS) do
			local rows = footer(s, width)
			eq(#rows, 1, look)
			fits(rows, width, look)
			eq(rows[1]:sub(1, 13), " gpt-5 medium", look)
		end
		eq(footer(s, 100), { " gpt-5 medium · /work/mote · 75% context left" }, look)
	end
end)

for _, look in ipairs(LOOKS) do
	test("the " .. look .. " footer includes plugin items and accepts user overrides", function()
		local function draw(opts)
			local s = open({
				plugins = ("{ 'mote.line', opts = %s }, { 'mote.ui.presets', opts = { preset = '%s' } }"):format(
					opts,
					look
				),
				entries = [[{ name = "me.files", setup = function()
					mote.extensions.export("line_items", function() return {
						{ id = "behind", text = "2 behind" }, { id = "diff", text = "+3 -1" },
					} end)
				end },]],
			})
			return footer(s, 90)
		end
		eq(draw("{}"), { " gpt-5 medium · /work/mote · 75% context left · 2 behind · +3 -1" })
		eq(draw("{ separator = ' / ', items = { cwd = false, ['me.files'] = false } }"), {
			" gpt-5 medium / 75% context left",
		})
	end)
end

test("minimal footer keeps the model and effort at narrow widths", function()
	local s = open({
		plugins = "'mote.line', { 'mote.ui.presets', opts = { preset = 'mote-minimal' } }",
	})
	eq(footer(s, 100), { " gpt-5 · medium · 25% context" })
	eq(footer(s, 24), { " gpt-5 · medium" })
end)

test("the footer shows nothing for what is unknown", function()
	for _, look in ipairs({ "codex", "claude-code" }) do
		local s = start(look)
		local nothing = footer(s, 100, {
			model = "",
			effort = false,
			effort_effective = false,
			cwd = false,
			context_window = false,
			context_used = false,
		})
		eq(nothing or {}, {}, look)
		local partial = { effort = false, effort_effective = false, cwd = "", context_window = 0, context_used = 0 }
		eq(footer(s, 100, partial), { " gpt-5" }, look)
	end
end)

test("a long notice wraps onto indented rows and keeps every word", function()
	local notice = "presets: mote (current), codex, claude-code. Switch with /preset <name>."
	local function words(text)
		local out = {}
		for word in text:gmatch("%S+") do
			-- Not the marks that lead a row.
			if word:find("%w") then out[#out + 1] = word end
		end
		return out
	end
	for _, look in ipairs({ "codex", "claude-code" }) do
		local s = start(look)
		for _, width in ipairs({ 24, 40 }) do
			local rows = s:draw(
				"notice",
				{ text = notice, level = "info", persist = false },
				{ width = width, theme = "default-dark", replay = false, now_ms = 0 }
			)
			assert(#rows > 1, look .. ": wraps")
			fits(rows, width, look)
			for index = 2, #rows do
				eq(rows[index]:sub(1, 1), " ", look)
			end
			eq(words(table.concat(rows, "\n")), words(notice), look)
		end
	end
end)

test("codex and claude-code draw notices in their own style", function()
	for _, case in ipairs({
		{ "codex", "info", "• hello" },
		{ "codex", "error", "■ hello" },
		{ "claude-code", "info", "⎿" },
	}) do
		local rows = start(case[1]):draw(
			"notice",
			{ text = "hello", level = case[2] },
			{ width = 80, theme = "default-dark", replay = false, now_ms = 0 }
		)
		has(table.concat(rows, "\n"), case[3])
		has(table.concat(rows, "\n"), "hello")
	end
end)

-- Only what each look itself chooses, so that a change to how a plugin draws by
-- default does not break this.
test("each look gives the working row and the dock its own marks", function()
	local jobs = [[{ name = "me.jobs", setup = function()
		mote.extensions.export("dock_rows", function() return { { id = "a", label = "server" } } end)
	end },]]
	for _, case in ipairs({
		{ "codex", "• Working (ctrl+c to interrupt)", "Background tasks" },
		{ "claude-code", "✻ Working… (ctrl+c to interrupt)", "Background tasks", "❯ └─ ✻ server" },
	}) do
		local s = open({
			plugins = ("'mote.activity', 'mote.dock', { 'mote.ui.presets', opts = { preset = '%s' } }"):format(case[1]),
			entries = jobs,
		})
		local function view(name, width)
			local rows = s:view(name, {
				width = width or 80,
				height = 24,
				now_ms = 0,
				focused = true,
				data = { turn = { active = true } },
				shown = { title = "t", active = true, phase = "working", step = 1 },
			})
			return table.concat(rows, "\n")
		end
		has(view("activity"), case[2])
		has(view("dock"), case[3])
		has(view("dock"), case[4] or "server")
		for row in view("activity", 12):gmatch("[^\n]+") do
			assert(utf8.len(row) <= 12, case[1] .. ": " .. row)
		end
	end
end)

for look, wanted in pairs({
	codex = " Todo 0/2\n   □ one\n   □ two",
	["claude-code"] = "   ☐ one\n   ☐ two",
	["mote-minimal"] = " ○ one\n ○ two",
}) do
	test("the to-do list follows the " .. look .. " look", function()
		local s = open({ plugins = ("'mote.todo', { 'mote.ui.presets', opts = { preset = '%s' } }"):format(look) })
		local t = s:terminal()
		local text, status = s:call("todo", { add = { "one", "two" } })
		eq(status, "succeeded", text)
		t:shows(wanted)
	end)
end

test("codex and claude-code keep what the footer says without a share of the window", function()
	for _, look in ipairs({ "codex", "claude-code" }) do
		local s = start(look)
		for _, case in ipairs({
			{ { context_used = false, context_unknown = "compacted" }, "context compacted" },
			{ { context_used = false, context_unknown = "uncounted" }, "context unknown" },
			{ { context_window = false }, "250 used" },
			{ { context_used = 950 }, "5% context left · /compact" },
		}) do
			eq(footer(s, 100, case[1]), { " gpt-5 medium · /work/mote · " .. case[2] }, look)
		end
	end
end)

test("codex tells a warning from other notices", function()
	local s = start("codex")
	local function notice(level)
		local rows, spans = s:draw(
			"notice",
			{ text = "careful", level = level },
			{ width = 80, theme = "default-dark", replay = false, now_ms = 0 }
		)
		return table.concat(rows, "\n"), spans[1]
	end
	local shown, spans = notice("warning")
	has(shown, "⚠ careful")
	eq(spans[#spans].token, "warning")
	has(notice("info"), "• careful")
end)
