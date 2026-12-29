-- The manager in a session: what it asks, shortens and keeps.

local DEFAULT = "'mote.infinite-context'"
local ALL =
	"{ 'mote.infinite-context', opts = { preserve_recent_messages = 0, preserve_recent_tokens = 0, min_range_chars = 0, min_summary_chars = 0 } }"
-- A model that holds little.
local SMALL = { window = 12000, reserve = 100, framing = 10 }

local function count(text, part)
	local found, from = 0, 1
	while true do
		local at = text:find(part, from, true)
		if not at then return found end
		found, from = found + 1, at + #part
	end
end

local function last(s) return s:requests()[#s:requests()] end

test("compacting by hand asks the model for a summary", function()
	local s = open({
		plugins = ALL,
		limits = SMALL,
		files = {
			["evidence.txt"] = "Finding: auth session requires refresh_token. "
				.. ("trace evidence for compaction. "):rep(75),
		},
	})
	for index = 1, 8 do
		s:expect_call("read", { path = "evidence.txt" })
		s:turn("Investigate trace " .. index)
	end
	s:command("infinite-context")
	local asked = #s:requests()
	s:expect_reply("Manual compact summary")
	s:compact()
	assert(#s:requests() > asked, "no request for the summary")
	has(last(s), "Summarize")
end)

test("evidence too large for the window is shortened without a model call, and stays so", function()
	local evidence = "refresh_token failure evidence. " .. ("Large provider trace. "):rep(2000) .. "end of trace"
	local s = open({ plugins = DEFAULT, limits = SMALL, files = { ["evidence.txt"] = evidence } })
	s:turn("earlier")
	s:expect_call("read", { path = "evidence.txt" })
	s:turn("Read the evidence file")
	local posted = s:notices()
	eq(#posted, 1)
	eq({ posted[1][1], posted[1].kept }, { "warning", true })
	assert(posted[1][2]:find("Context is nearly full. Shortened 1 large message", 1, true) == 1, posted[1][2])
	s:turn("Continue")
	eq(#s:notices(), 0, "said once")
	eq(#s:requests(), 4, "shortening makes no extra model call")
	local shown = s:results(3)[1]
	assert(shown:find("refresh_token failure evidence.", 1, true), shown)
	has(shown, "[truncated for context space")
	eq(shown:sub(-#"end of trace"), "end of trace")
	assert(#shown < 5000, #shown)
	eq(s:results(4)[1], shown, "later requests repeat the same shortened bytes")
	has(table.concat(s:records()), evidence)
end)

test("a request the provider found too long is made smaller and tried once more", function()
	local evidence = ("Large provider trace. "):rep(900)
	local s = open({ plugins = DEFAULT, limits = SMALL, files = { ["evidence.txt"] = evidence } })
	-- The estimate fits the window, but the provider disagrees.
	s:expect({ calls = { { "read", { path = "evidence.txt" } } } })
	s:expect_failure({ overflow = true })
	s:expect_reply("recovered")
	s:run("Read the evidence file")
	eq(#s:requests(), 3)
	eq(s:results(2)[1]:find("[truncated", 1, true), nil)
	has(s:results(2)[1], evidence)
	has(s:results(3)[1], "[truncated for context space")
	local posted = s:notices()
	eq(#posted, 1)
	assert(posted[1][2]:find("The provider said the context was too long.", 1, true) == 1, posted[1][2])
end)

test("a conversation with nothing to shorten keeps the provider's error", function()
	local s = open({ plugins = DEFAULT, limits = SMALL })
	s:expect_failure({ overflow = true })
	local ok, problem = pcall(s.run, s, "hello")
	eq(ok, false)
	has(tostring(problem), "ContextOverflow")
	eq({ #s:requests(), #s:notices() }, { 1, 0 })
end)

test("tags that the model copies reach neither the screen nor the history", function()
	local s = open({ plugins = DEFAULT })
	local t = s:terminal()
	local reply = '<mem tokens="18" type="assistant">2</mem>\nNo worries. a < b, <b>bold</b>.'
	local previews = {}
	for length = 3, #reply, 3 do
		previews[#previews + 1] = reply:sub(1, length)
	end
	previews[#previews + 1] = reply
	local gate = s:expect({ text = reply, previews = previews, hold = true })
	t:send("thanks")
	t:shows("No worries. a < b, <b>bold</b>.", "<mem")
	gate:release()
	t:printed("No worries.")
	-- The reply is printed before its turn ends, and until then "again" would
	-- be a correction of that turn.
	s:settled_after(1)
	t:handled()
	s:expect_reply("ok")
	t:send("again")
	t:printed("ok")
	for _, write in ipairs(t:writes()) do
		lacks(table.concat(write.rows, "\n"), "<mem")
	end
	eq(count(last(s), 'type=\\"assistant\\">3</mem>\\nNo worries.'), 1, "the next request tags the clean reply once")
	local records = table.concat(s:records(), "\n")
	has(records, "No worries.")
	lacks(records, "<mem ")
end)

test("compacting summarizes earlier folds, and old fold calls are cut", function()
	local s = open({
		plugins = ALL,
		limits = SMALL,
		files = { ["evidence.txt"] = ("trace evidence for compaction. "):rep(150) },
	})
	-- A reply that is only a call has no tag of its own.
	local function read(text)
		s:expect({ calls = { { "read", { path = "evidence.txt" } } } })
		s:turn(text)
	end
	local summary = "BLOCK FACT: port 4177. " .. ("detail "):rep(60) .. "THE END"
	read("one")
	-- Position 4 is the tool result. Its untagged call is folded with it.
	s:expect({
		calls = {
			{
				"infinite_context_compress",
				{ ranges = { { first = 4, last = 4, topic = "ports", summary = summary } } },
			},
		},
	})
	s:turn("fold it")
	local folded = last(s)
	for _, result in ipairs(s:results(#s:requests())) do
		lacks(result, "trace evidence")
	end
	has(folded, 'type=\\"block\\" range=\\"3-4\\"')
	eq(count(folded, "BLOCK FACT"), 2, "the block and its call")
	eq(count(folded, "THE END"), 1, "the call is cut")
	read("two")
	read("three")
	read("four")

	s:expect_reply("Compacted: port 4177 and later reads.")
	eq(s:compact(), true)
	has(last(s), "Summarize")
	has(last(s), "BLOCK FACT: port 4177")
	lacks(last(s), "<mem ")
	s:turn("five")
	has(last(s), "Compacted: port 4177")
	lacks(last(s), "BLOCK FACT")
end)

test("a shell run is conversation to the manager, unless it was kept out", function()
	local s = open({ plugins = DEFAULT })
	s:shell("!printf %s-%s kept here")
	s:shell("!!printf %s-%s hid den")
	s:turn("read that")
	local sent = table.concat(s:requests())
	has(sent, "infinite_context_search")
	has(sent, "kept-here")
	lacks(sent, "hid")
end)

-- The suggestion comes with the request that follows the result of a call, once
-- the context is large enough.
test("a suggestion is the last message of its request, and is not saved", function()
	local s = open({
		plugins = "{ 'mote.infinite-context', opts = { preserve_recent_messages = 0, preserve_recent_tokens = 0 } }",
		files = { ["weather.txt"] = "sunny in Paris" },
	})
	local function measured(text, input, calls)
		s:expect({ text = text, calls = calls, usage = { input_tokens = input } })
	end
	measured("noted", 30000)
	s:run(("evidence "):rep(20000))
	measured("", 80000, { { "read", { path = "weather.txt" } } })
	measured("Sunny.", 81000)
	s:run("What is the weather?")
	local requests = s:requests()
	eq(count(requests[3], "Infinite context suggestion"), 1)
	local result = requests[3]:find("sunny in Paris", 1, true)
	local suggestion = requests[3]:find('User("Infinite context suggestion', 1, true)
	assert(result and suggestion and suggestion > result, "the suggestion follows the result")
	-- The system prompt, which the provider caches, does not change.
	local function guidance(request) return request:match("input: %[.-%), %a+%(") end
	eq(guidance(requests[3]), guidance(requests[1]))
	has(guidance(requests[3]), "Fold consumed work, not live work")
	local nudge
	for _, text in ipairs(s:asked()[3]) do
		if text:find("^Infinite context suggestion") then nudge = text end
	end
	assert(nudge and #nudge < 2000)
	has(nudge, "Urgent context pressure")
	has(nudge, "infinite_context_compress")
	assert(select(2, nudge:lower():gsub("batch", "")) == 1)
	lacks(table.concat(s:records()), "request-only, not saved")
end)

test("small tool groups across policy writes accumulate into a fold nudge", function()
	local plugin =
		"{ 'mote.infinite-context', opts = { preserve_recent_messages = 2, preserve_recent_tokens = 800, min_range_chars = 4000, min_summary_chars = 40 } }"
	local files, limits = {}, { window = 16000, reserve = 100, framing = 10 }
	for i = 1, 14 do
		files[string.format("s%02d.txt", i)] = ("rotation port 4177 evidence detail. "):rep(62)
	end
	local s = open({ plugins = plugin, inside = "inside.infinite-context", limits = limits, files = files })
	for i = 1, 14 do
		local path = string.format("s%02d.txt", i)
		s:expect({ text = "", calls = { { "read", { path = path } } }, usage = { input_tokens = 11000 + i * 160 } })
	end
	s:expect_reply("all small reads done")
	s:run("read the small files")
	local requests, nudge = s:requests(), nil
	for i, text in ipairs(requests) do
		if not nudge and text:find("Infinite context suggestion", 1, true) then nudge = i end
	end
	assert(nudge, "small completed groups across policy records produced a fold reminder")
	lacks(table.concat(s:records(), "\n"), "Infinite context suggestion")
	local nudge_text
	for _, text in ipairs(s:asked()[nudge] or {}) do
		if text:find("^Infinite context suggestion") then nudge_text = text end
	end
	local nf, nl = (nudge_text or ""):match("%- (%d+)–(%d+) %(")
	assert(nf and nl, "nudge lists a compact numeric range")
	has(nudge_text, "tool results")
	s:inside(
		[[
		local first, last = ...
		local found
		for _, r in ipairs(mote.history.read(first, last)) do
			if r.pos > first and r.pos < last and r.entry.kind == "extension" and r.entry.entry_kind == "policy" then found = true end
		end
		assert(found, "suggested range bridges persisted policy entries")
	]],
		tonumber(nf),
		tonumber(nl)
	)
	local ranges = {
		{
			first = tonumber(nf),
			last = tonumber(nl),
			topic = "small tool evidence",
			summary = "Facts from small read outputs: markers and rotation port details preserved.",
		},
	}
	local receipt = s:call("infinite_context_compress", { ranges = ranges })
	has(receipt, "Compressed blocks: 1 of 1.")
	lacks(receipt, "Skipped:")
	s:expect_reply("after fold")
	s:run("continue after fold")
	has(s:requests()[#s:requests()], "small tool evidence")
end)
