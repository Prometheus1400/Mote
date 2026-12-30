-- What the footer says about folding.

local ALL = "preserve_recent_messages = 0, preserve_recent_tokens = 0, min_range_chars = 0, min_summary_chars = 0"
local function plugins(opts) return "'mote.line', { 'mote.infinite-context', opts = { " .. (opts or ALL) .. " } }" end

local function folded(opts, store)
	local s = open({ plugins = plugins(opts), store = store, files = { ["a.txt"] = ("evidence "):rep(600) } })
	s:expect_call("read", { path = "a.txt" })
	s:turn("Read it")
	local t = s:terminal()
	t:hides("folded")
	has(
		(s:call("infinite_context_compress", { ranges = { { first = 1, last = 4, topic = "a", summary = "Read." } } })),
		"Compressed blocks: 1 of 1."
	)
	return s, t
end

for _, store in ipairs({ "sqlite", "jsonl" }) do
	test("the share that is folded is in the footer, and after a restart, on " .. store, function()
		local s, t = folded(ALL, store)
		t:shows("% folded")
		s:restart()
		-- Before any request of the resumed session.
		s:terminal():shows("% folded")
	end)
end

test("the footer item takes other words, and can be left out", function()
	local _, t = folded(ALL .. ", line = { words = { folded = 'held %d%%' } }")
	t:shows("held ")
	t:hides("folded")
	local _, none = folded(ALL .. ", line = false")
	none:hides("folded")
end)

test("a reminder that is not urgent passes by, and the footer keeps it", function()
	local s = open({
		plugins = plugins("preserve_recent_messages = 0, preserve_recent_tokens = 0"),
		files = { ["weather.txt"] = "sunny in Paris" },
	})
	local function measured(text, input, calls)
		s:expect({ text = text, calls = calls, usage = { input_tokens = input } })
	end
	measured("noted", 30000)
	s:run(("evidence "):rep(20000))
	measured("", 72000, { { "read", { path = "weather.txt" } } })
	measured("Sunny.", 73000)
	s:run("What is the weather?")
	has(s:requests()[3], "Infinite context suggestion")
	local posted = s:notices()
	eq({ #posted, posted[1][1], posted[1].kept }, { 1, "info", false })
	s:terminal():shows("fold suggested")
end)

test("shortening is named when it happens, and counted afterwards", function()
	local s = open({
		plugins = plugins(""),
		limits = { window = 12000, reserve = 100, framing = 10 },
		files = { ["evidence.txt"] = ("Large provider trace. "):rep(2000) },
	})
	s:turn("earlier")
	s:expect_call("read", { path = "evidence.txt" })
	s:turn("Read the evidence file")
	local t = s:terminal()
	t:shows("shortened 1 message")
	s:turn("Continue")
	t:shows("1 shortened")
	t:hides("shortened 1 message")
end)

test(
	"what needs attention comes before the share",
	function()
		open({ plugins = "", inside = "mote.infinite-context" }):inside([==[
		local items
		local host = setmetatable({
			extensions = { export = function(_, fn) items = fn end, providers = function() return {} end },
			on = function() end,
			ui = { after = function() end },
		}, { __index = mote })
		local now
		require("./footer.lua")(host, {}, { peek = function() return now end })
		local function shown()
			local out = {}
			for _, item in ipairs(items()) do out[#out + 1] = item.text .. " [" .. item.token .. "]" end
			return out
		end
		eq(shown(), {})
		now = { folds = 2, coverage = 0.649, cut_messages = 3, cut_now = 2, reminder = "paused" }
		eq(shown(), { "fold reminders paused [warning]", "shortened 2 messages [warning]", "≈64% folded [text.muted]" })
		now = { folds = 0, coverage = 0, cut_messages = 0 }
		eq(shown(), {})
	]==])
	end
)
