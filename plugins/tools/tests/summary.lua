-- The `summary` layout: routine calls share a row, and a call with something
-- to show has a block of its own. `group` draws calls as Mote records them,
-- and `draw` gives the hook a context the test makes.

-- A command by itself keeps its preview.
local PREVIEWS = "{ layouts = { shell = 'one', codemode = 'one' } }"

local function start(opts)
	return open({ plugins = ("{ 'mote.tools', opts = { layout = 'summary', summary = %s } }"):format(opts or "{}") })
end

local function width_of(row) return utf8.len(row) + select(2, row:gsub("界", "")) end

local function fits(rows, width)
	for _, row in ipairs(rows) do
		assert(width_of(row) <= width, ("%d of %d columns: %q"):format(width_of(row), width, row))
	end
end

local function joined(rows) return table.concat(rows, "\n") end

local function find(rows, text)
	for index, row in ipairs(rows) do
		if row:find(text, 1, true) then return index, row end
	end
	error("no row with " .. text .. " in\n" .. joined(rows))
end

local function count(rows, text)
	local found = 0
	for _, row in ipairs(rows) do
		if row:find(text, 1, true) then found = found + 1 end
	end
	return found
end

local function row_of(rows, wanted)
	for index, row in ipairs(rows) do
		if row == wanted or row:gsub("%s+$", "") == wanted then return index end
	end
	error("no row " .. wanted .. " in\n" .. joined(rows))
end

local function span(row, text)
	for _, one in ipairs(row) do
		if one.text:find(text, 1, true) then return one end
	end
	error("no span " .. text)
end

local function any_span(spans, field, value)
	for _, row in ipairs(spans) do
		for _, one in ipairs(row) do
			if one[field] == value then return true end
		end
	end
	return false
end

-- No background on any row, and no padding but a column on the left.
local function unboxed(spans)
	for index, row in ipairs(spans) do
		eq(row.background, nil, "row " .. index)
		eq({ row.padding.top, row.padding.right, row.padding.bottom }, { 0, 0, 0 }, "row " .. index)
		assert(row.padding.left <= 1, "row " .. index)
	end
end

-- Every span after the gutter has one of the two backgrounds of its side.
local function on_diff_background(row, side)
	for index = 2, #row do
		local background = row[index].background
		assert(
			background == "diff." .. side .. "Background" or background == "diff." .. side .. "Emphasis",
			row[index].text
		)
	end
end

local EDIT = {
	"edit",
	{ path = "src/lib.rs", old = "old\n", new = "new\n" },
	"succeeded",
	"Replaced 1 occurrence in src/lib.rs.",
}

test("an edit is a block in the summary, and keeps its detail in the full view", function()
	local s = start()
	local rows, spans = s:group({ EDIT }, { width = 64 })
	eq(#rows, 3, joined(rows))
	unboxed(spans)
	assert(rows[1]:find("\u{f03eb} edit  src/lib.rs  +1 -1", 1, true) == 1, rows[1])
	eq(spans[1].padding.left, 1)
	eq(span(spans[1], "edit").token, "tool.edit")
	local removed = spans[row_of(rows, "│ 1 - old")]
	eq({ removed[1].token, removed[2].token, removed[2].background }, {
		"text.muted",
		"diff.removed",
		"diff.removedBackground",
	})
	on_diff_background(removed, "removed")
	eq(removed[1].background, nil)
	eq(removed[#removed].background, "diff.removedBackground")
	local added = spans[row_of(rows, "╰ 1 + new")]
	eq({ added[1].token, added[2].token, added[2].background }, { "text.muted", "diff.added", "diff.addedBackground" })
	on_diff_background(added, "added")
	eq(added[1].background, nil)
	eq(added[#added].background, "diff.addedBackground")
	eq(count(rows, "Replaced 1 occurrence"), 0)

	local full, all = s:group({ EDIT }, { width = 64, full = true })
	eq(#full, 4, joined(full))
	for _, row in ipairs(full) do
		assert(row ~= "", joined(full))
	end
	local header = find(full, "▸ edit src/lib.rs")
	has(full[header], "+1 -1")
	eq(all[header].background, nil)
	local removed_full = all[row_of(full, "1 - old")]
	eq(removed_full.background, nil)
	for _, part in ipairs(removed_full) do
		eq(part.background, "diff.removedBackground")
	end
	local added_full = all[row_of(full, "1 + new")]
	eq(added_full.background, nil)
	for _, part in ipairs(added_full) do
		eq(part.background, "diff.addedBackground")
	end
	eq(all[find(full, "Replaced 1 occurrence")].background, nil)
end)

test("calls of one kind share a row, and a failure is under it", function()
	local rows, spans = start():group({
		{ "read", { path = "src/a.rs" }, "succeeded", "one\n" },
		{ "read", { path = "src/b.rs" }, "failed", "two\n" },
	}, { width = 64 })
	eq(#rows, 2, joined(rows))
	assert(rows[1]:find("▸ ", 1, true) == 1, rows[1])
	has(rows[1], "read 2")
	has(rows[1], "1 failed")
	eq(rows[2], "╰ two")
	unboxed(spans)
	eq(spans[1][1].token, "accent")
	eq(span(spans[1], "1 failed").token, "error")
	eq({ spans[2][1].token, spans[2][2].token }, { "text.muted", "error" })
end)

test("a shell call says how it ended in the header, and shows its output once", function()
	local s = start(PREVIEWS)
	local call = {
		"shell",
		{ command = "echo checked" },
		"succeeded",
		"first line\nsecond line\n[stderr]\nwarn once\nexit status: 0",
	}
	local rows, spans = s:group({ call }, { width = 80 })
	eq(#rows, 5, joined(rows))
	has(rows[1], "shell")
	has(rows[1], "echo checked")
	has(rows[1], "4 lines")
	lacks(rows[1], "first line")
	eq({ rows[2], rows[3], rows[4], rows[5] }, { "│ first line", "│ second line", "│ [stderr]", "╰ warn once" })
	unboxed(spans)

	local full = s:group({ call }, { width = 80, full = true })
	local header = find(full, "▸")
	has(full[header], "shell echo checked · exit 0")
	lacks(full[header], "first line")
	for _, text in ipairs({ "first line", "second line", "warn once" }) do
		eq(count(full, text), 1, text)
	end
end)

test("a call by itself has one glyph and token for each status", function()
	local s = start()
	for _, case in ipairs({
		{ "running", "▸", "text.muted" },
		{ "unknown", "▸", "text.muted" },
		{ "unresolved", "?", "text.muted" },
		{ "success", "▸", "text.muted", "exit 0" },
		{ "error", "✗", "tool.error", "exit 1" },
		{ "interrupted", "⊘", "text.muted", "signal 9" },
	}) do
		local status, glyph, token, exit = table.unpack(case)
		local rows, spans = s:draw("tools", {
			name = "shell",
			label = "shell",
			kind = "shell",
			server = "",
			status = status,
			argument = "cargo test",
			summary = "distinct summary",
			nested = true,
			exit = exit,
		})
		eq(rows, { exit and ("%s shell cargo test · %s ⋯"):format(glyph, exit) or glyph .. " shell cargo test ⋯" })
		local row = spans[1]
		unboxed(spans)
		eq(row.padding.left, 1, status)
		eq({ row[1].token, row[2].token, row[4].token }, { token, "tool.name", "tool.argument" }, status)
		for index = 5, #row do
			eq(row[index].token, "text.muted", status)
		end
	end
end)

test("a group shows what runs, what was stopped and its nested calls", function()
	local s = start(PREVIEWS)
	local read = { "read", { path = "src/agent_loop.rs" }, "succeeded", "one\ntwo\nthree\n" }
	local rows, spans = s:group({ read }, { width = 80 })
	eq(#rows, 1, joined(rows))
	assert(rows[1]:find("▸ ", 1, true) == 1, rows[1])
	eq({ span(spans[1], "▸").token, span(spans[1], "read").token }, { "accent", "text.muted" })

	rows, spans = s:group({ read, { "shell", { command = "cargo test" } } }, { width = 80 })
	eq(#rows, 2, joined(rows))
	eq(rows[1], "▸ \u{f0219} read")
	has(rows[2], "shell")
	has(rows[2], "cargo test")
	has(rows[2], "running")
	eq(span(spans[2], "running").token, "warning")

	local stopped =
		{ "shell", { command = "cargo test" }, "cancelled", "cancelled", children = { { "grep", "failed" } } }
	rows, spans = s:group({ read, stopped }, { width = 80 })
	eq(#rows, 3, joined(rows))
	for _, text in ipairs({ "shell", "cargo test", "interrupted", "1 child", "1 failed" }) do
		has(rows[2], text)
	end
	eq(span(spans[2], "interrupted").token, "warning")
	eq(span(spans[2], "1 failed").token, "error")
	eq(rows[3], "╰ cancelled")
	eq(spans[3][1].token, "text.muted")
end)

test("a long diff and long output say what they leave out", function()
	local old, new = { "old first" }, { "new first" }
	for number = 2, 21 do
		old[#old + 1], new[#new + 1] = "line " .. number, "line " .. number
	end
	local body = ("x"):rep(600)
	local rows, spans = start(PREVIEWS):group({
		{
			"edit",
			{ path = "src/lib.rs", old = joined(old) .. "\n", new = joined(new) .. "\n" },
			"succeeded",
			"Replaced 1 occurrence in src/lib.rs.",
		},
		{ "shell", { command = "print big" }, "succeeded", body .. "\nexit status: 0" },
	}, { width = 120 })
	eq(#rows, 13, joined(rows))
	assert(rows[1]:find("\u{f03eb} edit  src/lib.rs  +1 -1", 1, true) == 1, rows[1])
	eq(spans[1].background, nil)

	local removed = spans[row_of(rows, "│ 1 - old first")]
	eq(removed[2].background, "diff.removedBackground")
	eq(removed.background, nil)
	on_diff_background(removed, "removed")
	local added = spans[row_of(rows, "│ 1 + new first")]
	eq(added[2].background, "diff.addedBackground")
	eq(added.background, nil)
	on_diff_background(added, "added")
	for _, one in ipairs(spans[row_of(rows, "│ 2   line 2")]) do
		eq(one.background, nil, "unchanged context")
	end
	local omitted = spans[row_of(rows, "╰ … +14 more lines")]
	eq({ omitted[1].token, omitted[2].token }, { "text.muted", "text.muted" })

	local header = find(rows, "print big")
	has(rows[header], "shell")
	lacks(rows[header], "0ms")
	eq(spans[header].background, nil)
	eq(count(rows, body), 0)
	eq(count(rows, "xxxx"), 1)
	local output, text = find(rows, "xxxx")
	assert(text:find("│ ", 1, true) == 1, text)
	has(text, "…")
	eq(spans[output].background, nil)
	eq(spans[row_of(rows, "╰ … +88 more bytes")][1].token, "text.muted")
end)

test("routine calls are compact rows, and a file change is a block", function()
	local rows = start():group({
		{ "read", { path = "src/lib.rs" }, "succeeded", "one\ntwo\n" },
		{
			"edit",
			{ path = "src/lib.rs", old = "alpha\nalpha\n", new = "beta\nalpha\n" },
			"succeeded",
			"Replaced 1 occurrence in src/lib.rs.",
		},
		{ "shell", { command = "echo ok" }, "succeeded", "ok\nexit status: 0" },
	}, { width = 100 })
	eq(rows[1], "▸ \u{f0219} read")
	for _, text in ipairs({ "edit", "src/lib.rs", "+1", "-1", "alpha", "beta" }) do
		find(rows, text)
	end
	eq(rows[#rows], "▸ \u{e795} shell")
end)

-- Commands and Code Mode join the reads around them. One row says how many
-- calls there were; what they were about needs a row for each tool.
test("a run of routine calls is one row until it does not fit", function()
	local s = start()
	local function read(path) return { name = "read", kind = "read", status = "success", path = path } end
	local function drawn(width, calls) return (s:draw("tool_group", { width = width, calls = calls })) end
	local calls = {
		read("src/alpha.rs"),
		{
			name = "shell",
			kind = "shell",
			status = "success",
			command = "cargo test --locked --lib frontend",
			output = "one\ntwo",
			elapsed_ms = 2200,
		},
		read("src/beta.rs"),
		{ name = "codemode", kind = "codemode", status = "success", code = "return 1", output = "1" },
		read("src/gamma.rs"),
	}
	eq(drawn(80, calls), { "▸ \u{f0219} read 3 · \u{e795} shell · \u{f031e} codemode · 2.2s" })
	-- A command too long for its row is cut, not counted.
	eq(drawn(32, calls), {
		"▸ \u{f0219} read 3 · alpha.rs, +2",
		"  \u{e795} shell 1 · cargo test…  2.2s",
		"  \u{f031e} codemode 1 · return 1",
	})

	-- A call that runs is told where it fits, and never opens the row.
	calls = { read("src/alpha.rs"), { name = "shell", kind = "shell", status = "running", command = "cargo test" } }
	eq(drawn(40, calls), { "▸ \u{f0219} read · \u{e795} shell · 1 running" })
	eq(drawn(24, calls), { "▸ \u{f0219} read · \u{e795} shell" })
end)

test("a group reports a failure, at any width", function()
	local s = start()
	local rows = s:group({
		{ "read", { path = "missing.txt" }, "failed", "not found: missing.txt" },
		{ "read", { path = "src/lib.rs" }, "succeeded", "body\n" },
	}, { width = 80 })
	find(rows, "1 failed")
	find(rows, "not found: missing.txt")
	fits(s:group({ { "read", { path = "src/lib.rs" } } }, { width = 8 }), 8)
end)

test("a group names tools and diffs by their own tokens", function()
	local rows, spans = start():group(
		{ { "edit", { path = "src/lib.rs", old = "old\n", new = "new\n" }, "succeeded", "ok" } },
		{ width = 100 }
	)
	assert(any_span({ spans[find(rows, "edit")] }, "token", "tool.edit"))
	assert(any_span(spans, "background", "diff.addedBackground"))
	assert(any_span(spans, "background", "diff.removedBackground"))
end)

-- One call for the `tool_group` hook.
local function described(fields)
	local call = {
		name = "read",
		status = "success",
		kind = "read",
		path = "src/lib.rs",
		argument = "src/lib.rs",
		summary = "src/lib.rs",
		nested = false,
	}
	for key, value in pairs(fields or {}) do
		call[key] = value
	end
	return call
end

local function one(s, fields)
	local rows, spans = s:draw("tool_group", { width = 80, calls = { described(fields) } })
	return joined(rows), spans
end

test("a group shows how long calls took, when that is known", function()
	local s = start()
	has(one(s, { elapsed_ms = 500 }), "500ms")
	has(one(s, { elapsed_ms = 1500 }), "1.5s")
	local zero = one(s, { elapsed_ms = 0 })
	lacks(zero, "ms")
	lacks(zero, "0.0s")
	lacks(one(s), "0.0s")
end)

test("a group counts nested calls and leaves paths out", function()
	local s = start()
	local read, spans = one(s, { path = "work/README.md", argument = "work/README.md", summary = "README.md" })
	lacks(read, "README.md")
	assert(any_span(spans, "token", "tool.read"), read)

	local code, marked = one(s, {
		name = "codemode",
		kind = "codemode",
		argument = "const x = 1;",
		summary = "const x = 1;",
		code = "const x = 1;",
		output = "ok",
		nested = true,
		children_count = 2,
		children_failed = 1,
	})
	has(code, "2 children")
	has(code, "1 nested failed")
	assert(any_span(marked, "token", "tool.codemode"), code)
end)

test("a call that did not succeed is marked, and a stopped write shows nothing applied", function()
	local s = start()
	for _, case in ipairs({
		{ "running", "running" },
		{ "interrupted", "interrupted" },
		{ "unresolved", "unresolved" },
		{ "pending", "pending" },
		{ "skipped", "skipped" },
		{ "mystery", "unknown" },
	}) do
		local text, spans = one(s, { status = case[1] })
		has(text, case[2])
		assert(any_span(spans, "token", "warning"), case[1])
		assert(not any_span(spans, "token", "tool.read"), case[1])
	end

	local text, spans = one(s, {
		name = "write",
		status = "interrupted",
		kind = "write",
		path = "out/draft.txt",
		argument = "out/draft.txt",
		summary = "draft.txt",
		added = 1,
		removed = 0,
		diff = { { number = 1, sign = "+", spans = { { text = "unapplied", token = "text.primary" } } } },
	})
	has(text, "interrupted")
	lacks(text, "unapplied")
	assert(any_span(spans, "token", "warning"), text)
	assert(not any_span(spans, "background", "diff.addedBackground"), text)
end)

test("a read of a skill is named as one, and a todo that worked is left out", function()
	local s = start()
	local rows = s:group({
		{ "read", { path = "/home/me/skills/quiet-transcript/SKILL.md" }, "succeeded", "skill body" },
		{ "todo", { todos = {} }, "succeeded", "updated" },
	}, { width = 40 })
	local _, skill = find(rows, "quiet-transcript")
	has(skill, "\u{f00ba}")
	eq(count(rows, "todo"), 0)

	eq(count(s:group({ { "todo", { todos = {} }, "succeeded", "updated" } }, { width = 80 }), "todo"), 0)
	local failed = s:group({ { "todo", { todos = {} }, "failed", "todo failed" } }, { width = 80 })
	local _, row = find(failed, "todo")
	has(row, "\u{f0156}")
end)

test("the rest of a long command is cut to the rows it has", function()
	local s = start(PREVIEWS)
	local command = "echo first\necho second\necho third\necho fourth"
	local rows = s:group({ { "shell", { command = command }, "succeeded", "final output\n" } }, { width = 40 })
	fits(rows, 40)
	find(rows, "echo first")
	eq(count(rows, "echo second"), 1)
	local _, second = find(rows, "echo second")
	assert(second:find("│ ", 1, true) == 1, second)
	has(second, "…")
	eq({ count(rows, "echo third"), count(rows, "echo fourth"), count(rows, "╰ ") }, { 0, 0, 1 })
	local _, last = find(rows, "╰ ")
	has(last, "final output")

	local drawn, spans = s:draw("tool_group", {
		width = 40,
		calls = {
			{
				name = "shell",
				status = "success",
				kind = "shell",
				command_spans = {
					{ text = "echo first\n", token = "text.primary" },
					{ text = "echo second", token = "syntax.keyword" },
				},
				summary = "echo first\necho second",
				output = "final output\n",
				nested = false,
			},
		},
	})
	assert(any_span(spans, "token", "syntax.keyword"))
	find(drawn, "echo second")
	find(drawn, "final output")
end)

test("a preview says what it leaves out, and closes on the last row", function()
	local s = start(PREVIEWS)
	local function shell(command, fields)
		local call = {
			name = "shell",
			label = "shell",
			kind = "shell",
			status = "success",
			command_spans = { { text = command, token = "text.secondary" } },
		}
		for key, value in pairs(fields) do
			call[key] = value
		end
		return call
	end
	local function edit(shown, more)
		local diff = {}
		for number = 1, shown do
			diff[number] = { number = number, sign = "+", spans = { { text = "x" } } }
		end
		return {
			name = "edit",
			label = "edit",
			kind = "edit",
			status = "success",
			path = "a.rs",
			diff = diff,
			more = more,
			added = shown + more,
		}
	end
	for _, case in ipairs({
		-- The rest of a command stays open for the output below it.
		{ shell("one\n\ttwo\nthree", { output = "ok" }), { "│   two …", "╰ ok" } },
		{ shell("one\ntwo", { output = "" }), { "│ two" } },
		-- The end of the output, with colours and tabs taken out.
		{
			shell("run", { output = "a\nb\nc\nd\n\27[31me\27[0m\n\tf\n\n" }),
			{ "│ … 1 earlier lines", "│ b", "│ c", "│ d", "│ e", "╰   f" },
		},
		-- The tool kept the start. Lines and bytes are counted apart.
		{
			shell("run", {
				output = "a\nb",
				output_truncated = true,
				output_line_count = 70000,
				output_omitted_bytes = 80000,
				output_recorded_omitted_bytes = 90000,
			}),
			{ "│ a", "│ b", "╰ … +69998 more lines · +80000 more bytes · 90000 bytes omitted by tool" },
		},
		{ shell("run", { output = "", output_truncated = true }), { "╰ … output truncated" } },
		{ edit(2, 0), { "│ 1 + x", "╰ 2 + x" } },
		{ edit(1, 7), { "│ 1 + x", "╰ … +7 more lines" } },
		{ edit(9, 0), { "╰ … +1 more lines" } },
	}) do
		local rows = s:draw("tool_group", { width = 100, calls = { case[1] } })
		for index, row in ipairs(rows) do
			rows[index] = row:gsub("%s+$", "")
		end
		local wanted, ending = case[2], {}
		for index = #rows - #wanted + 1, #rows do
			ending[#ending + 1] = rows[index]
		end
		eq(ending, wanted, joined(rows))
		assert(#rows > #wanted, joined(rows))
	end
end)

-- The rail is measured before the text is cut, so no row is too wide.
test("previews fit at every width", function()
	local s = start(PREVIEWS)
	local wide = "界界界 a wide row\nand 界"
	for _, call in ipairs({
		{ name = "shell", label = "shell", kind = "shell", status = "success", command = wide, output = wide },
		{ name = "codemode", label = "codemode", kind = "codemode", status = "error", code = wide, output = wide },
		{ name = "write", label = "write", kind = "write", status = "success", path = "a/界/b.txt", code = wide },
		{ name = "edit", label = "edit", kind = "edit", status = "error", path = "a.rs", output = wide },
	}) do
		for width = 2, 39 do
			local rows = s:draw("tool_group", { width = width, calls = { call } })
			-- One column of padding is on the left.
			fits(rows, width - 1)
		end
	end
end)

test("the options cap rows, hide durations and keep finished todos", function()
	local rows = start([[{
		layouts = { shell = "one", codemode = "one" },
		diff_rows = 1,
		command_rows = 1,
		code_rows = 2,
		duration = false,
		done_todos = true,
	}]]):draw("tool_group", {
		width = 100,
		calls = {
			{
				kind = "edit",
				name = "edit",
				status = "success",
				path = "a.rs",
				diff = { { number = 1, sign = "+", text = "first" }, { number = 2, sign = "+", text = "second" } },
				more = 0,
			},
			{
				kind = "shell",
				name = "shell",
				status = "success",
				command = "echo first\necho second",
				elapsed_ms = 1234,
			},
			{
				kind = "codemode",
				name = "codemode",
				status = "success",
				code = "const first = 1;\nconst second = 2;\nconst third = 3;",
			},
			{ kind = "todo", name = "todo", status = "success", summary = "done" },
		},
	})
	local text = joined(rows)
	for _, wanted in ipairs({ "first", "… +1 more lines", "echo first …", "const first", "const second", "todo" }) do
		has(text, wanted)
	end
	for _, unwanted in ipairs({ "echo second", "const third", "1.2s" }) do
		lacks(text, unwanted)
	end
end)

test("an icon and a layout are set for one tool", function()
	local rows = start([[{ icons = { shell = ">" }, layouts = { shell = "one" } }]]):draw("tool_group", {
		width = 100,
		calls = {
			{ kind = "shell", name = "shell", status = "success", command = "echo one" },
			{ kind = "shell", name = "shell", status = "success", command = "echo two" },
			{ kind = "read", name = "read", status = "success", path = "a.txt" },
		},
	})
	find(rows, "> shell")
	-- "one" gives each command its own preview. Otherwise the two share a row.
	local _, first = find(rows, "echo one")
	lacks(first, "echo two")
	local _, second = find(rows, "echo two")
	lacks(second, "echo one")
end)

test("a call of an unknown tool shows its arguments", function()
	local s = start()
	local rows = s:group({ { "lookup", { query = "retry" } } }, { width = 80 })
	has(joined(rows), 'query="retry"')
end)
