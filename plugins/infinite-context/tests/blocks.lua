-- What may be folded and how it is saved, in a real session. The code in the
-- long strings runs as `mote.infinite-context`, with the `mote` that plugins get.

local CODE = 'fn refresh() {\n\tlet token = "refresh_token";\n\tassert_eq!(token, expected);\n}\n'

-- Positions: 1 the user, 2 two calls, 3 the code, 4 a long file, 5 the answer,
-- 6 the user, 7 the answer.
local function history()
	local s = open({
		plugins = "",
		inside = "mote.infinite-context",
		files = { ["code.rs"] = CODE, ["long.txt"] = ("oversized-evidence-"):rep(80) },
	})
	s:expect_calls({ { "read", { path = "code.rs" } }, { "read", { path = "long.txt" } } })
	s:turn("Investigate")
	s:turn("next " .. ("step "):rep(60))
	eq(s:through(), 7)
	return s
end

local SETUP = [[
	local ANY = { preserve_recent_messages = 0, preserve_recent_tokens = 0, min_range_chars = 0, min_summary_chars = 0 }
	local new_blocks = require("../blocks.lua")
	local blocks = new_blocks(mote, ANY)
	local function rejected(range, options)
		local value, problem = (options and new_blocks(mote, options) or blocks).compress({ ranges = range.first and { range } or range })
		eq(value, nil)
		return problem
	end
	local function tool(pos, text)
		return { pos = pos, entry = { kind = "tool", outcome = { id = "t" .. pos, status = "succeeded", content = text } } }
	end
]]

-- Every case runs in a session of its own, after the conversation above.
local function inside(name, code)
	test(name, function() history():inside(SETUP .. code) end)
end

inside(
	"a range may not hold the active request, overlap another or split a group of calls",
	[[
	has(rejected({ first = 1, last = 6, topic = "t", summary = "A summary." }), "active user request")
	has(rejected({
		{ first = 2, last = 3, topic = "a", summary = "summary a" },
		{ first = 3, last = 4, topic = "b", summary = "summary b" },
	}), "overlap")
	has(rejected({ first = 2, last = 3, topic = "t", summary = "A trace." }), "boundary")
	has(rejected({ first = 99, last = 100, topic = "t", summary = "stale" }), "invalid compression range")
	eq(blocks.load().blocks, {}, "a rejected batch saves nothing")
]]
)

inside(
	"by default recent messages are protected and small folds are refused",
	[[
	local enough = ("key fact "):rep(8)
	local function problem(options, last, summary)
		return rejected({ first = 2, last = last, topic = "t", summary = summary }, options)
	end
	local recent = { preserve_recent_tokens = 0 }
	eq(problem(recent, 5, enough), "range touches protected recent work", "5 to 7 are the last three messages")
	has(problem(recent, 4, enough), "ranges too small")
	has(problem(recent, 4, "short"), "summary too short")
	has(problem(recent, 4, ("x"):rep(20001)), "summary too long")
	local by_size = { preserve_recent_messages = 0, preserve_recent_tokens = 200 }
	eq(problem(by_size, 4, enough), "range touches protected recent work")
]]
)

test("a fold keeps older folds inside it, and a restart finds them", function()
	local s = history()
	s:inside(SETUP .. [[
		local first = assert(blocks.compress({ ranges = { { first = 2, last = 4, topic = "trace", summary = "First tier." } } }))
		eq(first.blocks[1].id, "b1")
		local fold = first.folds[1]
		eq({ fold.first, fold.last, fold.tier }, { 2, 4, 1 })
		eq(fold.saved, fold.source - fold.summary)
		eq(fold.saved > 0, true)
	]])
	-- A command sees history as it was when the command began.
	s:inside(SETUP .. [[
		local second = assert(blocks.compress({ ranges = { { first = 2, last = 5, topic = "outer", summary = "All." } } }))
		eq(second.blocks[1].children[1].id, "b1")
		eq(second.folds[1].tier, 2)
	]])
	s:restart()
	s:inside(SETUP .. [[
		local outer = blocks.load().blocks[1]
		eq({ outer.first, outer.last, outer.children[1].first, outer.children[1].last }, { 2, 5, 2, 4 })
		has(rejected({ first = 2, last = 4, block_id = outer.id, topic = "outer", summary = "revised" }), "exact range")
	]])
end)

inside(
	"a checkpoint that cannot be written is no fold",
	[[
	local history = setmetatable({ record_extension = function() error("the disk is full") end }, { __index = mote.history })
	local failing = new_blocks(setmetatable({ history = history }, { __index = mote }), ANY)
	local value, problem = failing.compress({ ranges = { { first = 2, last = 4, topic = "t", summary = "A summary." } } })
	eq(value, nil)
	has(problem, "the disk is full")
	eq(blocks.load().blocks, {})
]]
)

test("a malformed checkpoint is refused", function()
	local s = history()
	local function refused(problem, payload)
		s:inside("mote.history.record_extension('checkpoint', ...)", payload)
		s:inside(SETUP .. [[
			local value, problem = blocks.load()
			eq(value, nil)
			has(problem, ...)
		]], problem)
	end
	local block = { id = "bad", first = 2, last = 3, topic = "x", summary = "x", children = "none" }
	refused("malformed checkpoint block", { version = 1, blocks = { block } })
	refused("blocks/children must be arrays", { version = 1 })
end)

inside(
	"folds of one depth next to each other can be combined",
	[[
	local function candidates(records, folded, edges)
		return blocks.candidates({ records = records, blocks = folded, edges = edges })
	end
	local function block(id, first, last, children)
		return { id = id, first = first, last = last, topic = id, summary = id, children = children or {} }
	end
	-- c has a gap before it.
	local found = candidates({}, { block("a", 1, 2), block("b", 3, 4), block("c", 6, 7) }, { [0] = true, [4] = true })
	eq(#found.spans, 1)
	eq({ found.spans[1].tier, found.spans[1].first, found.spans[1].last, found.counts[2] }, { 2, 1, 4, 2 })
	-- A block counts as the depth it has, not as its archived children.
	found = candidates({}, {
		block("a", 1, 2, { block("old-a", 1, 1) }), block("b", 3, 4, { block("old-b", 3, 3) }),
	}, { [0] = true, [4] = true })
	eq(#found.spans, 1)
	eq({ found.spans[1].tier, found.spans[1].first, found.spans[1].last, found.counts[2] }, { 3, 1, 4, 0 })
]]
)

test("a plugin's record between two folds does not keep them apart", function()
	local s = history()
	s:inside(SETUP .. [[
		assert(blocks.compress({ ranges = { { first = 2, last = 5, topic = "a", summary = "A" } } }))
	]])
	-- 8 is the record of that fold.
	local long = "more " .. ("detail "):rep(60)
	s:turn(long)
	s:turn("last")
	s:inside(SETUP .. [[
		assert(blocks.compress({ ranges = {
			{ first = 6, last = 7, topic = "b", summary = "B" },
		} }))
	]])
	s:inside(SETUP .. [[
		assert(blocks.compress({ ranges = { { first = 9, last = 10, topic = "c", summary = "C" } } }))
	]])
	s:inside(SETUP .. [[
		local found
		for _, span in ipairs(blocks.candidates(blocks.view()).spans) do
			if span.tier == 2 then found = span end
		end
		eq(found and { found.first, found.last }, { 2, 10 })
		assert(blocks.compress({ ranges = { { first = 2, last = 10, topic = "all", summary = "ABC" } } }))
	]])
end)

inside(
	"a candidate is a long run of closed records",
	[[
	local text, records = ("x"):rep(2500), {}
	for pos = 1, 3 do records[pos] = tool(pos, text) end
	local found = blocks.candidates({ records = records, blocks = {}, edges = { [0] = true, true, true, true } })
	eq(#found.spans, 1)
	local span = found.spans[1]
	eq({ span.tier, span.first, span.last, span.chars }, { 1, 1, 3, 7500 })
	eq(span.tokens, 3 * blocks.token_cost(records[1]))

	-- One protected member of a group protects the whole group.
	found = blocks.candidates({
		records = {
			{ pos = 1, entry = { kind = "assistant", reply = { text = text, calls = { { id = "c", name = "read", args = "{}" } } } } },
			{ pos = 2, entry = { kind = "user", text = text } },
		},
		blocks = {},
		edges = { [0] = true, [2] = true },
	})
	eq(found.spans, {})
	eq({ found.protected[1].reason, found.protected[2].reason }, { "group", "active" })
]]
)

inside(
	"a request refers to history and shows each fold as one message",
	[[
	local projection = require("../projection.lua")
	local view = {
		records = {
			{ pos = 41, entry = { kind = "extension", owner = "x", entry_kind = "y" } },
			{ pos = 42, entry = { kind = "user", text = "hello" } },
			tool(59, "result"),
		},
		blocks = { { id = "b3", first = 42, last = 58, topic = "x", summary = "summary", children = {} } },
		edges = {},
	}
	local before = mote.json.encode(view.records)
	local items, refs = projection.build(mote, blocks, view, "")
	eq(mote.json.encode(view.records), before, "the records stay as they were")
	eq({ #items, #refs }, { 3, 3 })
	eq({ refs[1].pos, refs[1].first, refs[1].depth }, { 58, 42, 1 })
	has(items[1].message.entry.text, 'type="block" range="42-58" depth="1">b3</mem>\n')
	eq(items[1].message.entry.text:find("<mem tokens=", 1, true), 1)
	eq(items[2], { kind = "history", first = 42, last = 42,
		prefix = ('<mem tokens="%d" type="user">42</mem>\n'):format(blocks.token_cost(view.records[2])) })
	eq({ refs[2].pos, refs[3].pos, refs[3].tagged }, { 42, 59, true })

	items, refs = projection.build(mote, blocks, { blocks = {}, edges = {}, records = {
		{ pos = 9, entry = { kind = "extension", entry_kind = "workflow.feedback", payload = { feedback = "keep this" } } },
	} }, "")
	eq({ items[1].message.text, refs[1].pos }, { "Workflow feedback: keep this", 9 })
]]
)

inside(
	"a persisted tier stamp still holds back",
	[[
	local policy = require("../policy.lua")
	local restored = mote.json.decode(mote.json.encode({ base = 100000, revision = 0, by_tier = { [2] = 130000 } }))
	eq(type(restored.by_tier["2"]), "number", "JSON turns the key into text")
	eq(policy.observe(restored, { id = 1, kind = "activity", now_ms = 1000000 }).by_tier, { [2] = 130000 })
]]
)

inside(
	"the status hides a decision of another session or a later history",
	[[
	local tools = {}
	local own = { tools = { register = function(spec) tools[spec.name] = spec.handler end }, commands = { register = function() end } }
	local runtime = { session_id = "s1" }
	require("../tools.lua").setup(setmetatable(own, { __index = mote }), {}, blocks, runtime)
	local function status(through, session)
		runtime.snapshot = { session_id = "s1", through = through, decision = { action = "hold", reason = "quiet" },
			refs = { { pos = 3, kind = "tool", tokens = 10, tagged = false } } }
		return tools.infinite_context_status({ session_id = session, args = {} })
	end
	local now = status(7)
	has(now, "Last preparation snapshot (historical): bound=7 session=s1 action=hold reason=quiet")
	eq(status(7), now, "reading it changes nothing")
	has(status(5), "Last preparation snapshot (historical): bound=5")
	has(status(5), "Last preparation references (historical; first=1 limit=20 total=1):")
	for _, hidden in ipairs({ status(8), status(7, "other") }) do
		has(hidden, "Decision: unavailable")
		has(hidden, "Current numeric references (first=1 limit=20 total=7):")
	end
]]
)
