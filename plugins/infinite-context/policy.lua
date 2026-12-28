local M = {}

local GROWTH = 50000
local FLOOR = 22500
local EXPIRY = 600000

local function copy(value)
	if type(value) ~= "table" then return value end
	local result = {}
	for key, child in pairs(value) do
		result[key] = copy(child)
	end
	return result
end

local function canonical_tiers(by_tier)
	local result, numeric = {}, {}
	for key, value in pairs(by_tier or {}) do
		local tier = key
		if type(key) == "string" and (key == "1" or key == "2" or key == "3") then tier = tonumber(key) end
		if type(tier) == "number" and tier >= 1 and tier <= 3 and tier % 1 == 0 then
			if type(key) == "number" or not numeric[tier] then result[tier] = value end
			if type(key) == "number" then numeric[tier] = true end
		end
	end
	return result
end

local function elapsed(now, then_at) return math.max(0, (tonumber(now) or 0) - (tonumber(then_at) or 0)) end

local function clear_suppression(state)
	state.ignored = 0
	state.muted_at = nil
end

local function expire(state, now)
	if state.muted_at ~= nil and elapsed(now, state.muted_at) >= EXPIRY then clear_suppression(state) end
	if state.failed_at ~= nil and elapsed(now, state.failed_at) > EXPIRY then
		state.failures = 0
		state.failed_at = nil
		state.rescued = false
		state.invalidated = false
	end
end

local function lower_stamps(state, used)
	if state.base ~= nil then state.base = math.min(state.base, used) end
	if state.shown ~= nil then state.shown = math.min(state.shown, used) end
	for tier, stamp in pairs(state.by_tier) do
		state.by_tier[tier] = math.min(stamp, used)
	end
end

local function normalize(state, facts)
	local out = copy(state)
	out.by_tier = canonical_tiers(out.by_tier)
	out.revision = out.revision or 0
	out.estimates = out.estimates or 0
	out.ignored = out.ignored or 0
	out.failures = out.failures or 0
	out.aborts = out.aborts or 0
	out.debt = out.debt or 0
	expire(out, facts.now_ms)
	lower_stamps(out, facts.meter.used)
	return out
end

local function pending(candidates, tier) return tonumber((candidates.pending or {})[tier]) or 0 end

local function spans_for(candidates, tier)
	local result = {}
	for _, span in ipairs(candidates.spans or {}) do
		if span.tier == tier then result[#result + 1] = copy(span) end
	end
	return result
end

local function maximum_pending(candidates)
	return math.max(pending(candidates, 1), pending(candidates, 2), pending(candidates, 3))
end

local function decision(action, reason, meter)
	return { action = action, reason = reason, targets = {}, urgent = false, rescue = false, meter = copy(meter) }
end

local function hold(reason, meter) return decision("hold", reason, meter) end

local function recover(meter) return decision("recover", "budget", meter) end

local function rounded(value) return math.floor(value + 0.5) end

local function choose_largest(candidates, pool)
	local tier, mass
	for _, candidate in ipairs(pool) do
		local value = pending(candidates, candidate)
		if mass == nil or value > mass then
			tier, mass = candidate, value
		end
	end
	return tier, mass or 0
end

function M.initial()
	return {
		by_tier = {},
		stalled = false,
		estimates = 0,
		ignored = 0,
		failures = 0,
		rescued = false,
		invalidated = false,
		revision = 0,
		aborts = 0,
		debt = 0,
	}
end

function M.observe(state, event)
	local out = copy(state)
	out.by_tier = canonical_tiers(out.by_tier)
	out.revision = out.revision or 0
	out.ignored = out.ignored or 0
	out.failures = out.failures or 0
	out.aborts = out.aborts or 0
	out.debt = out.debt or 0
	if event.id ~= nil and out.last_event ~= nil and event.id <= out.last_event then return out end
	expire(out, event.now_ms)
	local kind = event.kind
	if kind == "activity" then
		clear_suppression(out)
	elseif kind == "ignored" then
		out.ignored = out.ignored + 1
		if out.ignored >= 5 and out.muted_at == nil then out.muted_at = event.now_ms end
	elseif kind == "failure" then
		clear_suppression(out)
		out.failures = out.failures + 1
		out.failed_at = event.now_ms
		out.invalidated = out.invalidated or event.invalidated == true
	elseif kind == "fold" then
		local offered = out.offered_t1 or 0
		local saved = tonumber(event.saved) or 0
		out.revision = out.revision + 1
		clear_suppression(out)
		out.base, out.shown, out.offered_t1, out.fallback = nil, nil, nil, nil
		out.by_tier = {}
		out.debt, out.aborts = 0, 0
		if event.tier == 1 and offered > 0 then
			out.stalled = saved * 2 < offered
		elseif event.tier == 2 or event.tier == 3 or (event.tier == 1 and offered > 0 and saved * 2 >= offered) then
			out.stalled = false
		end
		if saved >= 500 then
			out.failures, out.failed_at, out.rescued, out.invalidated = 0, nil, false, false
		end
	elseif kind == "abort" then
		local ref = out.shown or out.base or tonumber(event.used) or 0
		out.debt = out.debt + math.max(0, (tonumber(event.used) or ref) - ref)
		out.aborts = out.aborts + 1
		if out.shown ~= nil then
			out.shown = event.used
		else
			out.base = event.used
		end
	elseif kind == "scale" then
		local had_base, had_shown = out.base ~= nil, out.shown ~= nil
		out.debt, out.estimates = 0, 0
		out.base = had_base and event.used or nil
		out.shown = had_shown and event.used or nil
		for tier in pairs(out.by_tier) do
			out.by_tier[tier] = event.used
		end
	end
	if event.id ~= nil then out.last_event = event.id end
	return out
end

function M.render(decision_value, candidates)
	if decision_value.action ~= "send" then return "" end
	local targets = decision_value.targets or {}
	local lines = {
		"Infinite context suggestion (historical context only; the current request and active work take priority):",
		"Batch only the completed, eligible numeric ranges below. Keep protected or active work verbatim; do not include it in a compression call.",
	}
	if decision_value.urgent then
		lines[#lines + 1] =
			"Urgent context pressure: prioritize a useful fold now, without including protected or active work."
	end
	local shown = math.min(#targets, 12)
	for index = 1, shown do
		local span = targets[index]
		local ids = span.ids or (span.block_id and { span.block_id }) or {}
		local label = string.format(
			"- T%d positions %d–%d (%d estimated tokens)",
			span.tier,
			span.first,
			span.last,
			span.tokens or 0
		)
		if #ids > 0 then label = label .. "; blocks " .. table.concat(ids, ", ") end
		lines[#lines + 1] = label
	end
	if #targets > shown then
		lines[#lines + 1] = string.format("- and %d more eligible ranges in this tier", #targets - shown)
	end
	local protected = candidates.protected or {}
	if #protected > 0 then
		local labels = {}
		for index = 1, math.min(#protected, 6) do
			local span = protected[index]
			labels[#labels + 1] =
				string.format("%d–%d (%s)", span.first, span.last, tostring(span.reason or "protected"))
		end
		lines[#lines + 1] = "Protected: " .. table.concat(labels, ", ") .. (#protected > 6 and ", …" or "")
	else
		lines[#lines + 1] = "Protected: none reported; still exclude active or incomplete work."
	end
	local example = targets[1]
	if example then
		local block_id = example.block_id and string.format(',"block_id":"%s"', tostring(example.block_id)) or ""
		lines[#lines + 1] = string.format(
			'Example arguments: {"ranges":[{"first":%d,"last":%d,"topic":"completed-work","summary":"<facts, decisions, identifiers and evidence from this range>"%s}]}',
			example.first,
			example.last,
			block_id
		)
	end
	lines[#lines + 1] =
		"Use T1 for originals, T2 for adjacent T1 blocks, or T3 for adjacent T2 blocks. Preserve exact evidence and open objectives; use infinite_context_search before infinite_context_recall."
	if decision_value.rescue then
		if decision_value.short_rescue then
			lines[#lines + 1] = "One attempt: compress only the exact range(s) above. Stop on failure; do not retry."
		else
			lines[#lines + 1] =
				"One recovery attempt is available for the exact range(s) above. Stop if compression is rejected or fails; do not retry the same work."
		end
	end
	return table.concat(lines, "\n")
end

function M.decide(state, facts)
	local meter, candidates = facts.meter, facts.candidates
	if facts.overflow or not facts.fits then return recover(meter) end
	if facts.compacting or not facts.tools_ready then return hold("unavailable", meter) end

	local current = normalize(state, facts)
	local estimate_count = meter.source == "estimate" and current.estimates + 1 or 0
	local used, window = meter.used, meter.window
	local p1, p2, p3 = pending(candidates, 1), pending(candidates, 2), pending(candidates, 3)
	local maximum = math.max(p1, p2, p3)
	local ref = current.shown or current.base or used
	local first = current.shown == nil and current.base == nil and used * 100 >= window * 45 and maximum >= GROWTH
	local bank = current.aborts >= 2 and current.debt or 0
	local drain = bank > 0 and current.shown == nil and used * 100 >= window * 45 and maximum >= 2 * GROWTH
	local ready = first or drain or used - ref + bank >= FLOOR
	local function pace(tier) return current.by_tier[tier] == nil or used - current.by_tier[tier] >= FLOOR end

	local tier, reason, urgent
	local utilization75 = used * 4 >= window * 3
	if utilization75 then
		if estimate_count > 0 and estimate_count <= 2 then return hold("estimate_hold", meter) end
		local pool = { 1, 2, 3 }
		if current.stalled and math.max(p2, p3) >= math.max(5000, rounded(meter.judging / 100)) then pool = { 2, 3 } end
		tier, maximum = choose_largest(candidates, pool)
		local benefit = math.max(5000, rounded(meter.judging / 100))
		if maximum < benefit then return hold("benefit", meter) end
		reason = used * 100 >= window * 95 and "emergency" or "pressure"
		urgent = true
	else
		local tier_blocked = false
		if ready then
			if current.stalled and p3 >= 75000 and p3 > p2 and pace(3) then
				tier, reason = 3, "stall"
			elseif current.stalled and p2 >= 75000 and pace(2) then
				tier, reason = 2, "stall"
			elseif p1 >= GROWTH then
				tier, reason = 1, "growth"
			else
				local c2 = tonumber((candidates.counts or {})[2]) or 0
				local c3 = tonumber((candidates.counts or {})[3]) or 0
				if c2 >= 1000 or (p2 >= 75000 and p2 > p1) then
					if pace(2) then
						tier, reason = 2, "growth"
					else
						tier_blocked = true
					end
				elseif c3 >= 2000 or (p3 >= 75000 and p3 > math.max(p1, p2)) then
					if pace(3) then
						tier, reason = 3, "growth"
					else
						tier_blocked = true
					end
				end
			end
		end
		if tier == nil and used * 10 >= window * 7 and math.max(p2, p3) >= 25000 then
			tier = p3 >= p2 and 3 or 2
			reason, urgent = "escalation", true
		end
		if
			tier == nil
			and used * 10 >= window * 7
			and #spans_for(candidates, 1) > 0
			and maximum >= math.max(5000, rounded(meter.judging / 100))
		then
			local fallback = current.fallback
			if
				fallback == nil
				or fallback.revision ~= current.revision
				or used - fallback.used >= GROWTH
				or elapsed(facts.now_ms, fallback.at) >= EXPIRY
			then
				tier, reason = 1, "fallback"
			else
				return hold("cooldown", meter)
			end
		end
		if tier == nil then
			if maximum == 0 then return hold("no_target", meter) end
			if not ready or tier_blocked then return hold("cadence", meter) end
			return hold("mass", meter)
		end
	end

	if current.muted_at ~= nil then return hold("ignored", meter) end
	local armed = current.failures >= 3
	if armed and (current.rescued or current.invalidated) then return hold("breaker", meter) end
	local out = decision("send", reason, meter)
	out.tier = tier
	out.targets = spans_for(candidates, tier)
	out.urgent = urgent == true
	out.rescue = armed
	out.short_rescue = armed and current.failures > 3 or false
	out.text = M.render(out, candidates)
	return out
end

function M.commit(state, facts, delivered)
	local out = copy(state)
	out.by_tier = canonical_tiers(out.by_tier)
	if not facts.fits or facts.overflow then return out end
	if facts.step ~= nil and out.last_step ~= nil and facts.step <= out.last_step then return out end
	local current = normalize(out, facts)
	current.estimates = facts.meter.source == "estimate" and current.estimates + 1 or 0
	if current.base == nil then current.base = facts.meter.used end
	if delivered and delivered.action == "send" then
		current.shown = facts.meter.used
		current.by_tier[delivered.tier] = facts.meter.used
		if delivered.tier == 1 then
			local offered = 0
			for _, span in ipairs(delivered.targets or {}) do
				offered = offered + (span.tokens or 0)
			end
			current.offered_t1 = offered
		end
		if delivered.reason == "fallback" then
			current.fallback = { at = facts.now_ms, used = facts.meter.used, revision = current.revision }
		end
		if delivered.rescue then current.rescued = true end
	end
	if facts.step ~= nil then current.last_step = facts.step end
	return current
end

return M
