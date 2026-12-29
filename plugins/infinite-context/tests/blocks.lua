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
	"a range may not hold the active request, overlap another or exceed history",
	[[
	has(rejected({ first = 1, last = 6, topic = "t", summary = "A summary." }), "active user request")
	has(rejected({
		{ first = 2, last = 3, topic = "a", summary = "summary a" },
		{ first = 3, last = 4, topic = "b", summary = "summary b" },
	}), "overlap")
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
		has(rejected({ first = 2, last = 4, block_id = outer.id, topic = "outer", summary = "revised" }), "block_id")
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

test("result endpoints resolve whole groups and partial batches save accepted subset", function()
	local s = history()
	s:inside(SETUP .. [[
		local records = mote.history.read(1, mote.history.bound())
		local active_user
		for _, r in ipairs(records) do
			if r.entry.kind == "user" and r.entry.from == nil then active_user = r.pos end
		end
		local partial = assert(blocks.compress({ ranges = {
			{ first = 3, last = 3, topic = "g", summary = "Group facts and verified identifiers." },
			{ first = active_user, last = active_user, topic = "bad", summary = "x" },
		} }))
		eq({ partial.blocks[1].first, partial.blocks[1].last }, { 2, 4 })
		eq({ #partial.blocks, #partial.skipped }, { 1, 1 })
		has(partial.skipped[1], "active user request")
	]])
	s:inside(SETUP .. [[
		eq(#blocks.load().blocks, 1, "one checkpoint with only the accepted block")
		has(rejected({ first = 3, last = 5, topic = "t", summary = "Partial." }), "partially overlaps")
		local before = mote.json.encode(blocks.load())
		eq(blocks.compress({ ranges = { { first = 6, last = 6, topic = "a", summary = "x" } } }), nil)
		eq(mote.json.encode(blocks.load()), before, "all-rejected batch saves nothing")
	]])
end)

test("workflow.feedback is a hard barrier and stays visible after restart", function()
	local s = history()
	s:inside(SETUP .. [[ mote.history.record_extension("workflow.feedback", { feedback = "KEEP THIS FEEDBACK" }) ]])
	s:turn("later human prompt")
	s:inside(SETUP .. [[
		local fpos
		for _, r in ipairs(mote.history.read(1, mote.history.bound())) do if r.entry.entry_kind == "workflow.feedback" then fpos = r.pos end end
		has(rejected({ first = 2, last = fpos, topic = "t", summary = "Across feedback." }), "feedback")
		assert(blocks.compress({ ranges = { { first = 3, last = 3, topic = "g", summary = "Group facts only." } } }))
	]])
	s:restart()
	s:inside(SETUP .. [[
		local v, found = assert(blocks.view()), false
		eq(#v.blocks, 1)
		for _, r in ipairs(v.records) do if r.entry.entry_kind == "workflow.feedback" then found = r.pos == 8 end end
		assert(found, "feedback stays at its history position")
		has(mote.json.encode(require("../projection.lua").build(mote, blocks, v, "")), "Workflow feedback: KEEP THIS FEEDBACK")
	]])
end)

test("real consolidation includes raw exchanges between blocks and survives restart", function()
	local s = history()
	s:inside(
		SETUP
			.. [[ assert(blocks.compress({ ranges = { { first = 2, last = 4, topic = "one", summary = "First trace facts." } } })) ]]
	)
	s:turn("between " .. ("alpha beta gamma "):rep(200))
	s:expect_call("read", { path = "code.rs" })
	s:turn("middle")
	s:inside(SETUP .. [[
		local cf
		for _, r in ipairs(mote.history.read(5, mote.history.bound())) do
			if r.entry.kind == "assistant" and r.entry.reply.calls[1] and r.entry.reply.calls[1].name == "read" then cf = r.pos end
		end
		assert(cf and blocks.compress({ ranges = { { first = cf, last = cf + 1, topic = "two", summary = "Second facts." } } }))
	]])
	s:turn("final turn after folds")
	s:inside(SETUP .. [[
		local b = blocks.load().blocks
		eq(#b, 2)
		local span
		for _, sp in ipairs(blocks.candidates(blocks.view()).spans) do
			if sp.tier == 2 and sp.first == b[1].first and sp.last == b[2].last then span = sp end
		end
		assert(span and #span.ids == 2)
		local v = assert(blocks.view())
		local st, cand = assert(blocks.status()), blocks.candidates(v)
		eq(st.foldable_tokens, cand.pending[1])
		local t1 = {}
		for _, sp in ipairs(cand.spans) do if sp.tier == 1 then t1[#t1 + 1] = sp end end
		eq(#st.eligible, #t1)
		for i, row in ipairs(st.eligible) do eq({ row.first, row.last, row.tokens }, { t1[i].first, t1[i].last, t1[i].tokens }) end
		local range = { first = span.first, last = span.last, topic = "outer", summary = "Outer summary combining both blocks and exchanges." }
		local projection = require("../projection.lua")
		local _, refs = projection.build(mote, blocks, v, nil, nil)
		local expected_source = 0
		for _, ref in ipairs(refs) do
			local in_span = ref.kind == "block" and ref.first >= range.first and ref.last <= range.last
				or ref.kind ~= "block" and ref.pos >= range.first and ref.pos <= range.last
			if in_span then expected_source = expected_source + ref.tokens end
		end
		local applied = assert(blocks.compress({ ranges = { range } }))
		eq({ applied.folds[1].tier, #applied.blocks[1].children }, { 2, 2 })
		eq(applied.folds[1].source, expected_source)
		local message = projection.block_message(mote, blocks, applied.blocks[1])
		eq(applied.folds[1].summary, mote.tokens.estimate_message(message))
	]])
	s:restart()
	s:inside(SETUP .. [[ eq(#blocks.load().blocks, 1) ]])
end)

inside(
	"24k bounds, tails, feedback and holes shape T1 and T2 candidates",
	[[
	local all = {}
	local function add(entry)
		all[#all + 1] = { pos = #all + 1, entry = entry }
		return #all
	end
	local function group(chars)
		local ca = "c" .. #all
		add({ kind = "assistant", reply = { text = "", calls = { { id = ca, name = "read", args = "{}" } } } })
		add({ kind = "tool", outcome = { id = ca, status = "succeeded", content = ("x"):rep(chars) } })
	end
	local function group_with_meta(chars)
		group(chars)
		add({ kind = "extension", owner = "mote.infinite-context", entry_kind = "policy", payload = {} })
	end
	local function view()
		local bounds, edges = mote.history.boundaries(all), { [0] = true }
		for i in ipairs(all) do edges[i] = bounds[i] end
		return { records = all, blocks = {}, edges = edges }
	end
	local popt = { preserve_recent_messages = 0, preserve_recent_tokens = 0, min_range_chars = 1000, min_summary_chars = 0 }
	local packer = new_blocks(mote, popt)
	for _ = 1, 9 do group_with_meta(16000) end
	group(20)
	local tiny_l = #all
	add({ kind = "user", text = "active human" })
	local v = view()
	local t1 = {}
	for _, sp in ipairs(packer.candidates(v).spans) do if sp.tier == 1 then t1[#t1 + 1] = sp end end
	assert(#t1 >= 2, "multiple bounded spans")
	for i, sp in ipairs(t1) do
		assert(sp.tokens <= 24200 and v.edges[sp.first - 1] == true and v.edges[sp.last] == true)
		if i > 1 then assert(sp.first > t1[i - 1].last) end
	end
	eq(t1[#t1].last, tiny_l, "tiny trailing remainder joins prior span")
	all = {}; group(100); group(120000)
	add({ kind = "user", text = "active user" })
	local big_span
	for _, sp in ipairs(packer.candidates(view()).spans) do
		if sp.tier == 1 and sp.tokens > 24000 then big_span = sp end
	end
	eq({ big_span.first, big_span.last }, { 3, 4 }, "lone oversized group is one whole span")
	all = {}
	group_with_meta(8000)
	local fb = add({ kind = "extension", owner = "m", entry_kind = "workflow.feedback", payload = { feedback = "f" } })
	group_with_meta(8000)
	local n1 = 0
	for _, sp in ipairs(packer.candidates(view()).spans) do
		if sp.tier == 1 then n1 = n1 + 1; assert(sp.last < fb or sp.first > fb) end
	end
	eq(n1, 2, "feedback splits T1 runs")
	-- Feedback inside a parallel group leaves no foldable fragment across it.
	all = {}
	add({ kind = "assistant", reply = { text = "", calls = { { id = "a", name = "r", args = "{}" }, { id = "b", name = "r", args = "{}" } } } })
	add({ kind = "tool", outcome = { id = "a", status = "succeeded", content = ("out"):rep(1000) } })
	add({ kind = "extension", owner = "m", entry_kind = "workflow.feedback", payload = { feedback = "mid" } })
	add({ kind = "tool", outcome = { id = "b", status = "succeeded", content = ("out"):rep(1000) } })
	for _, sp in ipairs(packer.candidates(view()).spans) do eq(sp.tier == 1, false) end
	local function blk(id, first, last)
		return { id = id, first = first, last = last, topic = id, summary = ("sum " .. id):rep(400), children = {} }
	end
	local function cv_with(hole)
		local recs, ev = {}, {}
		for pos = 0, 30 do ev[pos] = true end
		for pos = 1, 30 do
			local inb = (pos >= 20 and pos <= 21) or (pos >= 24 and pos <= 25) or (pos >= 28 and pos <= 29)
			if pos == 26 then recs[#recs + 1] = { pos = pos, entry = { kind = "extension", owner = "m", entry_kind = "workflow.feedback", payload = {} } }
			elseif not inb and pos ~= hole then recs[#recs + 1] = { pos = pos, entry = { kind = "user", text = "u" } } end
		end
		return { records = recs, blocks = { blk("b1", 20, 21), blk("b2", 24, 25), blk("b3", 28, 29) }, edges = ev }
	end
	popt.min_range_chars = 0
	local big = new_blocks(mote, popt)
	local t2 = {}
	for _, sp in ipairs(big.candidates(cv_with(nil)).spans) do if sp.tier == 2 then t2[#t2 + 1] = sp end end
	eq(#t2, 1)
	eq({ t2[1].first, t2[1].last }, { 20, 25 })
	for _, sp in ipairs(big.candidates(cv_with(23)).spans) do eq(sp.tier == 2, false) end
]]
)

test("metadata-padded existing block is a harmless no-op", function()
	local s = open({ plugins = "", inside = "mote.infinite-context", files = { ["a.txt"] = ("alpha "):rep(800) } })
	s:expect_call("read", { path = "a.txt" })
	s:turn("first read")
	s:inside('mote.history.record_extension("policy", { policy_version = 1, state = {} })')
	s:expect_call("read", { path = "a.txt" })
	s:turn("second read")
	s:inside('mote.history.record_extension("policy", { policy_version = 1, state = {} })')
	s:turn("later human prompt")
	local ends = s:inside(SETUP .. [[
		local exts = {}
		for _, r in ipairs(mote.history.read(1, mote.history.bound())) do
			if r.entry.kind == "extension" then exts[#exts + 1] = r.pos end
		end
		eq(#exts, 2)
		local r = assert(blocks.compress({ ranges = {
			{ first = exts[1] + 1, last = exts[2] - 1, summary = "Middle read summary facts." },
		} }))
		return { r.blocks[1].first - 1, r.blocks[1].last + 1 }
	]])
	local bound_after_fold = s:inside("return mote.history.bound()")
	s:inside(SETUP .. [[
		local a, b = ...
		local value, why, noop = blocks.compress({ ranges = { { first = a, last = b, summary = "Padding summary." } } })
		eq(value, nil)
		assert(noop == true, "padded no-op flag: " .. tostring(why))
		has(why, "already folded")
	]], ends[1], ends[2])
	eq(s:inside("return mote.history.bound()"), bound_after_fold, "no checkpoint for a no-op")
end)

test("fold costs use persisted clipped visible refs and block_message tags", function()
	local s = open({
		plugins = "",
		inside = "mote.infinite-context",
		files = { ["big.txt"] = ("visible evidence chunk for cost accounting "):rep(1200) },
	})
	s:expect_call("read", { path = "big.txt" })
	s:turn("Read big evidence")
	s:turn("Next human turn")
	local big_pos = s:inside([[ for _, r in ipairs(mote.history.read(1, mote.history.bound())) do
		if r.entry.outcome and #r.entry.outcome.content > 10000 then return r.pos end
	end ]])
	s:inside('mote.history.record_extension("policy", { policy_version = 1, state = { clipped = { ... } } })', big_pos)
	s:inside(SETUP .. [[
		local projection = require("../projection.lua")
		local big_pos = ...
		local v = assert(blocks.view())
		local group_first, group_last = big_pos, big_pos
		while group_first > 1 and v.edges[group_first - 1] ~= true do group_first = group_first - 1 end
		while v.edges[group_last] ~= true do group_last = group_last + 1 end
		local function ref_tokens(clips)
			local _, refs = projection.build(mote, blocks, blocks.view(), nil, clips)
			for _, ref in ipairs(refs) do if ref.pos == big_pos and ref.kind ~= "block" then return ref.tokens end end
		end
		local plain, clipped = ref_tokens({}), ref_tokens({ [big_pos] = true })
		assert(clipped < plain * 0.5, "persisted clip fixture shortens the large record")
		local source = 0
		local _, refs = projection.build(mote, blocks, v, nil, { [big_pos] = true })
		for _, ref in ipairs(refs) do
			if ref.kind ~= "block" and ref.pos >= group_first and ref.pos <= group_last then source = source + ref.tokens end
		end
		local big_summary = ("verbose "):rep(math.floor(source) * 2 + 200)
		local rejected_value, why, noop = blocks.compress({ ranges = {
			{ first = group_first, last = group_last, summary = big_summary },
		} })
		assert(rejected_value == nil and noop ~= true, "non-saving summary against clipped evidence rejected: " .. tostring(why))
		has(why, "net token savings")

		local summary = "Concise facts from the shortened evidence, verified in tests."
		local folded = assert(blocks.compress({ ranges = { { first = group_first, last = group_last, summary = summary } } }))
		local expected_replacement = mote.tokens.estimate_message(projection.block_message(mote, blocks, folded.blocks[1]))
		eq({ folded.folds[1].source, folded.folds[1].summary }, { source, expected_replacement })
		eq(folded.folds[1].saved, source - expected_replacement)
	]], big_pos)
end)

test("new block IDs skip archived child IDs and checkpoint stays valid", function()
	local s = open({ plugins = "", inside = "mote.infinite-context", files = { ["f.txt"] = ("evidence "):rep(900) } })
	for i = 1, 3 do
		s:expect_call("read", { path = "f.txt" })
		s:turn("read " .. i)
	end
	s:turn("after reads")
	local gs = s:inside(SETUP .. [[
		local v = assert(blocks.view())
		local out, first = {}, nil
		for _, r in ipairs(v.records) do
			if r.entry.kind ~= "extension" then
				if not first then first = r.pos end
				if v.edges[r.pos] then
					if r.pos > first then out[#out + 1] = { first = first, last = r.pos } end
					first = nil
				end
			end
		end
		return out
	]])
	assert(#gs >= 3, "three big exchange groups")
	local a = s:inside(
		SETUP
			.. 'return assert(blocks.compress({ ranges = { { first = ..., last = ..., summary = "First group verified facts." } } })).blocks[1]',
		gs[1].first,
		gs[1].last
	)
	local b = s:inside(
		SETUP
			.. 'return assert(blocks.compress({ ranges = { { first = ..., last = ..., summary = "Second group verified facts." } } })).blocks[1]',
		gs[2].first,
		gs[2].last
	)
	local outer = s:inside(SETUP .. [[
		local a, b = ...
		return assert(blocks.compress({ ranges = { { first = a.first, last = b.last, summary = "Parent of both blocks." } } })).blocks[1]
	]], a, b)
	eq(#outer.children, 2)
	local third = s:inside(
		SETUP
			.. 'return assert(blocks.compress({ ranges = { { first = ..., last = ..., summary = "Third group verified facts." } } })).blocks[1]',
		gs[3].first,
		gs[3].last
	)
	eq(third.id, "b4")
	s:inside(SETUP .. [[eq(#blocks.load().blocks, 2)]])
end)

test("minimum original chars ignore rejected ranges", function()
	local s = open({
		plugins = "",
		inside = "mote.infinite-context",
		files = { ["small.txt"] = ("s"):rep(250), ["big.txt"] = ("b"):rep(2000) },
	})
	s:expect_call("read", { path = "small.txt" })
	s:turn("small read")
	s:expect_call("read", { path = "big.txt" })
	s:turn("big read")
	s:turn("after reads")
	s:inside(
		[[ local opts = ...
		local new_blocks = require("../blocks.lua")
		local b = new_blocks(mote, opts)
		local v = assert(b.view())
		local small_g, big_g, first = nil, nil, nil
		for _, r in ipairs(v.records) do
			if r.entry.kind ~= "extension" then
				if not first then first = r.pos end
				if v.edges[r.pos] then
					local c = r.entry.outcome and r.entry.outcome.content or ""
					if #c == 250 then small_g = { first, r.pos } end
					if #c == 2000 then big_g = { first, r.pos } end
					first = nil
				end
			end
		end
		assert(small_g and big_g, "located small and big groups")
		local value, why = b.compress({ ranges = {
			{ first = big_g[1], last = big_g[2], summary = "tiny" },
			{ first = small_g[1], last = small_g[2], summary = "Small summary ok" },
		} })
		eq(value, nil)
		has(why, "ranges too small")
		eq(#b.load().blocks, 0)
	]],
		{ preserve_recent_messages = 0, preserve_recent_tokens = 0, min_range_chars = 350, min_summary_chars = 10 }
	)
end)

test("folds consolidate to depth 3, reject depth 4, and survive restart and fork", function()
	local SUM = {
		"Group one verified trace facts: token expiry confirmed and refresh queued after failed call.",
		"Group two verified trace facts: retry backoff capped at 200ms in worker retry loop.",
		"Group three verified trace facts: refresh request retried with new session token.",
		"Group four verified trace facts: retry queue drained cleanly after token refresh.",
	}
	local T1_SUM = "Second tier alpha consolidated groups."
	local T2_SUM = "Second tier beta consolidated groups."
	local s = open({
		plugins = "{ 'mote.infinite-context', opts = { preserve_recent_messages = 0, preserve_recent_tokens = 0, min_range_chars = 0, min_summary_chars = 0 } }",
		files = { ["trace.txt"] = ("token expired, retry queued\n"):rep(400) },
	})
	for i = 1, 6 do
		s:expect_call("read", { path = "trace.txt" })
		s:turn("read trace " .. i)
	end
	local groups, current = {}, nil
	for pos, line in ipairs(s:records()) do
		if line:find('"Extension":', 1, true) == nil then
			if line:find('"User":', 1, true) then
				if current then groups[#groups + 1] = current end
				current = { first = pos, last = pos }
			elseif current then
				current.last = pos
			end
		end
	end
	if current then groups[#groups + 1] = current end
	assert(#groups >= 6, "six exchange groups")
	local function fold(first, last, summary, id)
		local receipt =
			s:call("infinite_context_compress", { ranges = { { first = first, last = last, summary = summary } } })
		has(receipt, "Compressed blocks: 1 of 1.")
		has(receipt, string.format("%s [%d–%d]", id, first, last))
	end
	for i = 1, 4 do
		fold(groups[i].first, groups[i].last, SUM[i], "b" .. i)
	end
	fold(groups[1].first, groups[2].last, T1_SUM, "b5")
	fold(groups[3].first, groups[4].last, T2_SUM, "b6")
	local d3 = { id = "b7", first = groups[1].first, last = groups[4].last }
	fold(d3.first, d3.last, "Third tier distilled.", d3.id)
	local point = s:through()

	local repeat_fold = { first = d3.first, last = d3.last, summary = "Same block." }
	has(s:call("infinite_context_compress", { ranges = { repeat_fold } }), "Nothing folded:")
	local too_deep = { first = d3.first, last = groups[5].last, summary = "Too deep." }
	local mixed = s:call("infinite_context_compress", {
		ranges = {
			too_deep,
			{ first = groups[6].first, last = groups[6].last, summary = "Independent group facts verified." },
		},
	})
	has(mixed, "Compressed blocks: 1 of 2.")
	has(mixed, "maximum fold depth is 3")
	local t4 = s:call("infinite_context_compress", { ranges = { too_deep } })
	has(t4, "Compression failed:")
	has(t4, "maximum fold depth is 3")

	s:restart()
	local recalled = s:call("infinite_context_recall", { block_id = d3.id })
	has(recalled, T1_SUM)
	has(recalled, T2_SUM)
	s:fork(point)
	has(s:call("infinite_context_recall", { block_id = d3.id }), T1_SUM)
end)
