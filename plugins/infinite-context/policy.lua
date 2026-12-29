local M = {}

local GROWTH = 50000
local FLOOR = 22500
local EXPIRY = 600000
local MAX_TARGETS = 12
local FAILURE_LIMIT = 3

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
	out.band = out.band or 0
	expire(out, facts.now_ms)
	lower_stamps(out, facts.meter.used)
	return out
end

local function pending(candidates, tier) return tonumber((candidates.pending or {})[tier]) or 0 end

-- Per-tier candidates arrive disjoint and in history order: keep the largest
-- `MAX_TARGETS` (ties by position) and return them in history order.
local function spans_for(candidates, tier)
	local matches = {}
	for _, span in ipairs(candidates.spans or {}) do
		if span.tier == tier then matches[#matches + 1] = span end
	end
	if #matches > MAX_TARGETS then
		table.sort(matches, function(a, b)
			if (a.tokens or 0) ~= (b.tokens or 0) then return (a.tokens or 0) > (b.tokens or 0) end
			return a.first < b.first
		end)
		local top = {}
		for index = 1, MAX_TARGETS do
			top[index] = matches[index]
		end
		matches = top
		table.sort(matches, function(a, b) return a.first < b.first end)
	end
	local result = {}
	for index, span in ipairs(matches) do
		result[index] = copy(span)
	end
	return result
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

local function pressure_band(used, window)
	if used * 100 >= window * 95 then return 3 end
	if used * 4 >= window * 3 then return 2 end
	if used * 10 >= window * 7 then return 1 end
	return 0
end

function M.initial()
	return {
		by_tier = {},
		stalled = false,
		estimates = 0,
		ignored = 0,
		failures = 0,
		rescued = false,
		revision = 0,
		band = 0,
	}
end

function M.observe(state, event)
	local out = copy(state)
	out.by_tier = canonical_tiers(out.by_tier)
	out.revision = out.revision or 0
	out.ignored = out.ignored or 0
	out.failures = out.failures or 0
	out.band = out.band or 0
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
	elseif kind == "fold" then
		local offered = out.offered_t1 or 0
		local saved = tonumber(event.saved) or 0
		out.revision = out.revision + 1
		clear_suppression(out)
		out.base, out.shown, out.offered_t1, out.fallback = nil, nil, nil, nil
		out.shown_at = nil
		out.by_tier = {}
		out.band = 0
		if event.tier == 1 and offered > 0 then
			out.stalled = saved * 2 < offered
		elseif event.tier == 2 or event.tier == 3 then
			out.stalled = false
		end
		if saved >= 500 then
			out.failures, out.failed_at, out.rescued = 0, nil, false
		end
	elseif kind == "scale" then
		local had_base, had_shown = out.base ~= nil, out.shown ~= nil
		out.estimates = 0
		out.band = 0
		out.base = had_base and event.used or nil
		out.shown = had_shown and event.used or nil
		for tier in pairs(out.by_tier) do
			out.by_tier[tier] = event.used
		end
	end
	if event.id ~= nil then out.last_event = event.id end
	return out
end

function M.breaker_armed(state, now_ms)
	local failures = type(state) == "table" and tonumber(state.failures) or 0
	if (failures or 0) < FAILURE_LIMIT then return false end
	if now_ms ~= nil and state.failed_at ~= nil and elapsed(now_ms, state.failed_at) > EXPIRY then return false end
	return true
end

function M.render(decision_value, _candidates)
	if decision_value.action ~= "send" then return "" end
	local urgent = decision_value.urgent == true
	local lines = {
		urgent and "Infinite context suggestion (Urgent context pressure; request-only, not saved):"
			or "Infinite context suggestion (routine; request-only, not saved):",
		urgent
				and "Before continuing, batch completed ranges in one infinite_context_compress call. Keep active work verbatim."
			or "If you’ve finished using these ranges, batch them in one infinite_context_compress call. Keep active work verbatim.",
	}
	local targets = decision_value.targets or {}
	local consolidation = false
	for index = 1, math.min(#targets, MAX_TARGETS) do
		local span = targets[index]
		local count = type(span.ids) == "table" and #span.ids or 0
		local contents = ""
		if count > 0 then
			contents = string.format("; %d blocks", count)
		elseif (span.results or 0) > 0 then
			contents = string.format("; %d tool result%s", span.results, span.results == 1 and "" or "s")
		end
		lines[#lines + 1] = string.format("- %d–%d (~%d tokens%s)", span.first, span.last, span.tokens, contents)
		if span.tier > 1 or count > 0 then consolidation = true end
	end
	if #targets > MAX_TARGETS then lines[#lines + 1] = string.format("... %d more ranges", #targets - MAX_TARGETS) end
	if consolidation then
		lines[#lines + 1] = "Distill the blocks into decisions, outcomes and open work; include intervening work."
	end
	if decision_value.rescue then
		lines[#lines + 1] = decision_value.short_rescue
				and "One attempt on the exact range(s) above. Stop on failure; do not retry."
			or "One recovery attempt on the exact range(s) above. Stop if rejected or failed; do not retry."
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
	local ready = first or used - ref >= FLOOR
	local function pace(tier) return current.by_tier[tier] == nil or used - current.by_tier[tier] >= FLOOR end

	local tier, reason, urgent
	local band = pressure_band(used, window)
	if band >= 2 then
		if estimate_count > 0 and estimate_count <= 2 then return hold("estimate_hold", meter) end
		local pool = { 1, 2, 3 }
		if current.stalled and math.max(p2, p3) >= math.max(5000, rounded(meter.judging / 100)) then pool = { 2, 3 } end
		tier, maximum = choose_largest(candidates, pool)
		local benefit = math.max(5000, rounded(meter.judging / 100))
		if maximum < benefit then return hold("benefit", meter) end
		reason = band == 3 and "emergency" or "pressure"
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
		if tier == nil and band == 1 and math.max(p2, p3) >= 25000 then
			tier = p3 >= p2 and 3 or 2
			reason, urgent = "escalation", true
		end
		if tier == nil and band == 1 and p1 > 0 and maximum >= math.max(5000, rounded(meter.judging / 100)) then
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

	local higher_band = band > current.band
	local armed = M.breaker_armed(current)
	if armed and current.rescued then return hold("breaker", meter) end
	if current.muted_at ~= nil and not higher_band and not armed then return hold("ignored", meter) end
	local paced = current.shown ~= nil
		and used - current.shown < FLOOR
		and (current.shown_at == nil or elapsed(facts.now_ms, current.shown_at) < EXPIRY)
	if
		not armed
		and not higher_band
		and paced
		and (reason == "pressure" or reason == "emergency" or reason == "escalation")
	then
		return hold("cadence", meter)
	end
	local out = decision("send", reason, meter)
	out.tier = tier
	out.targets = spans_for(candidates, tier)
	out.urgent = urgent == true
	out.rescue = armed
	out.short_rescue = armed and current.failures > FAILURE_LIMIT or false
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
		current.shown_at = facts.now_ms
		current.by_tier[delivered.tier] = facts.meter.used
		current.band = math.max(current.band or 0, pressure_band(facts.meter.used, facts.meter.window))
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
