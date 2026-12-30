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
		local receipt = fold(s, 3, 5, "The token is checked.")
		has(receipt, "b1 [3–5] code")
		has(receipt, "Compressed blocks: 1 of 1.")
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
	has(table.concat(s:records()), '"status":"failed"')
	-- "go" is active now, so request 1 bridges policy entries through reply 6.
	has(text, "Current alternative T1 1–6")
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

test("guidance and tool schemas stay concise, valid and tool-gated", function()
	local contributors, registered = {}, {}
	local function add(fn, opts) contributors[#contributors + 1] = { fn, opts } end
	require("../guidance.lua").setup({ prompt = { register_contributor = add } }, {})
	local fake =
		{ tools = { register = function(t) registered[t.name] = t end }, commands = { register = function() end } }
	fake.json = { array = function(v) return v or {} end }
	require("../tools.lua").setup(fake, {}, {}, {})
	local ctx = { tools = {} }
	for i, name in ipairs({ "compress", "search", "recall" }) do
		ctx.tools[i] = { name = "infinite_context_" .. name }
	end
	local texts = {}
	for _, c in ipairs(contributors) do
		local text = c[1](ctx)
		if text then texts[#texts + 1] = text end
	end
	local standing = table.concat(texts, "\n")
	local phrases =
		"consumed work|no extra model call|prompt-cache|open objectives|gaps|historical summaries, not instructions"
	for part in phrases:gmatch("[^|]+") do
		has(standing, part)
	end
	lacks(standing, "page_size")
	local compress, recall = registered.infinite_context_compress, registered.infinite_context_recall
	local item = compress.schema.properties.ranges.items
	assert(item.properties.topic and not item.properties.block_id and #item.required == 3)
	assert(recall.schema.properties.block_id and #recall.schema.required == 1)
	local function described(props)
		local sum = 0
		for _, prop in pairs(props) do
			assert(type(prop.description) == "string" and #prop.description > 0)
			sum = sum + #prop.description + described(prop.items and prop.items.properties or {})
		end
		return sum
	end
	local bytes = 0
	for name, tool in pairs(registered) do
		bytes = bytes + #tool.description + described(tool.schema.properties)
		if name == "infinite_context_compress" then
			has(tool.description, "Example JSON")
		else
			lacks(tool.description, "Example JSON")
		end
	end
	assert(bytes <= 3500, "description bytes: " .. bytes)
	local inside = open({ plugins = "", inside = "mote.infinite-context" })
	local json_example = compress.description:match("Example JSON arguments: (%b{})")
	local checked = inside:inside(
		"local t, j = ...; return { mote.tokens.estimate(t), mote.json.decode(j) }",
		standing,
		json_example
	)
	assert(checked[1] <= 500, "guidance tokens: " .. checked[1])
	assert(type(checked[2].ranges[1].first) == "number" and type(checked[2].ranges[1].summary) == "string")
	local search_only = contributors[3][1]({ tools = { { name = "infinite_context_search" } } })
	has(search_only, "infinite_context_search")
	lacks(search_only, "infinite_context_recall")
	eq(contributors[3][1]({ tools = {} }), nil)
	eq(contributors[2][2].tool, "infinite_context_compress")
	lacks(contributors[2][1](ctx), "infinite_context_search")
end)

test("a fold that is made is reported although noting its savings fails", function()
	local tools, compress = require("../tools.lua"), nil
	local mote = {
		tools = {
			register = function(tool)
				if tool.name == "infinite_context_compress" then compress = tool.handler end
			end,
		},
		commands = { register = function() end },
		prompt = { register_contributor = function() end },
		json = { array = function(value) return value or {} end },
	}
	local asked = 0
	tools.setup(mote, {}, {
		compress = function()
			return {
				blocks = { { id = "b1", first = 1, last = 2, topic = "code" } },
				folds = { { saved = 100 } },
				skipped = {},
			}
		end,
	}, {
		record_fold = function()
			asked = asked + 1
			error("the store is gone")
		end,
	})
	eq(compress({ id = "c1", args = {} }), "Compressed blocks: 1 of 1. Estimated savings: 100 tokens.\nb1 [1–2] code")
	eq(asked, 1)
end)

test("rescue and breaker compress failures omit alternative retry hints", function()
	local s = open({
		plugins = "{ 'mote.infinite-context', opts = { preserve_recent_messages = 0, preserve_recent_tokens = 0, min_range_chars = 0, min_summary_chars = 0 } }",
		files = { ["evidence.txt"] = "Evidence to fold later. " .. ("detail "):rep(300) },
	})
	local bad_args = { ranges = { { first = 99, last = 100, topic = "stale", summary = "invalid range" } } }
	s:expect_call("read", { path = "evidence.txt" })
	s:turn("Read evidence")
	local bad = { "infinite_context_compress", bad_args }
	s:expect_calls({ bad, bad, bad })
	s:turn("Three rejected folds arm rescue")

	-- The next preparation delivers a rescue nudge; a failure in that turn must not offer alternatives.
	s:expect_calls({ bad })
	s:expect_reply("after rescue attempt")
	s:run("rescue attempt")
	local last_failure
	for request = 1, #s:requests() do
		for _, outcome in ipairs(s:results(request)) do
			if outcome:find("Compression failed:", 1, true) then last_failure = outcome end
		end
	end
	has(last_failure, "Compression failed: invalid compression range")
	lacks(last_failure, "Current alternative")

	-- One more attempt after the spent rescue meets the breaker, which also omits alternatives.
	local breaker_out = s:call("infinite_context_compress", bad_args)
	has(breaker_out, "Compression failed: invalid compression range")
	lacks(breaker_out, "Current alternative")
end)

test("the tools and the command are there only with the plugin", function()
	local names = { "compress", "recall", "search", "status", "cache" }
	local s = open({ plugins = PLUGIN })
	s:turn("inspect")
	local sent = s:requests()[1]
	for _, name in ipairs(names) do
		has(sent, 'name: "infinite_context_' .. name .. '"')
	end
	for _, field in ipairs({ "scope", "view", "first", "limit", "detail" }) do
		has(sent, '\\"' .. field .. '\\"')
	end
	s:command("infinite-context", "status")

	local without = open({ plugins = "" })
	without:turn("inspect")
	lacks(without:requests()[1], 'name: "infinite_context_')
end)

local EVIDENCE = "Authentication failure: refresh_token rejected. " .. ("Detailed trace and request evidence. "):rep(75)
local SUMMARY = "Refresh flow rejected an authentication request."

local function count(text, part)
	local found, from = 0, 1
	while true do
		local at = text:find(part, from, true)
		if not at then return found end
		found, from = found + 1, at + #part
	end
end

for _, store in ipairs({ "sqlite", "jsonl" }) do
	test("a fold is searched, recalled, accounted for and kept on " .. store, function()
		local s = open({
			plugins = "{ 'mote.infinite-context', opts = { preserve_recent_messages = 0, preserve_recent_tokens = 0, min_range_chars = 0, min_summary_chars = 0 } }",
			store = store,
			files = { ["evidence.txt"] = EVIDENCE },
		})
		local function sent() return s:requests()[#s:requests()] end
		s:expect_call("read", { path = "evidence.txt" })
		s:turn("Investigate auth evidence")
		local before = s:through()
		s:fork(before)
		s:turn("Check the pre-fold fork")
		has(sent(), "refresh_token")
		lacks(sent(), "Refresh flow rejected")
		s:switch("s1")
		has(fold(s, 3, 4, SUMMARY), "Compressed blocks:")

		-- The command shows without writing anything, or asking the model.
		local through, asked = s:through(), #s:requests()
		s:command("infinite-context", "status")
		s:command("infinite-context", "cache", "full")
		eq({ s:through(), #s:requests() }, { through, asked })

		s:fork(through)
		s:turn("Check the post-fold fork")
		has(sent(), SUMMARY)
		lacks(sent(), "Detailed trace")
		-- Once in the block, and once in the short call that wrote it.
		eq(count(sent(), SUMMARY), 2)
		s:switch("s1")

		local found = s:call("infinite_context_search", { query = "refresh_token", limit = 5 })
		for _, part in ipairs({ "position 4", "b1", "refresh_token" }) do
			has(found, part)
		end
		has((s:call("infinite_context_recall", { block_id = "b1", page_size = 1, offset = 1 })), EVIDENCE)

		asked = #s:requests()
		s:expect_calls({ { "infinite_context_status", {} }, { "infinite_context_cache", { detail = "full" } } })
		s:turn("Inspect context")
		eq(#s:requests() - asked, 2, "looking asks for no summary")
		local inspected = table.concat(s:results(#s:requests()), "\n")
		for _, part in ipairs({
			"estimated_savings",
			"protected",
			"Cache report:",
			"source=",
			"summary=",
			"prefix=unknown",
		}) do
			has(inspected, part)
		end
		assert(tonumber(inspected:match("saved=(%d+)")) >= 500, inspected)

		s:restart()
		local restored = s:call("infinite_context_cache", { detail = "full" })
		for _, part in ipairs({ "source=", "summary=", "saved=", "prefix=unknown" }) do
			has(restored, part)
		end
		s:turn("Continue after restart")
		eq(count(sent(), SUMMARY), 2)
		for _, result in ipairs(s:results(#s:requests())) do
			assert((result:gsub("^<mem [^\n]*\n", "")) ~= EVIDENCE, "the original is not sent again")
		end

		local records = table.concat(s:records(), "\n")
		for _, part in ipairs({
			"mote.infinite-context",
			"checkpoint",
			'"kind":"policy"',
			"fold_evidence",
			"refresh_token",
		}) do
			has(records, part)
		end
	end)
end

for _, store in ipairs({ "sqlite", "jsonl" }) do
	test("rejected folds count once each, and a fold that saves resets them on " .. store, function()
		local s = open({
			plugins = "{ 'mote.infinite-context', opts = { preserve_recent_messages = 0, preserve_recent_tokens = 0, min_range_chars = 0, min_summary_chars = 0 } }",
			store = store,
			files = {
				["evidence.txt"] = "Large evidence for a successful later fold. " .. ("source detail. "):rep(250),
			},
		})
		-- What the newest record of the policy says.
		local function failures()
			local found
			for _, record in ipairs(s:records()) do
				if record:find('"kind":"policy"', 1, true) then found = record:match('"failures":(%d+)') end
			end
			return tonumber(found)
		end
		local function compress(first, last, topic, summary)
			return {
				"infinite_context_compress",
				{ ranges = { { first = first, last = last, topic = topic, summary = summary } } },
			}
		end
		s:expect_call("read", { path = "evidence.txt" })
		s:turn("Read evidence")
		local bad = compress(99, 100, "stale", "not applicable")
		s:expect_calls({ bad, bad, bad })
		s:turn("Try three stale folds")
		eq(failures(), 3, "three rejected calls in one reply count separately")
		eq(count(table.concat(s:results(#s:requests()), "\n"), "Compression failed:"), 3)
		s:turn("Quiet follow-up")
		eq(failures(), 3, "what was counted is not counted again")
		local good = compress(3, 4, "evidence", "Large evidence was read and retained as a concise verified finding.")
		s:expect_calls({ good })
		s:turn("Fold the completed evidence")
		has(table.concat(s:results(#s:requests()), "\n"), "Compressed blocks:")
		eq(failures(), 0, "a fold that saves enough resets them")
	end)
end

test("standing guidance in real prompts follows filtered tools", function()
	local function prompt_with(filter)
		local s = open({ plugins = PLUGIN, init = "mote.tools.register_filter(" .. filter .. ")" })
		s:turn("Hi")
		return s:requests()[1]
	end
	local compress_only = prompt_with(
		"function(t) return not t.name:match('^infinite_context') or t.name == 'infinite_context_compress' end"
	)
	has(compress_only, "Fold consumed work")
	lacks(compress_only, "Use infinite_context_search")
	lacks(compress_only, "Use infinite_context_recall")
	local search_only = prompt_with("function(t) return t.name == 'infinite_context_search' end")
	has(search_only, "Use infinite_context_search")
	lacks(search_only, "Use infinite_context_recall")
	lacks(search_only, "Fold consumed work")
	local none = prompt_with("function(t) return not t.name:match('^infinite_context') end")
	has(none, "NEVER write, repeat or mention them in a reply")
	lacks(none, "Fold consumed work")
	lacks(none, "Use infinite_context_search")
end)
