-- Text and layout arithmetic for tool calls, with the host's `mote.ui`.

local function inside(name, code)
	test(
		name,
		function()
			open({ plugins = "", inside = "mote.tools" }):inside([[
			local kit = require("../kit.lua")(mote)
			local function text(line)
				local out = {}
				for _, span in ipairs(line.spans or line) do out[#out + 1] = span.text end
				return table.concat(out)
			end
			local function texts(lines)
				local out = {}
				for index, line in ipairs(lines) do out[index] = text(line) end
				return out
			end
		]] .. code)
		end
	)
end

inside(
	"a call that did not end well never reads as applied",
	[[
	for status, state in pairs({ running = "running", success = "success", error = "failed",
		interrupted = "cancelled", ["new status"] = "unresolved" }) do
		eq(kit.state({ status = status }), state)
		eq(kit.applied({ status = status, kind = "edit" }), status == "success")
	end
	eq(kit.applied({ status = "success", kind = "read" }), false)
]]
)

inside(
	"missing values and JSON null are empty",
	[[
	eq({ kit.clean(nil), kit.clean(mote.null), kit.clean(" a\n\tb ") }, { "", "", "a b" })
	eq(kit.title({ label = mote.null, name = "read" }), "read")
	eq(kit.verb({ verb = mote.null }), nil)
	eq(kit.argument({ argument = "", path = "a.rs", command = "x" }), "a.rs")
	eq({ kit.exit_code({ exit = "exit 2" }), kit.exit_code({ exit = "exit -1" }), kit.exit_code({ exit = "killed" }) }, { 2, -1 })
	eq({ kit.width(nil), kit.width(0), kit.width(40.7) }, { 80, 1, 40 })
]]
)

inside(
	"wrapping loses nothing and cuts only words that are too wide",
	[[
	eq(kit.wrap("one two three", 7), { "one two", "three" })
	eq(kit.wrap("a 界界界 b", 4), { "a", "界界", "界 b" })
	eq(kit.wrap("", 10), { "" })
]]
)

inside(
	"the first candidate that fits is shown, else the last is cut",
	[[
	local function spans(value) return { kit.span(value) } end
	eq(text(kit.choose(10, spans("too long by far"), spans("short"))), "short")
	eq(text(kit.choose(4, spans("too long by far"), spans("shorter"))), "sho…")
]]
)

inside(
	"hidden rows are counted from the exact total",
	[[
	local rows = { "1", "2", "3", "4", "5" }
	eq({ kit.limit_rows(rows, 2, 90) }, { { "1", "2" }, 88 })
	eq({ kit.limit_rows(rows, nil, 5) }, { rows, 0 })
	eq({ kit.head_tail(rows, 2, 90, { "88", "89", "90" }) }, { { "1", "2" }, { "89", "90" }, 86 })
	-- A tail that is too short would look like the end of something else.
	eq({ kit.head_tail(rows, 2, 90, { "90" }) }, { { "1", "2" }, {}, 88 })
	eq({ kit.head_tail(rows, 5) }, { rows, {}, 0 })
	eq({ kit.more(1), kit.more(3, " (ctrl+o)") }, { "… +1 line", "… +3 lines (ctrl+o)" })
]]
)

inside(
	"output without a tail has one only when all of it is there",
	[[
	local call = { output = "a\tb\nc\n\n", output_lines = 2 }
	eq(kit.output_rows(call), { "a    b", "c" })
	eq(kit.output_tail(call), { "a    b", "c" })
	call.output_lines = 50
	eq({ kit.output_total(call), kit.output_tail(call) }, { 50, {} })
]]
)

inside(
	"diff rows have aligned numbers, signs and a count of the rest",
	[[
	local call = { diff_rows = 12, diff = {
		{ number = 9, sign = "-", spans = { { text = "old", changed = true } } },
		{ number = 10, sign = "+", spans = { { text = "new", token = "syntax.keyword" } } },
	} }
	local function trimmed(lines)
		local out = {}
		for index, line in ipairs(lines) do out[index] = text(line):gsub("%s+$", "") end
		return out
	end
	local lines = kit.diff_lines(call, 40, "  ")
	eq(trimmed(lines), { "   9 - old", "  10 + new", "  … +10 lines" })
	eq({ lines[1].background, lines[2].background }, { nil, nil })
	eq(lines[1].spans[1].text, "  ")
	eq(lines[1].spans[1].background, nil)
	eq(lines[1].spans[2].text, " 9 - ")
	eq(lines[1].spans[2].background, "diff.removedBackground")
	eq(lines[2].spans[2].background, "diff.addedBackground")
	eq(lines[1].spans[3].background, "diff.removedEmphasis")
	eq(lines[2].spans[3].token, "syntax.keyword")
	eq({ text(lines[1]):len(), text(lines[2]):len() }, { 40, 40 })
	eq(lines[1].spans[#lines[1].spans].background, "diff.removedBackground")
	eq(lines[2].spans[#lines[2].spans].background, "diff.addedBackground")
	eq(trimmed(kit.diff_lines(call, 40, "", 1)), { "9 - old", "… +11 lines" })
]]
)

inside(
	"calls inside a call are listed with what went wrong",
	[[
	local call = { children_count = 4, children_failed = 1, children = {
		{ name = "read", status = "success" }, { name = "shell", status = "error" }, { name = "edit", status = "interrupted" },
	} }
	eq(kit.nested(call), "4 nested calls, 1 failed")
	eq({ kit.nested({ children_count = 1 }), kit.nested({}) }, { "1 nested call" })
	eq(texts(kit.child_lines(call, 40, "> ")), { "> read", "> shell · failed", "> edit · cancelled", "> … +1 more" })
]]
)
