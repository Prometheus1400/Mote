-- The mote-minimal look: one summary line per call or run of calls, diffs under
-- edits and writes, native detail when expanded, and a compact live area with
-- native messages.

local function start(plugins)
	return open({
		plugins = plugins or "'mote.tools', { 'mote.ui.presets', opts = { preset = 'mote-minimal' } }",
	})
end

local function draw(s, calls, more)
	local args = { width = 100, calls = calls }
	for key, value in pairs(more or {}) do
		args[key] = value
	end
	local rows, spans = s:draw("tool_group", args)
	if rows then
		for index, row in ipairs(rows) do
			rows[index] = row:gsub("%s+$", "")
		end
	end
	return rows, spans
end

local function spans_width(spans)
	local total = 0
	for _, span in ipairs(spans) do
		total = total + utf8.len(span.text)
	end
	return total
end

local function token_of(spans, wanted)
	for _, span in ipairs(spans or {}) do
		if span.text:find(wanted, 1, true) then return span.token end
	end
	return nil
end

local function span_with(spans, text)
	for _, span in ipairs(spans or {}) do
		if span.text == text then return span end
	end
	return nil
end

test("each call folds to a short summary line, with an edit's diff below it", function()
	local s = start()
	local rows, spans = draw(s, {
		{
			kind = "shell",
			label = "shell",
			argument = "cargo test",
			status = "success",
			exit = "exit 0",
			summary = "exit 0",
			output_tail = { "running 12 tests", "test result: ok. 12 passed" },
		},
		{
			kind = "edit",
			label = "edit",
			argument = "src/agent/turn_loop.rs",
			status = "success",
			added = 3,
			removed = 1,
			diff = {
				{ sign = "-", spans = { { text = "let retries = 1;" } } },
				{ sign = "+", spans = { { text = "let " }, { text = "retries = 3" }, { text = ";" } } },
			},
		},
		{
			kind = "shell",
			label = "shell",
			argument = "cargo clippy",
			status = "error",
			exit = "exit 101",
			output_tail = { "warning: unused", "error: 1 error found" },
		},
		{
			kind = "write",
			label = "write",
			argument = "notes/plan.md",
			status = "success",
			added = 12,
			summary = "12 lines",
		},
		{
			kind = "read",
			label = "read",
			argument = "src/session/mod.rs",
			status = "success",
			summary = "420 lines",
		},
		{
			kind = "shell",
			label = "shell",
			argument = "cargo build",
			status = "running",
			elapsed_ms = 2300,
		},
		{
			kind = "mcp",
			server = "github",
			label = "search_issues",
			argument = "repo:mote",
			status = "success",
			summary = "#1 first match",
		},
		{
			verb = "Started",
			label = "process",
			argument = "dev server",
			arguments = "npm run dev",
			status = "success",
		},
		{
			kind = "codemode",
			label = "codemode",
			argument = "await fanout()",
			status = "success",
			summary = "12 lines · 340 bytes · 2 calls",
			children_count = 2,
		},
	})
	eq(rows, {
		" • $ cargo test",
		" • edit src/agent/turn_loop.rs  +3 -1",
		" │ 1 - let retries = 1;",
		" ╰ 1 + let retries = 3;",
		" × $ cargo clippy  error: 1 error found",
		" • write notes/plan.md",
		" • read src/session/mod.rs",
		" · $ cargo build",
		" • search_issues repo:mote",
		" • started dev server  npm run dev",
		" • codemode await fanout()",
	})
	eq(token_of(spans[1], "•"), "tool.success")
	eq(token_of(spans[1], "$"), "text.muted")
	eq(token_of(spans[1], "cargo test"), "text.primary")
	eq(spans[3].background, nil)
	eq(spans[4].background, nil)
	eq(span_with(spans[3], "│ ").background, nil)
	eq(span_with(spans[3], "1").background, "diff.removedBackground")
	eq(spans_width(spans[3]), 100)
	eq(spans[3][#spans[3]].background, "diff.removedBackground")
	eq(spans[3][1].background, nil)
	eq(span_with(spans[4], "╰ ").background, nil)
	eq(span_with(spans[4], "1").background, "diff.addedBackground")
	eq(spans_width(spans[4]), 100)
	eq(spans[4][#spans[4]].background, "diff.addedBackground")
	eq(token_of(spans[5], "×"), "tool.error")
	eq(token_of(spans[5], "error: 1 error"), "tool.error")
	eq(token_of(spans[8], "·"), "tool.running")
end)

test("successful writes show their content and long diffs are cut with a count", function()
	local s = start()
	local content = {}
	for index = 1, 20 do
		content[index] = "line " .. index
	end
	local diff = {}
	for index = 1, 20 do
		diff[index] = { number = index, sign = "+", spans = { { text = content[index] } } }
	end
	local rows, spans = draw(s, {
		{
			kind = "write",
			label = "write",
			argument = "notes/plan.md",
			status = "success",
			added = 20,
			diff_rows = 20,
			diff = diff,
		},
		{
			kind = "write",
			label = "write",
			argument = "notes/done.md",
			status = "success",
			added = 2,
			diff_rows = 2,
			diff = {
				{ number = 1, sign = "+", spans = { { text = "# done" } } },
				{ number = 2, sign = "+", spans = { { text = "- checked" } } },
			},
		},
	})
	eq(#rows, 13)
	eq(rows[1], " • write notes/plan.md")
	for index = 1, 8 do
		eq(rows[index + 1], (" │ %d + line %d"):format(index, index))
	end
	eq(rows[10], " ╰ … +12 more lines")
	eq(rows[11], " • write notes/done.md")
	eq(rows[12], " │ 1 + # done")
	eq(rows[13], " ╰ 2 + - checked")
	eq(token_of(spans[2], "+"), "diff.added")
	eq(spans[2].background, nil)
	eq(span_with(spans[2], "│ ").background, nil)
	eq(span_with(spans[2], "1").background, "diff.addedBackground")
	eq(spans_width(spans[2]), 100)
	eq(spans[2][#spans[2]].background, "diff.addedBackground")
	eq(spans[10].background, nil)
end)

test("consecutive reads and shell calls fold into groups while edits and writes stay apart", function()
	local s = start()
	local rows, spans = draw(s, {
		{ kind = "shell", label = "shell", argument = "cargo test", status = "success" },
		{ kind = "shell", label = "shell", argument = "cargo clippy", status = "success" },
		{ kind = "read", label = "read", argument = "src/a.lua", status = "success" },
		{ kind = "read", label = "read", argument = "src/b.lua", status = "success" },
		{ kind = "read", label = "read", argument = "src/c.lua", status = "success" },
		{ kind = "edit", label = "edit", argument = "src/a.lua", status = "success", added = 4, removed = 2 },
		{ kind = "write", label = "write", argument = "tests/a.lua", status = "success", added = 10, removed = 0 },
		{ kind = "shell", label = "shell", argument = "cargo test", status = "success" },
		{ kind = "shell", label = "shell", argument = "cargo clippy", status = "success" },
		{ kind = "shell", label = "shell", argument = "git fetch", status = "success" },
		{
			kind = "shell",
			label = "shell",
			argument = "git switch main",
			status = "error",
			exit = "exit 128",
			output_tail = { "fatal: invalid reference: main" },
		},
		{ kind = "mcp", label = "search_issues", argument = "repo:mote", status = "success" },
		{ kind = "read", label = "read", argument = "README.md", status = "success" },
		{ kind = "shell", label = "shell", argument = "cargo build", status = "running" },
		{ kind = "shell", label = "shell", argument = "cargo test", status = "success" },
	})
	eq(rows, {
		" • ran 2 commands  cargo test",
		" • explored 3 files  src/a.lua, src/b.lua, src/c.lua",
		" • edit src/a.lua  +4 -2",
		" • write tests/a.lua",
		" × ran 4 commands  git switch main: fatal: invalid reference: main",
		" • search_issues repo:mote",
		" • read README.md",
		" · ran 2 commands  cargo build",
	})
	eq(token_of(spans[1], "ran"), "text.muted")
	eq(token_of(spans[2], "explored"), "text.muted")
	eq(token_of(spans[2], "src/a.lua"), "text.primary")
	eq(token_of(spans[3], "+4 -2"), "text.muted")
	eq(token_of(spans[5], "×"), "tool.error")
	eq(token_of(spans[5], "fatal:"), "tool.error")
	eq(token_of(spans[8], "·"), "tool.running")

	for _, width in ipairs({ 1, 2, 8, 20, 40, 80, 120 }) do
		local fitted = draw(s, {
			{ kind = "read", label = "read", argument = "a/long/path/to/one/file.rs", status = "success" },
			{ kind = "read", label = "read", argument = "a/long/path/to/another/file.rs", status = "success" },
			{ kind = "shell", label = "shell", argument = "cargo test --workspace", status = "success" },
			{
				kind = "shell",
				label = "shell",
				argument = "cargo clippy --all-targets",
				status = "error",
				exit = "exit 101",
				output_tail = { "error: 1 error found" },
			},
		}, { width = width })
		eq(#fitted, 2)
		for _, row in ipairs(fitted) do
			local _, cols = row:gsub("[^\128-\191]", "")
			assert(cols <= width, ("group row %q is %d cols, wider than %d"):format(row, cols, width))
		end
	end
end)

test("expanded calls return nothing of their own so native detail draws", function()
	local s = start()
	local calls = {
		{ kind = "shell", label = "shell", argument = "ls", status = "success", output = { "a", "b" } },
	}
	local rows, spans = draw(s, calls, { expanded = true })
	eq(rows, nil)
	eq(spans, nil)
end)

test("the composer has breathing room on the plain background and messages stay native", function()
	local s = start("{ 'mote.ui.presets', opts = { preset = 'mote-minimal' } }")
	local t = s:terminal()
	t:shows({ "› ", "Write a message…" })
	local live = t:live()
	eq(#live.rows, 3)
	eq(live.painted, { false, false, false })
	t:close()
	eq(s:draw("messages", { role = "user", text = "hello" }), nil)
	eq(s:draw("messages", { role = "thinking", text = "thinking" }), nil)
end)

test("a failed edit shows its error and a cancelled edit never reads as applied", function()
	local s = start()
	local rows, spans = draw(s, {
		{
			kind = "edit",
			label = "edit",
			argument = "src/agent/turn_loop.rs",
			status = "error",
			added = 1,
			removed = 0,
			output_tail = { "error: patch did not apply" },
			diff = { { sign = "+", spans = { { text = "let broken = 1;" } } } },
		},
		{ kind = "read", label = "read", argument = "src/other.rs", status = "success" },
		{
			kind = "edit",
			label = "edit",
			argument = "src/agent/turn_loop.rs",
			status = "interrupted",
			added = 1,
			removed = 0,
			diff = { { sign = "+", spans = { { text = "let applied = true;" } } } },
		},
	})
	lacks(rows[1], "let broken")
	lacks(rows[3], "let applied")
	eq(rows[1], " × edit src/agent/turn_loop.rs  error: patch did not apply")
	eq(rows[3], " × edit src/agent/turn_loop.rs  not applied")
	lacks(rows[3], "+1 -0")
end)

test("summary lines fit narrow and wide widths without losing facts", function()
	local s = start()
	local calls = {
		{
			kind = "shell",
			label = "shell",
			argument = "cargo test --workspace --all-targets --features extra-things",
			status = "error",
			exit = "exit 101",
			output_tail = { "test result: FAILED. 2 failed; 40 passed" },
		},
		{
			kind = "edit",
			label = "edit",
			argument = "crates/some/deeply/nested/module/implementation.rs",
			status = "success",
			added = 12,
			removed = 5,
			diff = {
				{ sign = "+", spans = { { text = "pub fn handle_request_with_options(context: &mut Context)" } } },
			},
		},
		{
			kind = "read",
			label = "read",
			argument = "a/very/long/path/to/a/configuration/file/that/never/ends.toml",
			status = "success",
			summary = "128 lines",
		},
	}
	for _, width in ipairs({ 1, 2, 8, 20, 32, 40, 60, 80, 120 }) do
		local rows = draw(s, calls, { width = width })
		for _, row in ipairs(rows) do
			local _, cols = row:gsub("[^\128-\191]", "")
			assert(cols <= width, ("row %q is %d cols, wider than %d"):format(row, cols, width))
			assert(not row:find("\n", 1, true), "one row per call")
		end
		if width >= 20 then has(rows[2], "+12 -5") end
	end
	-- A long command and long error share the row with no blank tail.
	local wide = draw(s, calls, { width = 80 })
	local _, cols = wide[1]:gsub("[^\128-\191]", "")
	eq(cols, 80)
	has(draw(s, calls, { width = 40 })[2], "+12 -5")
end)

local function committed(t) return table.concat(t:transcript().rows, "\n") end

test("ctrl+o unfolds a folded group line to native detail and back in a real session", function()
	local s = start()
	local function octal(ascii)
		return (ascii:gsub(".", function(ch) return "\\" .. string.format("%03o", string.byte(ch)) end))
	end
	local command1 = "printf '" .. octal("alpha-1\nomega-2\n") .. "'"
	local command2 = "printf '" .. octal("winner-3\n") .. "'"
	s:expect_calls({ { "shell", { command = command1 } }, { "shell", { command = command2 } } })
	s:expect_reply("Checked the output.")
	local t = s:terminal()
	t:shows("Write a message…")
	t:send("run the check")
	-- Folded in the committed transcript: one group line, none of the commands or outputs.
	s:eventually(function()
		local text = committed(t)
		assert(text:find("ran 2 commands", 1, true) and text:find("Checked the output.", 1, true), text)
	end)
	local folded = committed(t)
	lacks(folded, "alpha-1")
	lacks(folded, "omega-2")
	lacks(folded, "winner-3")
	-- ctrl+o brings back native detail with both commands and their outputs.
	t:press("ctrl+o")
	s:eventually(function()
		local text = committed(t)
		assert(text:find("alpha-1", 1, true) and text:find("omega-2", 1, true) and text:find("winner-3", 1, true), text)
	end)
	t:press("ctrl+o")
	s:eventually(function()
		local text = committed(t)
		assert(
			text:find("ran 2 commands", 1, true)
				and not text:find("alpha-1", 1, true)
				and not text:find("winner-3", 1, true),
			text
		)
	end)
	s:settled_after(2)
	t:close()
end)

test("a queued message sits below a blank row, level with the working row", function()
	local s = start("'mote.queue', 'mote.activity', { 'mote.ui.presets', opts = { preset = 'mote-minimal' } }")
	local t = s:terminal()
	local gate = s:expect({ text = "ANSWER", hold = true })
	s:expect_reply("NEXT")
	s:start("go")
	s:until_asked(1)
	s:followup("later")
	t:shows({ "queue later", "enter to steer" })
	local rows = t:live().rows
	local at
	for index, row in ipairs(rows) do
		if row:find("queue later", 1, true) then at = index end
	end
	assert(at, table.concat(rows, "\n"))
	eq(rows[at - 1], "")
	local hint = rows[at + 1]
	has(hint, "enter to steer")
	eq(rows[at]:find("queue", 1, true), 4)
	eq(rows[at]:find("queue", 1, true), hint:find("enter", 1, true))
	gate:release()
	s:settled_after(2)
	t:close()
end)

test("minimal activity sums up a turn, apart from the transcript", function()
	local s = start("'mote.activity', { 'mote.ui.presets', opts = { preset = 'mote-minimal' } }")
	local function activity()
		local rows = s:view("activity", { width = 80, now_ms = 0, data = {} })
		return table.concat(rows, "\n")
	end
	s:expect_reply("done", { input_tokens = 120, output_tokens = 20, cached_tokens = 96 })
	s:run("go")
	eq(activity(), "\n 0s · cache 80%")

	s:expect_failure()
	local t = s:terminal()
	t:send("try again")
	t:shows("failed")
	s:eventually(function() has(activity(), "\n failed · ") end)
	t:close()
end)

local function footer(s, width)
	return s:draw("status", {
		surface = "status",
		width = width,
		height = 1,
		theme = "bundled.theme.default-dark",
		active = false,
		phase = "idle",
		step = 0,
		attempt = 1,
		queued_count = 0,
		model = "gpt-5",
		effort = "medium",
		context_window = 1000,
		context_used = 250,
	})
end

test("the footer has what other plugins add, and a narrow one cuts it first", function()
	local s = open({
		plugins = "'mote.line', { 'mote.ui.presets', opts = { preset = 'mote-minimal' } }",
		entries = [[{ name = "me.files", setup = function()
			mote.extensions.export("line_items", function() return { { id = "diff", text = "2 files behind main" } } end)
		end },]],
	})
	eq(footer(s, 100), { " gpt-5 · medium · 25% context · 2 files behind main" })
	local narrow = footer(s, 50)[1]
	has(narrow, "gpt-5 · medium · 25% context · ")
	lacks(narrow, "behind main")
end)

test("notices have the marks of the look", function()
	local s = start()
	for _, case in ipairs({
		{ "info", "· hello", "text.muted" },
		{ "warning", "• hello", "warning" },
		{ "error", "× hello", "error" },
	}) do
		local rows, spans = s:draw(
			"notice",
			{ text = "hello", level = case[1] },
			{ width = 80, theme = "default-dark", replay = false, now_ms = 0 }
		)
		has(table.concat(rows, "\n"), case[2])
		eq(token_of(spans[1], "hello"), case[3], case[1])
	end
end)

test("a question of the model is drawn without a frame", function()
	local s = open({
		plugins = "{ 'mote.ask', opts = { guard_ms = 0 } }, { 'mote.ui.presets', opts = { preset = 'mote-minimal' } }",
	})
	local t = s:terminal()
	s:expect_call("ask", {
		questions = {
			{ question = "Which one?", name = "Pick", options = { { label = "This" }, { label = "That" } } },
		},
	})
	s:expect_answers(1)
	t:send("go")
	t:shows({ "· Which one?", "› 1 This" })
	for _, painted in ipairs(t:live().painted) do
		eq(painted, false)
	end
	t:press("enter")
	s:settled_after(2)
	t:close()
end)

test("a tool that describes its calls keeps its detail on the line", function()
	local s = start()
	local rows, spans = draw(s, {
		{ verb = "Folded", argument = "2 ranges", arguments = "parser, store", status = "success" },
		{ kind = "mcp", label = "search_issues", argument = "repo:mote", arguments = "per_page=5", status = "success" },
	})
	eq(rows, { " • folded 2 ranges  parser, store", " • search_issues repo:mote" })
	eq(token_of(spans[1], "parser, store"), "text.muted")
end)

test("a call of an unknown tool folds to its name and arguments", function()
	local rows = draw(start(), {
		{ kind = "generic", label = "lookup", argument = "", arguments = 'query="retry"', status = "success" },
	})
	has(table.concat(rows, "\n"), 'lookup query="retry"')
end)
