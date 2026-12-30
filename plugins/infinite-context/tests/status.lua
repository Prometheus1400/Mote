-- What folding has done, as other plugins read it.

local PLUGIN = [[{ "mote.infinite-context", opts = {
	preserve_recent_messages = 0, preserve_recent_tokens = 0, min_range_chars = 0, min_summary_chars = 0,
} }]]

-- `status` returns the figures, and so does /figures, which starts no turn.
-- `sum` is what the messages at some positions take, and `changes` how often the
-- event was sent.
local READER = [[{ name = "me.read", setup = function()
	local changes, heard = 0, nil
	mote.on("infinite-context.changed", function() changes = changes + 1 end)
	local function figures() return mote.json.encode(mote.extensions.get("mote.infinite-context", "status")()) end
	mote.tools.register({ name = "status", description = "x", handler = figures })
	mote.commands.register("figures", function() mote.ui.notify(figures()) end)
	-- A listener for the end of a turn cannot read history.
	mote.on("turn_ended", function() heard = figures() end)
	mote.commands.register("heard", function() mote.ui.notify(heard or "nothing") end)
	mote.tools.register({ name = "changes", description = "x", handler = function() return tostring(changes) end })
	mote.tools.register({ name = "sum", description = "x", handler = function(call)
		local total = 0
		for _, record in ipairs(mote.history.read(call.args.first, call.args.last)) do
			if record.entry.kind ~= "extension" then
				total = total + mote.tokens.estimate_message({ kind = "conversation", entry = record.entry })
			end
		end
		return tostring(total)
	end })
end },]]

-- Positions: 1 the user, 3 two calls, 4 and 5 their results, 7 the answer.
local function investigated(store)
	local s = open({
		plugins = PLUGIN,
		entries = READER,
		store = store,
		files = { ["a.txt"] = ("first evidence "):rep(200), ["b.txt"] = ("second evidence "):rep(100) },
	})
	s:expect_calls({ { "read", { path = "a.txt" } }, { "read", { path = "b.txt" } } })
	s:turn("Investigate")
	return s
end

-- A field of the figures; nil when it is absent.
local function figures(s)
	local text = s:call("status", {})
	return function(name) return tonumber(text:match('"' .. name .. '":([%d%.]+)')) end, text
end

-- A result starts with the tag that infinite-context gives it.
local function number(s, tool, args) return tonumber((s:call(tool, args):match("%d+%s*$"))) end

local function sum(s, first, last) return number(s, "sum", { first = first, last = last }) end

local function fold(s, first, last, summary)
	local receipt = s:call(
		"infinite_context_compress",
		{ ranges = { { first = first, last = last, topic = "code", summary = summary } } }
	)
	has(receipt, "Compressed blocks: 1 of 1.")
end

test("without a fold there is nothing folded and no reduction", function()
	local s = investigated()
	local field = figures(s)
	eq({ field("folds"), field("original_tokens"), field("coverage"), field("reduction") }, { 0, 0, 0, nil })
	assert(field("unfolded_tokens") > 1000)
end)

test("a callback that cannot read history gets the kept figures", function()
	local s = investigated()
	s:command("heard")
	has(s:notices()[1][2], '"folds":0')
end)

test("a fold counts its originals, and a fold around it counts them once", function()
	local s = investigated()
	local changes = number(s, "changes", {})
	fold(s, 3, 5, "The evidence was read.")
	assert(number(s, "changes", {}) > changes, "the event was sent")
	local field = figures(s)
	local original = field("original_tokens")
	eq({ field("folds"), original }, { 1, sum(s, 3, 5) })
	assert(field("summary_tokens") < original)
	local unfolded = field("unfolded_tokens")
	local share = original / (original + unfolded)
	assert(math.abs(field("coverage") - share) < 1e-9)
	assert(math.abs(field("reduction") - (1 - field("summary_tokens") / original)) < 1e-9)

	fold(s, 3, 7, "All of it.")
	field = figures(s)
	eq({ field("folds"), field("original_tokens") }, { 1, sum(s, 3, 7) })
end)

test("the window and the provider's cache are of the requests so far", function()
	local s = open({ plugins = PLUGIN, entries = READER, limits = { window = 100000, reserve = 100, framing = 10 } })
	s:expect({ text = "one", usage = { input_tokens = 20000, cached_tokens = 0, output_tokens = 10 } })
	s:run("first")
	s:expect({ text = "two", usage = { input_tokens = 30000, cached_tokens = 15000, output_tokens = 10 } })
	s:run("second")
	local field = figures(s)
	eq({ field("window_tokens"), field("cache_hit_rate") }, { 100000, 0.3 })
	assert(field("used_tokens") >= 30000 and field("used_tokens") < 31000, field("used_tokens"))
end)

for _, store in ipairs({ "sqlite", "jsonl" }) do
	test("the figures are the same after a restart and follow a fork on " .. store, function()
		local s = investigated(store)
		local before = s:through()
		fold(s, 3, 5, "The evidence was read.")
		local original = figures(s)("original_tokens")
		s:restart()
		eq(figures(s)("original_tokens"), original)
		s:fork(before)
		eq(figures(s)("original_tokens"), 0)
	end)
end

test("after /compact the originals are everything it covers", function()
	local s = investigated()
	s:turn("And then?")
	s:turn("And more?")
	s:expect_reply("Compacted: evidence was read.")
	s:command("figures")
	has(s:notices()[1][2], '"folds":0')
	eq(s:compact(), true)
	-- The compaction is seen at once, without another request.
	s:command("figures")
	has(s:notices()[1][2], '"folds":1')
	local field = figures(s)
	eq(field("folds"), 1)
	local through
	for _, record in ipairs(s:records()) do
		through = through or record:match('"covered_through":(%d+)')
	end
	assert(through, "the summary record names what it covers")
	eq(field("original_tokens"), sum(s, 1, tonumber(through)))
end)

test("shortened messages are counted apart from folds", function()
	local s = open({
		plugins = "'mote.infinite-context'",
		entries = READER,
		limits = { window = 12000, reserve = 100, framing = 10 },
		files = { ["evidence.txt"] = ("Large provider trace. "):rep(2000) },
	})
	s:turn("earlier")
	s:expect_call("read", { path = "evidence.txt" })
	s:turn("Read the evidence file")
	s:notices()
	-- As of the request that shortened it, not only from the next one.
	s:command("figures")
	has(s:notices()[1][2], '"cut_messages":1')
	local field = figures(s)
	eq({ field("folds"), field("cut_messages") }, { 0, 1 })
end)
