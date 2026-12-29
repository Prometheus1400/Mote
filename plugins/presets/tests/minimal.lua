-- The mote-minimal look: one summary line per call in the native style, native
-- detail when expanded, and native composer, messages and pickers throughout.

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
	return rows, spans
end

local function token_of(spans, wanted)
	for _, span in ipairs(spans or {}) do
		if span.text:find(wanted, 1, true) then return span.token end
	end
	return nil
end

test("each call is one summary line with native marks and tokens", function()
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
			kind = "shell",
			label = "shell",
			argument = "cargo clippy",
			status = "error",
			exit = "exit 101",
			output_tail = { "warning: unused", "error: 1 error found" },
		},
		{
			kind = "edit",
			label = "edit",
			argument = "src/agent.rs",
			status = "success",
			added = 3,
			removed = 1,
			diff = {
				{ sign = "-", spans = { { text = "let retries = 1;" } } },
				{ sign = "+", spans = { { text = "let " }, { text = "retries = 3" }, { text = ";" } } },
			},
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
			argument = "src/session.rs",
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
		" • $ cargo test  test result: ok. 12 passed",
		" × $ cargo clippy  error: 1 error found  exit 101",
		" • edit src/agent.rs  let retries = 3;  +3 -1",
		" • write notes/plan.md  12 lines",
		" • read src/session.rs  420 lines",
		" · $ cargo build  2.3s",
		" • github: search_issues repo:mote  #1 first match",
		" • started dev server  npm run dev",
		" • codemode await fanout()  12 lines · 340 bytes · 2 calls",
	})
	eq(token_of(spans[1], "•"), "tool.success")
	eq(token_of(spans[1], "$"), "text.primary")
	eq(token_of(spans[1], "cargo test"), "text.secondary")
	eq(token_of(spans[1], "test result"), "text.muted")
	eq(token_of(spans[2], "×"), "tool.error")
	eq(token_of(spans[2], "error: 1 error"), "tool.error")
	eq(token_of(spans[6], "·"), "tool.running")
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

test("composer, messages and thinking stay native", function()
	local s = start()
	eq(s:draw("composer", {}), nil)
	eq(s:draw("messages", { role = "user", text = "hello" }), nil)
	eq(s:draw("messages", { role = "thinking", text = "thinking" }), nil)
end)

test("a failed edit shows its error and a cancelled edit never reads as applied", function()
	local s = start()
	local rows, spans = draw(s, {
		{
			kind = "edit",
			label = "edit",
			argument = "src/agent.rs",
			status = "error",
			added = 1,
			removed = 0,
			output_tail = { "error: patch did not apply" },
			diff = { { sign = "+", spans = { { text = "let broken = 1;" } } } },
		},
		{
			kind = "edit",
			label = "edit",
			argument = "src/agent.rs",
			status = "interrupted",
			added = 1,
			removed = 0,
			diff = { { sign = "+", spans = { { text = "let applied = true;" } } } },
		},
	})
	lacks(rows[1], "let broken")
	lacks(rows[2], "let applied")
	has(rows[1], "error: patch did not apply")
	has(rows[2], "not applied")
	has(rows[2], "cancelled")
	lacks(rows[2], "+1 -0")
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
		if width >= 40 then
			has(rows[1], "exit 101")
			has(rows[2], "+12 -5")
		end
	end
	local narrow = draw(s, calls, { width = 40 })
	has(narrow[2], "+12 -5")
end)

local function committed(t) return table.concat(t:transcript().rows, "\n") end

test("ctrl+o unfolds a folded command to native detail and back in a real session", function()
	local s = start()
	-- Octal escapes keep the printed markers out of the command line itself.
	local command = [[printf '\141\154\160\150\141-1\n\157\155\145\147\141-2\n\167\151\156\156\145\162-3\n']]
	s:expect_call("shell", { command = command })
	s:expect_reply("Checked the output.")
	local t = s:terminal()
	t:shows("Write a message…")
	t:send("run the check")
	-- Folded in the committed transcript: command and last line, not the other rows.
	s:eventually(function()
		local text = committed(t)
		assert(text:find("$ printf", 1, true) and text:find("winner-3", 1, true), text)
	end)
	local folded = committed(t)
	lacks(folded, "alpha-1")
	lacks(folded, "omega-2")
	has(committed(t), "Checked the output.")
	-- ctrl+o brings back native detail with the whole output.
	t:press("ctrl+o")
	s:eventually(function()
		local text = committed(t)
		assert(text:find("alpha-1", 1, true) and text:find("omega-2", 1, true) and text:find("winner-3", 1, true), text)
	end)
	t:press("ctrl+o")
	s:eventually(function()
		local text = committed(t)
		assert(
			text:find("$ printf", 1, true) and text:find("winner-3", 1, true) and not text:find("alpha-1", 1, true),
			text
		)
	end)
	s:settled_after(2)
	t:close()
end)
