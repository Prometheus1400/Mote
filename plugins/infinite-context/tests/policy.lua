-- When the manager suggests a fold, holds back or recovers. The numbers in the
-- names are those of the acceptance vectors the policy was written against.

local policy = require("../policy.lua")

local function span(tier, first, tokens)
	return { tier = tier, first = first, last = first + 9, tokens = tokens, chars = 5000, ids = {} }
end
local function facts(used, p1, p2, p3, extra)
	extra = extra or {}
	local spans, pos = {}, 1
	for tier, mass in ipairs({ p1 or 0, p2 or 0, p3 or 0 }) do
		if mass > 0 then
			spans[#spans + 1] = span(tier, pos, mass)
			pos = pos + 10
		end
	end
	return {
		session_id = "s",
		step = extra.step or 1,
		through = 10,
		turn = 10,
		route = "r",
		now_ms = extra.now_ms or 1000000,
		meter = {
			used = used,
			estimate = used,
			source = extra.source or "usage",
			window = extra.window or 200000,
			judging = extra.judging or 180000,
			allowance = extra.allowance or 178000,
			fallback = false,
		},
		candidates = {
			spans = spans,
			protected = extra.protected or {},
			pending = { p1 or 0, p2 or 0, p3 or 0 },
			counts = extra.counts or { 0, 0, 0 },
		},
		tools_ready = extra.tools_ready ~= false,
		compacting = extra.compacting or false,
		overflow = extra.overflow or false,
		fits = extra.fits ~= false,
	}
end
local function cp(x)
	if type(x) ~= "table" then return x end
	local y = {}
	for k, v in pairs(x) do
		y[k] = cp(v)
	end
	return y
end
local function expect(id, s, f, action, reason, tier, urgent)
	local sb, fb = cp(s), cp(f)
	local d = policy.decide(s, f)
	eq(s, sb, id .. " mutated state")
	eq(f, fb, id .. " mutated facts")
	assert(d.action == action, id .. " action=" .. tostring(d.action))
	assert(d.reason == reason, id .. " reason=" .. tostring(d.reason))
	assert(d.tier == tier, id .. " tier=" .. tostring(d.tier))
	assert(d.urgent == (urgent or false), id .. " urgent mismatch")
	if action ~= "send" then
		assert(#d.targets == 0 and d.text == nil and not d.rescue, id .. " hold/recover payload")
	end
	return d
end

test("P01–P08: growth cadence and tier selection", function()
	expect("P01", policy.initial(), facts(89999, 50000), "hold", "cadence")
	expect("P02", policy.initial(), facts(90000, 50000), "send", "growth", 1)
	expect("P03a", { base = 57501, by_tier = {}, revision = 0 }, facts(80000, 50000), "hold", "cadence")
	expect("P03b", { base = 57500, by_tier = {}, revision = 0 }, facts(80000, 50000), "send", "growth", 1)
	expect("P04", { base = 70000, by_tier = {}, revision = 0 }, facts(100000, 49999), "hold", "mass")
	expect("P05", { base = 100000, by_tier = {}, revision = 0 }, facts(130000, 30000, 75000), "send", "growth", 2)
	expect(
		"P06a",
		{ base = 100000, by_tier = {}, revision = 0 },
		facts(130000, 10000, 20000, 75000),
		"send",
		"growth",
		3
	)
	expect(
		"P06b",
		{ base = 100000, by_tier = { [3] = 120000 }, revision = 0 },
		facts(130000, 10000, 20000, 75000),
		"hold",
		"cadence"
	)
	expect(
		"P07a",
		{ base = 100000, by_tier = {}, revision = 0 },
		facts(130000, 0, 60000, 0, { counts = { 0, 999, 0 } }),
		"hold",
		"mass"
	)
	expect(
		"P07b",
		{ base = 100000, by_tier = {}, revision = 0 },
		facts(130000, 0, 60000, 0, { counts = { 0, 1000, 0 } }),
		"send",
		"growth",
		2
	)
	expect(
		"P07c",
		{ base = 100000, by_tier = {}, revision = 0 },
		facts(130000, 0, 0, 60000, { counts = { 0, 0, 1999 } }),
		"hold",
		"mass"
	)
	expect(
		"P07d",
		{ base = 100000, by_tier = {}, revision = 0 },
		facts(130000, 0, 0, 60000, { counts = { 0, 0, 2000 } }),
		"send",
		"growth",
		3
	)
	expect("P08", policy.initial(), facts(139999, 0, 25000, 25000), "hold", "cadence")
end)

test("P09–P18: pressure fallback safety and stall", function()
	local d = expect("P09a", policy.initial(), facts(140000, 0, 25000, 25000), "send", "escalation", 3, true)
	assert(d.text:find("Urgent context pressure", 1, true), "P09 missing urgency")
	expect("P09b", policy.initial(), facts(140000, 0, 24999, 24999), "hold", "cadence")
	local f = facts(142000, 8000, 26000, 0)
	local d10 = expect("P10a", policy.initial(), f, "send", "escalation", 2, true)
	local s = policy.commit(policy.initial(), f, d10)
	expect("P10b", s, facts(152000, 8000, 26000, 0, { step = 2 }), "send", "pressure", 2, true)
	local fb = expect("P11", policy.initial(), facts(149999, 5000), "send", "fallback", 1)
	assert(not fb.text:find("Urgent context pressure", 1, true), "P11 fallback incorrectly urgent")
	expect("P12a", policy.initial(), facts(150000, 5000, 5000), "send", "pressure", 1, true)
	expect("P12b", policy.initial(), facts(150000, 4999), "hold", "benefit")
	expect(
		"P13a",
		policy.initial(),
		facts(189999, 8000, 0, 0, { window = 200000, judging = 195000, allowance = 194000 }),
		"send",
		"pressure",
		1,
		true
	)
	expect(
		"P13b",
		policy.initial(),
		facts(190000, 8000, 0, 0, { window = 200000, judging = 195000, allowance = 194000 }),
		"send",
		"emergency",
		1,
		true
	)
	expect(
		"P13c",
		policy.initial(),
		facts(190001, 0, 0, 0, { window = 200000, judging = 195000, allowance = 194000 }),
		"hold",
		"benefit"
	)
	expect(
		"P14a",
		policy.initial(),
		facts(800000, 9000, 0, 0, { window = 1000000, judging = 900000, allowance = 899000 }),
		"send",
		"pressure",
		1,
		true
	)
	expect(
		"P14b",
		policy.initial(),
		facts(800000, 8999, 0, 0, { window = 1000000, judging = 900000, allowance = 899000 }),
		"hold",
		"benefit"
	)
	expect(
		"P15a",
		{ base = 100000, stalled = true, by_tier = {}, revision = 0 },
		facts(130000, 80000, 75000),
		"send",
		"stall",
		2
	)
	expect("P15b", { base = 100000, by_tier = {}, revision = 0 }, facts(130000, 80000, 75000), "send", "growth", 1)
	local anchored = { base = 100000, shown = 100000, by_tier = { [1] = 100000 }, revision = 0 }
	expect("P16a", anchored, facts(122499, 50000), "hold", "cadence")
	expect("P16b", anchored, facts(122500, 50000), "send", "growth", 1)
	local f16 = facts(90000, 50000, 0, 0, { step = 1 })
	local clean = policy.commit(policy.initial(), f16, policy.decide(policy.initial(), f16))
	assert(clean.aborts == nil and clean.debt == nil, "cadence state kept abort debt")
	expect("P17a", policy.initial(), facts(150000, 8000, 0, 0, { tools_ready = false }), "hold", "unavailable")
	expect("P17b", policy.initial(), facts(150000, 8000, 0, 0, { compacting = true }), "hold", "unavailable")
	expect(
		"P18a",
		{ muted_at = 10, failures = 3, by_tier = {} },
		facts(150000, 8000, 0, 0, { fits = false }),
		"recover",
		"budget"
	)
	expect("P18b", { failures = 3, by_tier = {} }, facts(150000, 8000, 0, 0, { overflow = true }), "recover", "budget")
end)

test("P19–P20: estimate and fallback preparation cadence", function()
	local s = policy.initial()
	local f1 = facts(150000, 5000, 5000, 0, { source = "estimate", step = 1 })
	expect("P19a", s, f1, "hold", "estimate_hold")
	s = policy.commit(s, f1, policy.decide(s, f1))
	local f2 = facts(150000, 5000, 5000, 0, { source = "estimate", step = 2 })
	expect("P19b", s, f2, "hold", "estimate_hold")
	s = policy.commit(s, f2, policy.decide(s, f2))
	local f3 = facts(150000, 5000, 5000, 0, { source = "estimate", step = 3 })
	expect("P19c", s, f3, "send", "pressure", 1, true)
	local replay = policy.commit(s, f3, policy.decide(s, f3))
	eq(replay, policy.commit(s, f3, policy.decide(s, f3)), "P19 retry changed state")
	local f4 = facts(150000, 5000, 5000, 0, { source = "estimate", step = 4, now_ms = 1001000 })
	expect("P19d", replay, f4, "hold", "cadence")
	local held4 = policy.commit(replay, f4, policy.decide(replay, f4))
	assert(held4.estimates == replay.estimates + 1, "held estimate step did not advance estimate streak")
	expect(
		"P19d-expiry",
		replay,
		facts(150000, 5000, 5000, 0, { source = "estimate", step = 4, now_ms = 1600000 }),
		"send",
		"pressure",
		1,
		true
	)
	local f_fresh = facts(150000, 5000, 5000, 0, { step = 5, now_ms = 1002000 })
	local fresh = policy.commit(held4, f_fresh, policy.decide(held4, f_fresh))
	assert(fresh.estimates == 0, "fresh usage did not reset estimate streak")
	local start = policy.initial()
	local f = facts(149999, 5000, 0, 0, { step = 1, now_ms = 1000000 })
	local stamp = policy.commit(start, f, policy.decide(start, f))
	expect("P20a", stamp, facts(149999, 5000, 0, 0, { step = 2, now_ms = 1599999 }), "hold", "cooldown")
	expect("P20b", stamp, facts(149999, 5000, 0, 0, { step = 3, now_ms = 1600000 }), "send", "fallback", 1)
	local revised = policy.observe(stamp, { id = 1, kind = "fold", now_ms = 1600001, tier = 1, saved = 500 })
	expect("P20c", revised, facts(149999, 5000, 0, 0, { step = 4, now_ms = 1600001 }), "send", "fallback", 1)
	local g = facts(
		1400000,
		20000,
		0,
		0,
		{ window = 2000000, judging = 1900000, allowance = 1899000, step = 1, now_ms = 2000000 }
	)
	local gs = policy.commit(policy.initial(), g, policy.decide(policy.initial(), g))
	expect(
		"P20d",
		gs,
		facts(
			1449999,
			20000,
			0,
			0,
			{ window = 2000000, judging = 1900000, allowance = 1899000, step = 2, now_ms = 2049999 }
		),
		"hold",
		"cooldown"
	)
	expect(
		"P20e",
		gs,
		facts(
			1450000,
			20000,
			0,
			0,
			{ window = 2000000, judging = 1900000, allowance = 1899000, step = 3, now_ms = 2050000 }
		),
		"send",
		"fallback",
		1
	)
end)

test("P21–P22: ignored and failure breaker events", function()
	local s = policy.initial()
	for i = 1, 5 do
		local f = facts(375000 + (i - 1) * 22500, 0, 30000, 0, {
			window = 500000,
			judging = 450000,
			step = i,
			now_ms = 1000000 + i,
		})
		local d = expect("P21-send-" .. i, s, f, "send", "pressure", 2, true)
		s = policy.commit(s, f, d)
		s = policy.observe(s, { id = i, kind = "ignored", now_ms = 1000000 + i })
	end
	expect(
		"P21-muted",
		s,
		facts(465000, 0, 30000, 0, { window = 500000, judging = 450000, step = 6, now_ms = 1000006 }),
		"hold",
		"ignored"
	)
	assert(
		policy.commit(s, facts(150000, 5000, 5000, 0, { step = 6 }), { action = "hold" }).ignored == 5,
		"quiet step changed ignored count"
	)
	local reset = policy.observe(
		policy.observe(s, { id = 6, kind = "activity", now_ms = 1000008 }),
		{ id = 7, kind = "ignored", now_ms = 1000009 }
	)
	assert(reset.ignored == 1 and reset.muted_at == nil, "activity between nudges did not reset streak")
	assert(
		policy.observe(s, { id = 5, kind = "activity", now_ms = 1000007 }).ignored == 5,
		"duplicate event was not idempotent"
	)
	assert(policy.observe(s, { id = 6, kind = "activity", now_ms = 1600006 }).ignored == 0, "mute did not expire")
	local b = policy.initial()
	for i = 1, 2 do
		b = policy.observe(b, { id = i, kind = "failure", now_ms = 1000000 + i })
	end
	expect("P22a", b, facts(150000, 8000, 0, 0), "send", "pressure", 1, true)
	b = policy.observe(b, { id = 3, kind = "failure", now_ms = 1000003 })
	local rescue = expect("P22b", b, facts(150000, 8000, 0, 0), "send", "pressure", 1, true)
	assert(rescue.rescue, "third failure did not arm rescue")
	local nonfit = policy.decide(b, facts(150000, 8000, 0, 0, { fits = false }))
	assert(not policy.commit(b, facts(150000, 8000, 0, 0, { fits = false }), nonfit).rescued, "nonfit spent rescue")
	local prepared = policy.commit(b, facts(150000, 8000, 0, 0), rescue)
	expect("P22c", prepared, facts(150000, 8000, 0, 0, { step = 2 }), "hold", "breaker")
	local repeated = policy.observe(b, { id = 4, kind = "failure", now_ms = 1000004 })
	local short = expect("P22e", repeated, facts(150000, 8000, 0, 0, { step = 3 }), "send", "pressure", 1, true)
	assert(short.rescue and short.short_rescue and #short.text < #rescue.text, "repeat failure did not shorten rescue")
	assert(
		short.text:find("exact range(s) above", 1, true) and short.text:find("Stop on failure; do not retry.", 1, true),
		"short rescue lost range/stop"
	)
	assert(
		short.targets[1].first == rescue.targets[1].first and short.targets[1].last == rescue.targets[1].last,
		"short rescue changed target"
	)
	local retried_failure = policy.observe(prepared, { id = 4, kind = "failure", now_ms = 1000004 })
	expect("P22d", retried_failure, facts(190000, 8000, 0, 0, { step = 4 }), "hold", "breaker")
	assert(
		policy.observe(b, { id = 4, kind = "fold", now_ms = 1000004, tier = 1, saved = 499 }).failures == 3,
		"499 cleared breaker"
	)
	local clear = policy.observe(b, { id = 4, kind = "fold", now_ms = 1000004, tier = 1, saved = 500 })
	assert(clear.failures == 0 and not clear.rescued, "500 did not clear breaker")
	assert(
		policy.observe(b, { id = 4, kind = "activity", now_ms = 1600003 }).failures == 3,
		"breaker expired at 600000"
	)
	assert(policy.observe(b, { id = 4, kind = "activity", now_ms = 1600004 }).failures == 0, "breaker survived >600000")
	assert(policy.breaker_armed(b, 1600003) and not policy.breaker_armed(b, 1600004), "breaker_armed expiry mismatch")
end)

test("P23: sparse json tier keys and rendering use selected ranges", function()
	local state = { base = 100000, by_tier = { ["2"] = 130000 }, revision = 0 }
	local t2 = facts(130000, 0, 75000, 0)
	expect("P05-json-roundtrip", state, t2, "hold", "cadence")
	local restored = policy.commit(state, t2, { action = "hold", reason = "cadence" })
	assert(restored.by_tier[2] == 130000 and restored.by_tier["2"] == nil, "tier string key was not normalized")
	local observed = policy.observe(state, { id = 1, kind = "activity", now_ms = 1000000 })
	assert(
		observed.by_tier[2] == 130000 and observed.by_tier["2"] == nil,
		"observe did not normalize restored tier key"
	)

	local c = {
		spans = { span(1, 10, 80000), span(2, 30, 75000) },
		pending = { 80000, 75000, 0 },
		counts = { 0, 2, 0 },
		protected = { { first = 5, last = 9, reason = "active" } },
	}
	c.spans[1].ids = { "b2", "b3" }
	local f = facts(130000, 80000, 75000, 0)
	f.candidates = c
	local d = policy.decide(policy.initial(), f)
	assert(
		d.reason == "growth" and d.tier == 1 and #d.targets == 1 and d.targets[1].tier == 1,
		"P23 selected wrong tier/spans"
	)
	local committed = policy.commit(policy.initial(), f, d)
	assert(committed.offered_t1 == 80000, "T1 offered mass missing")
	assert(
		policy.observe(committed, { id = 1, kind = "fold", now_ms = 1000000, tier = 1, saved = 39999 }).stalled,
		"39999 did not stall"
	)
	assert(
		not policy.observe(committed, { id = 1, kind = "fold", now_ms = 1000000, tier = 1, saved = 40000 }).stalled,
		"40000 stalled"
	)
	assert(
		not policy.observe(
			policy.observe(committed, { id = 1, kind = "fold", now_ms = 1000000, tier = 1, saved = 39999 }),
			{ id = 2, kind = "fold", now_ms = 1000001, tier = 2, saved = 1000 }
		).stalled,
		"distillation did not clear stall"
	)
	local state2 = { base = 120000, shown = 120000, by_tier = { [1] = 120000 }, revision = 0 }
	local quiet = facts(80000, 0, 0, 0, { step = 1 })
	local lower = policy.commit(state2, quiet, { action = "hold" })
	assert(lower.base == 80000 and lower.shown == 80000 and lower.by_tier[1] == 80000, "drop did not lower stamps")
	assert(state2.base == 120000 and state2.by_tier[1] == 120000, "commit mutated state")
	eq(
		lower,
		policy.commit(lower, quiet, { action = "send", tier = 1, targets = { span(1, 1, 5000) } }),
		"replayed prep mutated state"
	)
	local scaled = policy.observe(lower, { id = 3, kind = "scale", now_ms = 1000000, used = 130000 })
	assert(scaled.shown == 130000 and scaled.base == 130000, "scale did not re-anchor")
	local text = policy.render(d, c)
	assert(text:find("10–19 (~80000 tokens; 2 blocks)", 1, true), "selected range missing")
	assert(not text:find("30–39", 1, true), "render leaked unchosen tier")
	assert(policy.render({ action = "hold" }, c) == "", "hold rendered text")
end)

test("reminders render compact routine/urgent text within bounds", function()
	local one = { { tier = 1, first = 10, last = 19, tokens = 5000, ids = {} } }
	local two = { { tier = 2, first = 20, last = 60, tokens = 9000, ids = { "b1", "b2", "b3" } } }
	local routine = policy.render({ action = "send", targets = one }, {})
	local urgent = policy.render({ action = "send", urgent = true, targets = one, rescue = true }, {})
	lacks(routine, "Urgent context pressure")
	has(urgent, "Urgent context pressure")
	lacks(routine, "include intervening work")
	has(policy.render({ action = "send", targets = two }, {}), "include intervening work")
	for _, text in ipairs({ routine, urgent }) do
		has(text, "infinite_context_compress")
		has(text, "- 10–19 (~5000 tokens)")
		assert(select(2, text:lower():gsub("batch", "")) == 1)
		lacks(text, "infinite_context_recall")
		lacks(text, "T1")
	end
	local flood = {}
	for i = 1, 500 do
		flood[i] = { tier = 2, first = i, last = i + 1, tokens = 5000, ids = { ("b"):rep(500) } }
	end
	local rescued = policy.render({ action = "send", targets = flood, rescue = true }, {})
	local short = policy.render({ action = "send", targets = flood, rescue = true, short_rescue = true }, {})
	assert(#short < #rescued and #rescued < 2000 and rescued:find("do not retry", 1, true))
	assert(short:find("Stop on failure; do not retry.", 1, true) and policy.render({ action = "hold" }, {}) == "")
end)

test("pressure bands escalate past ignored mute once and never bypass breaker", function()
	-- Mute from ignoring growth below 70% holds there, but entering the 70% band
	-- gives one fresh warning.
	local muted0 = {
		by_tier = {},
		ignored = 5,
		muted_at = 1000000,
		base = 90000,
		shown = 90000,
		shown_at = 1000000,
		band = 0,
		revision = 0,
	}
	expect("band0-muted", muted0, facts(120000, 50000), "hold", "ignored")
	expect("enter-band1", muted0, facts(140000, 0, 25000, 0), "send", "escalation", 2, true)

	-- Five ignored pressure nudges in band 2 (75%–95%), each with fresh growth.
	local s = policy.initial()
	for i = 1, 5 do
		local f = facts(375000 + (i - 1) * 22500, 0, 30000, 0, {
			window = 500000,
			judging = 450000,
			step = i,
			now_ms = 2000000 + i,
		})
		s = policy.commit(s, f, policy.decide(s, f))
		s = policy.observe(s, { id = i, kind = "ignored", now_ms = 2000000 + i })
	end
	assert(s.muted_at ~= nil and s.ignored == 5 and s.band == 2, "pressure nudges did not mute in band 2")
	expect(
		"band2-muted",
		s,
		facts(465000, 0, 30000, 0, { window = 500000, judging = 450000, step = 6, now_ms = 2000010 }),
		"hold",
		"ignored"
	)
	local emergency_f = facts(475000, 0, 30000, 0, { window = 500000, judging = 450000, step = 7, now_ms = 2000020 })
	local em = expect("enter-band3", s, emergency_f, "send", "emergency", 2, true)
	local after_em = policy.commit(s, emergency_f, em)
	assert(after_em.muted_at ~= nil and after_em.ignored == 5 and after_em.band == 3, "band warning cleared mute")
	expect(
		"band3-bounded",
		after_em,
		facts(478000, 0, 30000, 0, { window = 500000, judging = 450000, step = 8, now_ms = 2000030 }),
		"hold",
		"ignored"
	)
	for _, state in ipairs({
		{ failures = 3, rescued = true, by_tier = {}, band = 2, muted_at = 1000000 },
		{ failures = 3, rescued = true, by_tier = {}, band = 2 },
	}) do
		expect("breaker-95", state, facts(190000, 0, 8000, 0), "hold", "breaker")
	end

	-- A smaller window that never grows FLOOR still gets a pressure nudge after expiry.
	local small_f = facts(150000, 8000, 0, 0, { step = 1, now_ms = 1000000 })
	local small_s = policy.commit(policy.initial(), small_f, policy.decide(policy.initial(), small_f))
	expect(
		"small-window-paced",
		small_s,
		facts(155000, 8000, 0, 0, { step = 2, now_ms = 1000000 + 599999 }),
		"hold",
		"cadence"
	)
	expect(
		"small-window-expiry",
		small_s,
		facts(155000, 8000, 0, 0, { step = 3, now_ms = 1000000 + 600000 }),
		"send",
		"pressure",
		1,
		true
	)
end)

test("target cap selects largest ranges in history order and charges only shown mass", function()
	local spans = {}
	for i = 1, 12 do
		spans[#spans + 1] = { tier = 1, first = i * 100, last = i * 100 + 9, tokens = 10000, chars = 5000, ids = {} }
	end
	spans[#spans + 1] = { tier = 1, first = 1300, last = 1309, tokens = 50000, chars = 5000, ids = {} }
	spans[#spans + 1] = { tier = 1, first = 1400, last = 1409, tokens = 10000, chars = 5000, ids = {} }
	spans[#spans + 1] = { tier = 1, first = 1500, last = 1509, tokens = 50000, chars = 5000, ids = {} }
	local c = { spans = spans, protected = {}, pending = { 230000, 0, 0 }, counts = { 0, 0, 0 } }
	local f = facts(150000, 0, 0, 0)
	f.candidates = c
	local d = policy.decide(policy.initial(), f)
	assert(d.action == "send" and d.tier == 1 and #d.targets == 12, "target cap did not limit send to 12")
	for k = 1, 10 do
		assert(d.targets[k].first == k * 100, "equal-size tie not kept in history order")
	end
	assert(d.targets[11].first == 1300 and d.targets[12].first == 1500, "largest spans not selected first")
	local committed = policy.commit(policy.initial(), f, d)
	assert(committed.offered_t1 == 200000, "offered mass counted undisplayed targets")
	assert(
		policy.observe(committed, { id = 1, kind = "fold", now_ms = 1000000, tier = 1, saved = 99999 }).stalled,
		"fold below half shown mass did not stall"
	)
	assert(
		not policy.observe(committed, { id = 1, kind = "fold", now_ms = 1000000, tier = 1, saved = 100000 }).stalled,
		"undisplayed mass was charged to stall"
	)
end)
