local ledger = {}

local function nonnegative(n) return type(n) == "number" and n == n and n >= 0 and n < math.huge end
local function integer(n) return nonnegative(n) and n % 1 == 0 end
local function copy(t)
	local out = {}
	for k, v in pairs(t or {}) do
		out[k] = v
	end
	return out
end

function ledger.meter(ctx, cost, latest, paired_estimate, reclaimed, fresh)
	assert(type(ctx) == "table" and integer(cost), "invalid meter input")
	local limits = ctx.model and ctx.model.limits
	local allowance = ctx.remaining_tokens
	assert(integer(allowance), "invalid allowance")
	local window, judging, fallback = allowance, allowance, true
	if limits then
		assert(integer(limits.window) and integer(limits.reserve) and integer(limits.framing), "invalid limits")
		window, judging, fallback = limits.window, limits.window - limits.reserve, false
		assert(window > 0 and judging > 0 and limits.reserve <= window and judging > 0, "inconsistent limits")
		assert(allowance <= judging and limits.framing <= judging - allowance, "inconsistent allowance")
	end
	local overhead = judging - allowance
	assert(overhead >= 0, "inconsistent allowance")
	local estimate = cost + overhead
	local r = type(latest) == "table" and latest.input or nil
	if not nonnegative(r) then r = nil end
	local used, source
	if fresh and r and r > 0 and nonnegative(paired_estimate) and paired_estimate > 0 and (reclaimed or 0) == 0 then
		used = math.max(r, math.ceil(estimate * math.min(1, r / paired_estimate)))
		source = "usage"
	elseif fresh and r and r > 0 and paired_estimate == nil then
		used, source = math.max(r, estimate), "usage"
	else
		used, source =
			math.max(estimate, math.max(0, (r or 0) - (nonnegative(reclaimed) and reclaimed or 0))), "estimate"
	end
	return {
		used = used,
		estimate = estimate,
		reported = r,
		source = source,
		window = window,
		judging = judging,
		allowance = allowance,
		fallback = fallback,
	}
end

local function unique_samples(samples)
	local bypos, positions = {}, {}
	for _, s in ipairs(samples or {}) do
		if type(s) == "table" and integer(s.pos) and not bypos[s.pos] then
			bypos[s.pos] = s
			positions[#positions + 1] = s.pos
		end
	end
	table.sort(positions)
	return bypos, positions
end

local function owner_before(a, b)
	if not b then return true end
	if a.prefix ~= b.prefix then return a.prefix < b.prefix end
	if a.pos ~= b.pos then return a.pos < b.pos end
	return a.order < b.order
end

function ledger.report(samples, folds)
	local bypos, positions = unique_samples(samples)
	local foldlist = {}
	for order, f in ipairs(folds or {}) do
		if type(f) == "table" and integer(f.pos) then
			local item = copy(f)
			item.order = order
			foldlist[#foldlist + 1] = item
		end
	end
	table.sort(foldlist, function(a, b)
		if a.pos == b.pos then return a.order < b.order end
		return a.pos < b.pos
	end)
	local result =
		{ partial = false, input = 0, cached = 0, output = 0, new = 0, repay = 0, unknown = 0, rows = {}, folds = {} }
	local active, previous, previous_route, fold_index = {}, nil, nil, 1
	for _, pos in ipairs(positions) do
		local sample = bypos[pos]
		local prior_route = previous_route
		if previous_route ~= nil and sample.route ~= previous_route then
			previous, active = nil, {}
		end
		while fold_index <= #foldlist and foldlist[fold_index].pos < pos do
			local f = foldlist[fold_index]
			if f.route == nil then f.route = prior_route or sample.route end
			if f.route == sample.route then
				active[#active + 1] = { pos = f.pos, prefix = f.prefix, order = f.order, claims = 0, retired = false }
			end
			fold_index = fold_index + 1
		end
		previous_route = sample.route
		local input, cached, output = sample.input, sample.cached, sample.output
		local valid = nonnegative(input) and nonnegative(cached) and cached <= input and nonnegative(output)
		local row = {
			pos = pos,
			input = valid and input or nil,
			cached = valid and cached or nil,
			output = nonnegative(output) and output or nil,
			new = nil,
			repay = nil,
			unknown = nil,
		}
		if not valid then
			result.partial = true
			previous, active = nil, {}
		else
			local miss = input - cached
			local added = previous and math.min(miss, math.max(0, input - previous)) or 0
			local remaining_miss = miss - added
			local selected
			for _, claim in ipairs(active) do
				if not claim.retired and claim.prefix ~= nil and owner_before(claim, selected) then selected = claim end
			end
			local repayment, owner = 0, nil
			if selected then
				local warm = input > 0 and cached / input >= 0.85
				if selected.claims == 0 or not warm then
					repayment = math.min(remaining_miss, math.max(0, input - selected.prefix - added))
					owner = selected
					selected.claims = selected.claims + 1
				end
				if warm then
					for _, claim in ipairs(active) do
						claim.retired = true
					end
				elseif selected.claims >= 4 then
					selected.retired = true
				end
			end
			local unknown = miss - added - repayment
			row.new, row.repay, row.unknown = added, repayment, unknown
			if owner then
				row.fold_pos = owner.pos
				row.fold_order = owner.order
			end
			result.input = result.input + input
			result.cached = result.cached + cached
			result.output = result.output + output
			result.new = result.new + added
			result.repay = result.repay + repayment
			result.unknown = result.unknown + unknown
			local kept = {}
			for _, claim in ipairs(active) do
				if not claim.retired then kept[#kept + 1] = claim end
			end
			active = kept
			previous = input
		end
		result.rows[#result.rows + 1] = row
	end
	local by_order = {}
	for _, row in ipairs(result.rows) do
		if row.fold_order then by_order[row.fold_order] = (by_order[row.fold_order] or 0) + (row.repay or 0) end
	end
	for _, f in ipairs(foldlist) do
		local attributed = by_order[f.order] or 0
		local has_anchor = integer(f.source) and integer(f.summary) and f.source > f.summary
		local be
		if has_anchor and attributed > 0 and not result.partial then
			local candidate = math.max(0, 0.9 * attributed + 4 * f.summary - 0.1 * f.source)
				/ (0.1 * (f.source - f.summary))
			if nonnegative(candidate) then be = candidate end
		end
		local next_fold
		if f.route ~= nil then
			for _, other in ipairs(foldlist) do
				if other.pos > f.pos and other.route == f.route and (not next_fold or other.pos < next_fold) then
					next_fold = other.pos
				end
			end
		end
		local paid_back, cadence_ok
		if has_anchor and nonnegative(be) and not result.partial then
			local comparable, interval = 0, 0
			for _, p in ipairs(positions) do
				local s = bypos[p]
				local valid = nonnegative(s.input)
					and nonnegative(s.cached)
					and s.cached <= s.input
					and nonnegative(s.output)
				if p > f.pos and s.route == f.route and valid and s.input > 0 then
					comparable = comparable + 1
					if next_fold and p < next_fold then interval = interval + 1 end
				end
			end
			if comparable > 0 then paid_back = comparable >= be end
			if next_fold and interval > 0 then cadence_ok = be <= interval end
		end
		local deferred = attributed == 0
		result.folds[#result.folds + 1] = {
			pos = f.pos,
			first = f.first,
			last = f.last,
			prefix = f.prefix,
			source = f.source,
			summary = f.summary,
			saved = f.saved,
			repay = attributed,
			attribution = attributed > 0 and "attributed" or "deferred",
			break_even = be,
			paid_back = paid_back,
			cadence_ok = cadence_ok,
			deferred = deferred,
		}
	end
	if result.input > 0 then result.hit_pct = result.cached / result.input * 100 end
	return result
end
return ledger
