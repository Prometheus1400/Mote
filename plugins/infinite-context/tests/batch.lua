-- Positions 3–4, 6–7 and 9–10 are reads. The next turn opens at 13.
local function investigation()
	local s = open({
		plugins = "{ 'mote.infinite-context', opts = { preserve_recent_tokens = 0, preserve_recent_messages = 0 } }",
		files = { ["trace"] = ("token expired, retry queued\n"):rep(240) },
	})
	for _ = 1, 3 do
		s:expect_call("read", { path = "trace" })
	end
	s:turn("Find the retry")
	return s
end

local function range(first, last)
	return { first = first, last = last, summary = "The trace says that the token expired and a retry was queued." }
end

local function fold(s, ranges) return (s:call("infinite_context_compress", { ranges = ranges })) end

test("one checkpoint saves the good ranges, with their savings, and reports each skip", function()
	local s = investigation()
	local short = range(6, 7)
	short.summary = "too short"
	local receipt = fold(s, { range(4, 4), short, range(9, 10), range(13, 13) })
	has(receipt, "Compressed blocks: 2 of 4.")
	has(receipt, "b1 [3–4]")
	has(receipt, "b2 [9–10]")
	has(receipt, "6–7: summary too short")
	has(receipt, "13–13: range contains the active user request")
	assert(tonumber(receipt:match("Estimated savings: (%d+) tokens")) > 3000, receipt)
	local _, checkpoints = table.concat(s:records()):gsub('"kind":"checkpoint"', "")
	eq(checkpoints, 1)
	s:restart()
	local duplicate = fold(s, { range(3, 4) })
	has(duplicate, "Nothing folded:")
	has(duplicate, "already folded")
	lacks(duplicate, "Current alternative")
	local failures
	for _, record in ipairs(s:records()) do
		if record:find('"kind":"policy"', 1, true) then failures = record:match('"failures":(%d+)') end
	end
	eq(tonumber(failures), 0, "a Nothing folded no-op is not a compression failure")
	has(fold(s, { range(6, 7) }), "b3 [6–7]")
end)

test("overlaps after expanding endpoints skip all conflicting ranges, not the rest", function()
	local s = investigation()
	local receipt = fold(s, { range(3, 3), range(4, 7), range(6, 7), range(9, 10) })
	has(receipt, "Compressed blocks: 1 of 4.")
	has(receipt, "b1 [9–10]")
	local _, conflicts = receipt:gsub("ranges overlap", "")
	eq(conflicts, 3)
	has(fold(s, { range(3, 7) }), "b2 [3–7]")
end)

test("a summary larger than the visible evidence does not cancel other folds", function()
	local s = investigation()
	local large = range(3, 4)
	large.summary = ("word "):rep(2000)
	local receipt = fold(s, { large, range(6, 7) })
	has(receipt, "Compressed blocks: 1 of 2.")
	has(receipt, "b1 [6–7]")
	has(receipt, "net token savings")
end)
