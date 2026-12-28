-- Searching the originals of folds reads a bounded part of the session and says
-- where to go on.

local search = require("../search.lua")

-- `mote` with `count` tool results, of which `at` contain the word.
local function session(count, at, text)
	local reads = 0
	local function read(first, last)
		local out = {}
		for pos = first, last do
			reads = reads + 1
			local content = at[pos] and "the needle" or text or "hay"
			out[#out + 1] = { pos = pos, entry = { kind = "tool", outcome = { content = content } } }
		end
		return out
	end
	return { history = { read = read } }, function() return reads end
end

local function fold(last) return { { id = "b1", first = 1, last = last, topic = "topic", summary = "summary" } } end

test("search matches the answer but not provider thinking", function()
	local mote = {
		history = {
			read = function()
				return {
					{
						pos = 1,
						entry = {
							kind = "assistant",
							reply = {
								text = "found in the answer",
								thinking = "reasoning-only needle",
								calls = {},
							},
						},
					},
				}
			end,
		},
	}
	has(search.run(mote, "needle", 5, fold(1)), "No matches.")
	has(search.run(mote, "answer", 5, fold(1)), "position 1, block b1")
end)

test("a search reads 2,000 records at most and continues where it stopped", function()
	local mote, reads = session(2500, { [2400] = true })
	local text = search.run(mote, "needle", 5, fold(2500))
	has(text, "No matches.")
	has(text, "INCOMPLETE: search cap reached; continue with first=2001")
	eq(reads(), 2000)
	text = search.run(mote, "needle", 5, fold(2500), 2001)
	has(text, "position 2400, block b1")
	lacks(text, "INCOMPLETE")
end)

test("a search reads a megabyte at most", function()
	local mote = session(10, { [5] = true }, ("x"):rep(400000))
	local text = search.run(mote, "needle", 5, fold(10))
	has(text, "continue with first=3")
	has(search.run(mote, "needle", 5, fold(10), 4), "position 5, block b1")
end)

test("a record that is too long is searched in part and named", function()
	local mote = session(3, { [2] = true }, ("x"):rep(1000001))
	local text = search.run(mote, "needle", 5, fold(3))
	has(text, "continue with first=2")
	has(text, "OVERSIZED: position 1 was only partially searched")
end)

test("a search ends at the number of results asked for", function()
	local mote = session(3, { true, true, true })
	local text = search.run(mote, "NEEDLE", 2, fold(3))
	has(text, "position 2, block b1")
	lacks(text, "position 3")
	has(text, "RESULT LIMIT reached")
end)
