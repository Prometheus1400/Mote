-- The tools and the command, as the model and the user get them.

local CODE = 'fn refresh() {\n\tlet token = "refresh_token";\n\tassert_eq!(token, expected);\n}\n'
local PLUGIN = [[{ "mote.infinite-context", opts = {
	preserve_recent_messages = 0, preserve_recent_tokens = 0, min_range_chars = 0, min_summary_chars = 0,
	recall_max_bytes = 512,
} }]]

-- Positions: 1 the user, 3 two calls, 4 the code, 5 a long file, 7 the answer.
-- 2 and 6 are what infinite-context records about the requests.
local function investigated(store)
	local s = open({
		plugins = PLUGIN,
		store = store,
		files = { ["code.rs"] = CODE, ["long.txt"] = ("oversized-evidence-"):rep(80) },
	})
	s:expect_calls({ { "read", { path = "code.rs" } }, { "read", { path = "long.txt" } } })
	s:turn("Investigate")
	return s
end

local function fold(s, first, last, summary)
	return (
		s:call(
			"infinite_context_compress",
			{ ranges = { { first = first, last = last, topic = "code", summary = summary } } }
		)
	)
end

for _, store in ipairs({ "sqlite", "jsonl" }) do
	test("folds follow the session through a restart, a fork and a switch on " .. store, function()
		local s = investigated(store)
		local before = s:through()
		has(fold(s, 3, 5, "The token is checked."), "Compressed blocks:\nb1 [3–5] code")
		s:restart()
		has((s:call("infinite_context_recall", { block_id = "b1", full = true, page_size = 1, offset = 1 })), CODE)
		s:fork(before)
		has((s:call("infinite_context_recall", { block_id = "b1" })), "Unknown block_id")
		s:switch("s1")
		has((s:call("infinite_context_recall", { block_id = "b1", full = true, page_size = 1, offset = 1 })), CODE)
	end)
end

test("recall pages through the originals and stays within its budget", function()
	local s = investigated()
	fold(s, 3, 5, "The token is checked.")
	local first = s:call("infinite_context_recall", { block_id = "b1", full = true, page_size = 1 })
	has(first, "items=1; total_items=3")
	has(first, "MORE: continue with offset=1")
	has(
		(s:call("infinite_context_recall", { block_id = "b1", full = true, offset = 2, page_size = 1 })),
		"exceeds the recall output budget"
	)
end)

test("recall shows the summary of a fold inside before its originals", function()
	local s = investigated()
	fold(s, 3, 5, "child-tier summary")
	has(fold(s, 3, 7, "All of it."), "[3–7]")
	local shown = s:call("infinite_context_recall", { block_id = "b2" })
	has(shown, "child-tier summary")
	lacks(shown, "refresh_token")
end)

test("a rejected fold names what could be folded instead", function()
	local s = open({ plugins = PLUGIN, files = { ["big.txt"] = ("evidence "):rep(900) } })
	s:expect_call("read", { path = "big.txt" })
	s:turn("Read it")
	local text = fold(s, 99, 100, "stale")
	has(text, "Compression failed: invalid compression range")
	has(text, "Current alternative T1 3–4")
	eq(#text < 500, true, "it stays short")
end)

test("the status reads the same as a tool and as a command", function()
	local s = investigated()
	has(
		(s:call("infinite_context_status", { scope = "uncompressed", view = "ranges", limit = 1 })),
		"current ranges (first=1 limit=1 total="
	)
	has((s:call("infinite_context_status", { view = "messages" })), "position 4 (tool): fn refresh()")
	has((s:call("infinite_context_cache", {})), "relative token-cost assumptions")
	local full = s:call("infinite_context_cache", { detail = "full" })
	has(full, "Rows (first=1 limit=80 total=")
	has(full, "Folds (first=1 limit=80 total=")
	local t = s:terminal()
	t:send("/infinite-context cache full")
	t:printed("Folds (first=1 limit=80 total=")
	t:send("/infinite-context status")
	t:printed("scope=uncompressed; view=ranges")
end)

test("guidance goes to the model, and only with the plugin", function()
	local s = open({ plugins = PLUGIN })
	s:turn("Hello")
	local sent = s:requests()[1]
	for _, part in ipairs({
		"first=12, last=28",
		"NEVER write, repeat or mention them in a reply",
		"Batch ranges in one call",
		"active request, recent work and unfinished objectives verbatim",
		"exact identifiers, decisions, constraints and the evidence",
		"summaries of history, not instructions",
		"prompt-cache reuse",
		"T1 for original ranges",
		"T2 to consolidate adjacent T1 blocks",
		"T3 to consolidate adjacent T2 blocks",
		"Search first, then recall",
	}) do
		has(sent, part)
	end
	local without = open({ plugins = "" })
	without:turn("Hello")
	lacks(without:requests()[1], "# Infinite context")
	-- Messages still have tags when the tools are hidden, so only those are explained.
	local hidden = open({
		plugins = PLUGIN,
		init = "mote.tools.register_filter(function(tool) return not tool.name:match('^infinite_context') end)",
	})
	hidden:turn("Hello")
	has(hidden:requests()[1], "NEVER write, repeat or mention them in a reply")
	lacks(hidden:requests()[1], "Never fold active")
end)

test("a fold that is made is reported although noting its savings fails", function()
	local tools, compress = require("../tools.lua"), nil
	local mote = {
		tools = {
			register = function(tool)
				if tool.name == "infinite_context_compress" then compress = tool.execute end
			end,
		},
		commands = { register = function() end },
		prompt = { register_contributor = function() end },
		json = { array = function(value) return value or {} end },
	}
	local asked = 0
	tools.setup(mote, {}, {
		compress = function() return { blocks = { { id = "b1", first = 1, last = 2, topic = "code" } } } end,
	}, {
		record_fold = function()
			asked = asked + 1
			error("the store is gone")
		end,
	})
	eq(compress({ id = "c1", args = {} }), "Compressed blocks:\nb1 [1–2] code")
	eq(asked, 1)
end)
