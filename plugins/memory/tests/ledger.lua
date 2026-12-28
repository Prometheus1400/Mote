-- What requests cost, and which fold a cache miss is charged to.

local ledger = require("../ledger.lua")

-- `{ pos, input, cached }` as samples of one route.
local function samples(list, route)
	local out = {}
	for index, one in ipairs(list) do
		out[index] =
			{ pos = one[1], route = one[4] or route or "r", input = one[2], cached = one[3], output = one[5] or 1 }
	end
	return out
end

local function near(got, want)
	if not got or math.abs(got - want) > 1e-9 then error(("want %s, got %s"):format(want, tostring(got)), 2) end
end

local LIMITS = { limits = { window = 200000, reserve = 20000, framing = 500 } }

test("fresh usage beats the estimate, which counts the overhead", function()
	local ctx = { remaining_tokens = 178000, model = LIMITS }
	local meter = ledger.meter(ctx, 98000, { input = 80000 }, 100000, 0, true)
	eq({ meter.estimate, meter.used, meter.source }, { 100000, 80000, "usage" })
end)

test("old usage is corrected by what was folded since", function()
	local meter = ledger.meter(
		{ remaining_tokens = 178000, model = LIMITS },
		98000,
		{ input = 160000 },
		100000,
		40000,
		false
	)
	eq({ meter.used, meter.source }, { 120000, "estimate" })
end)

test("without limits it falls back, and an allowance can be zero", function()
	local meter = ledger.meter({ remaining_tokens = 178000 }, 98000, {}, 100000, 0, false)
	eq({ meter.estimate, meter.fallback }, { 98000, true })
	local full = { remaining_tokens = 0, model = { limits = { window = 200000, reserve = 20000, framing = 0 } } }
	eq(ledger.meter(full, 98000, {}, nil, 0, false).allowance, 0)
end)

test("a miss is new text, repayment of a fold or unknown", function()
	local report = ledger.report(
		samples({ { 1, 10000, 8000, nil, 100 }, { 3, 12000, 6000, nil, 200 }, { 4, 12000, 10800, nil, 300 } }),
		{ { pos = 2, first = 1, last = 2, prefix = 9000, source = 10000, summary = 1000, saved = 9000 } }
	)
	eq({ report.input, report.cached, report.output }, { 34000, 24800, 600 })
	eq({ report.new, report.repay, report.unknown }, { 2000, 1000, 6200 })
	eq(report.rows[2].repay, 1000)
	eq({ report.folds[1].first, report.folds[1].last }, { 1, 2 })
end)

test("duplicates and impossible samples are left out, and the report says it is partial", function()
	local report = ledger.report(
		samples({ { 1, 100, 20, "a" }, { 1, 100, 20, "a" }, { 2, 90, 101, "a" }, { 3, 50, 0, "b" } }),
		{ { pos = 1, source = 10, summary = 20 } }
	)
	eq({ report.partial, report.input }, { true, 150 })
	near(report.hit_pct, 20 / 150 * 100)
	eq(report.folds[1].last, nil, "an unknown end stays unknown")
end)

test("a fold says when it has paid for itself", function()
	local report = ledger.report(
		samples({
			{ 1, 10000, 8000 },
			{ 3, 12000, 6000 },
			{ 4, 12000, 10800 },
			{ 5, 12000, 6000 },
			{ 6, 12000, 6000 },
			{ 7, 12000, 6000 },
		}),
		{
			{ pos = 2, route = "r", prefix = 9000, source = 10000, summary = 1000, saved = 9000 },
			{ pos = 6, route = "r", prefix = 7000, source = 10000, summary = 1000, saved = 9000 },
		}
	)
	near(report.hit_pct, 42800 / 70000 * 100)
	local fold = report.folds[1]
	near(fold.break_even, math.max(0, 0.9 * fold.repay + 4000 - 1000) / 900)
	eq({ fold.paid_back, fold.cadence_ok }, { true, false })
end)

test("of overlapping folds, only the earliest prefix is charged", function()
	local report = ledger.report(samples({ { 1, 10000, 8000 }, { 4, 12000, 6000 }, { 5, 12000, 6000 } }), {
		{ pos = 2, prefix = 7000, source = 10000, summary = 1000 },
		{ pos = 3, prefix = 9000, source = 8000, summary = 1000 },
		{ pos = 6, prefix = nil, source = 5000, summary = 1000 },
	})
	eq({ report.rows[2].fold_pos, report.rows[3].fold_pos }, { 2, 2 })
	eq(report.folds[1].repay > 0, true)
	eq(report.folds[2].repay, 0)
	eq({ report.folds[3].attribution, report.folds[3].break_even }, { "deferred", nil })
end)

local FOLD = { { pos = 2, prefix = 7000, source = 10000, summary = 1000 } }

test("another route owes nothing for a fold", function()
	local report = ledger.report(
		samples({ { 1, 10000, 5000, "a" }, { 3, 12000, 6000, "b" }, { 4, 12000, 6000, "b" }, { 5, 12000, 6000, "b" } }),
		FOLD
	)
	eq({ report.folds[1].repay, report.folds[1].break_even }, { 0, nil })
end)

test("a claim ends with a warm request or after four cold ones", function()
	local warm = ledger.report(samples({ { 1, 10000, 5000 }, { 3, 10000, 9000 }, { 4, 12000, 6000 } }), FOLD)
	eq({ warm.repay, warm.rows[3].fold_pos }, { 1000, nil })
	local cold = ledger.report(
		samples({
			{ 1, 10000, 5000 },
			{ 3, 11000, 5000 },
			{ 4, 12000, 5000 },
			{ 5, 13000, 5000 },
			{ 6, 14000, 5000 },
			{ 7, 15000, 5000 },
		}),
		FOLD
	)
	eq({ cold.rows[5].fold_pos, cold.rows[6].fold_pos }, { 2, nil })
end)

test("the first warm request may repay, and then ends every claim of its route", function()
	local report = ledger.report(samples({ { 1, 10000, 5000 }, { 4, 10000, 9000 }, { 5, 12000, 6000 } }), {
		{ pos = 2, route = "r", prefix = 7000, source = 10000, summary = 1000 },
		{ pos = 3, route = "r", prefix = 8000, source = 9000, summary = 1000 },
	})
	eq({ report.rows[2].repay, report.rows[2].fold_pos, report.rows[3].fold_pos }, { 1000, 2, nil })
	eq(report.folds[2].repay, 0)
end)

test("85 percent cached is warm", function()
	for cached, owner in pairs({ [8499] = 2, [8500] = false }) do
		local report = ledger.report(samples({ { 1, 10000, 5000 }, { 3, 10000, cached }, { 4, 10000, 0 } }), FOLD)
		eq(report.rows[3].fold_pos or false, owner, "cached " .. cached)
	end
end)

test("folding too often is known only once there is a next fold", function()
	local report = ledger.report(
		samples({ { 1, 10000, 5000 }, { 3, 12000, 6000 }, { 4, 12000, 6000 }, { 5, 12000, 6000 }, { 6, 12000, 6000 } }),
		{
			{ pos = 2, route = "r", prefix = 9000, source = 10000, summary = 1000 },
			{ pos = 5, route = "r", prefix = 7000, source = 10000, summary = 1000 },
		}
	)
	eq({ report.folds[1].cadence_ok, report.folds[2].cadence_ok }, { false, nil })
end)

test("the break-even is not rounded before it is compared", function()
	local rows = {
		{ 1, 10000, 8000 },
		{ 3, 12000, 6000 },
		{ 4, 12000, 10800 },
		{ 5, 12000, 6000 },
		{ 6, 12000, 6000 },
		{ 7, 12000, 6000 },
	}
	local first = { pos = 2, route = "r", prefix = 9000, source = 10000, summary = 1000 }
	local function next_at(pos) return { pos = pos, route = "r", prefix = 7000, source = 10000, summary = 1000 } end

	local fold = ledger.report(samples(rows), { first, next_at(6) }).folds[1]
	near(fold.break_even, 13 / 3)
	eq({ fold.paid_back, fold.cadence_ok }, { true, false }, "five requests, but three before the next fold")
	eq(ledger.report(samples(rows), { first, next_at(8) }).folds[1].cadence_ok, true, "five before the next fold")
	rows[6] = nil
	eq(ledger.report(samples(rows), { first }).folds[1].paid_back, false, "four requests")
end)
