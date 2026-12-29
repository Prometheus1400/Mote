-- Reports stay short however long the session is.

local presentation = require("../presentation.lua")

test("every list of the status has pages", function()
	local rows, refs, spans = {}, {}, {}
	for i = 1, 1000 do
		rows[i] = { first = i, last = i, tokens = 1 }
		refs[i] = { pos = i, kind = "tool", tokens = 1, tagged = false }
		spans[i] = { tier = 1, first = i, last = i, tokens = 1 }
	end
	local snapshot = {
		through = 50,
		session_id = "s",
		refs = refs,
		decision = { action = "send", reason = "growth", targets = spans },
	}
	local status = { eligible = rows, refs = refs, candidates = { spans = spans }, records = {}, blocks = {} }
	local text = presentation.status(snapshot, status, { first = 1, limit = 1 })
	eq(#text < 3000, true)
	for _, list in ipairs({
		"current ranges",
		"historical targets",
		"current refs",
		"historical refs",
		"current alternatives",
	}) do
		has(text, "MORE " .. list .. ": continue with first=2 limit=1")
	end
end)

test("so has the cache report", function()
	local rows, folds = {}, {}
	for i = 1, 1000 do
		rows[i] = { pos = i, input = 1, cached = 0, output = 0, new = 0, repay = 0, unknown = 1 }
		folds[i] = { pos = i, first = i, last = i, source = 2, summary = 1, repay = 0, attribution = "unknown" }
	end
	local report = {
		partial = true,
		input = 1000,
		cached = 0,
		output = 0,
		new = 0,
		repay = 0,
		unknown = 1000,
		rows = rows,
		folds = folds,
	}
	local text = presentation.cache(report, "full", 100, 1)
	eq(#text < 1500, true)
	has(text, "pos=100")
	has(text, "MORE cache rows: continue with first=101 limit=1")
	has(text, "MORE cache folds: continue with first=101 limit=1")
end)

test("a long topic is cut, and protected ranges say why", function()
	local text = presentation.status(nil, {
		blocks = {
			{ id = "b1", first = 1, last = 4, topic = ("界"):rep(1000), summary = "summary" },
			{ id = "b2", first = 6, last = 7, topic = "next", summary = "summary" },
		},
		candidates = {
			spans = {},
			protected = {
				{ first = 9, last = 11, tokens = 12, reason = "group" },
				{ first = 12, last = 13, tokens = 5, reason = "recent" },
			},
		},
	}, { scope = "compressed", first = 1, limit = 1 })
	has(text, "reason=group")
	has(text, "MORE protected spans: continue with first=2 limit=1")
	has(text, "MORE current ranges: continue with first=2 limit=1")
	has(text, "...")
	eq(#text < 1500, true)
end)

test("range labels keep source tokens distinct from estimated savings", function()
	local text = presentation.status(nil, {
		eligible = { { first = 2, last = 9, tokens = 420, estimated_savings = 375 } },
	}, { scope = "uncompressed", view = "ranges" })
	has(text, "2–9 tokens≈420 estimated_savings≈375")
	lacks(text, "2–9 tokens≈375")
end)
