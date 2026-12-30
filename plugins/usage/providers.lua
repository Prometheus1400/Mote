-- Read-only account usage and balance checks for mote.usage.
-- Every check is a single authenticated GET through mote.http.request; no
-- check sends a model prompt or spends tokens. Pure module (deps injected).

local M = {}

local DEFAULT_WORDS = {
	five_hour = "5-hour",
	weekly = "Weekly",
	monthly = "Monthly",
	key_limit = "Key limit",
	refused = "sign-in refused",
	unlimited_credits = "unlimited credits",
	credits = "credits",
}

local function words_of(opts)
	local w = {}
	for k, v in pairs(DEFAULT_WORDS) do
		w[k] = v
	end
	if type(opts) == "table" and type(opts.words) == "table" then
		for k, v in pairs(opts.words) do
			w[k] = v
		end
	end
	return w
end

local PROVIDER_ORDER = { "chatgpt", "anthropic", "openrouter", "deepseek", "moonshot", "kimi" }
M.order = PROVIDER_ORDER

local DEFAULT_META = {
	chatgpt = { label = "Codex", connection = "chatgpt", url = "/backend-api/wham/usage" },
	anthropic = { label = "Claude", connection = "anthropic", url = "/api/oauth/usage" },
	openrouter = { label = "OpenRouter", connection = "openrouter", url = "/api/v1/key" },
	deepseek = { label = "DeepSeek", connection = "deepseek", url = "/user/balance" },
	moonshot = { label = "Moonshot", connection = "moonshot", url = "/v1/users/me/balance", currency = "USD" },
	kimi = { label = "Kimi", connection = "kimi", url = "/coding/v1/usages" },
}

local function num(value)
	if type(value) == "number" then return value end
	if type(value) == "string" then return tonumber(value) end
	return nil
end

local function clamp(value)
	if value < 0 then return 0 end
	if value > 100 then return 100 end
	return value
end

local function epoch_of(seconds)
	if seconds >= 1e11 then return seconds / 1000 end
	return seconds
end

local function timegm(t)
	local local_epoch = os.time(t)
	local utc_t = os.date("!*t", local_epoch)
	utc_t.isdst = false
	return local_epoch + os.difftime(local_epoch, os.time(utc_t))
end

local function parse_iso(text)
	if type(text) ~= "string" then return nil end
	local y, mo, d, h, mi, s = text:match("^(%d+)-(%d+)-(%d+)T(%d+):(%d+):(%d+)")
	if not y then return nil end
	local epoch = timegm({
		year = tonumber(y),
		month = tonumber(mo),
		day = tonumber(d),
		hour = tonumber(h),
		min = tonumber(mi),
		sec = tonumber(s),
		isdst = false,
	})
	local sign, oh, om = text:match("([+-])(%d+):(%d+)$")
	if sign then
		local offset = tonumber(oh) * 3600 + tonumber(om) * 60
		epoch = epoch + (sign == "+" and -offset or offset)
	end
	return epoch
end

local function reset_of(value, after_seconds, now)
	local direct = num(value)
	if direct then return epoch_of(direct) end
	local iso = parse_iso(value)
	if iso then return iso end
	local after = num(after_seconds)
	if after and after > 0 then return now + after end
	return nil
end

local function next_utc_reset(period, now)
	if type(period) ~= "string" then return nil end
	local period_l = period:lower()
	local now_date = os.date("!*t", now)
	if period_l == "daily" then
		local base =
			timegm({ year = now_date.year, month = now_date.month, day = now_date.day, hour = 0, min = 0, sec = 0 })
		return now < base and base or base + 86400
	elseif period_l == "weekly" then
		local base =
			timegm({ year = now_date.year, month = now_date.month, day = now_date.day, hour = 0, min = 0, sec = 0 })
		-- wday: Sunday = 1, Monday = 2
		local days_until_monday = (8 - now_date.wday) % 7
		local candidate = base + days_until_monday * 86400
		return candidate > now and candidate or candidate + 7 * 86400
	elseif period_l == "monthly" then
		local year, month = now_date.year, now_date.month + 1
		if month > 12 then
			year, month = year + 1, 1
		end
		local candidate = timegm({ year = year, month = month, day = 1, hour = 0, min = 0, sec = 0 })
		local this_month = timegm({ year = now_date.year, month = now_date.month, day = 1, hour = 0, min = 0, sec = 0 })
		if this_month > now then return this_month end
		return candidate
	end
	return nil
end

local function decode_json(text)
	if type(text) ~= "string" or text == "" then return nil end
	local ok, value = pcall(M._decode, text)
	if ok and type(value) == "table" then return value end
	return nil
end

local function window(used, reset_at, label)
	return {
		label = label,
		used_percent = clamp(used),
		reset_at = reset_at,
	}
end

local function status_for(windows)
	for _, w in ipairs(windows) do
		if w.used_percent >= 100 then return "rate_limited" end
	end
	return "available"
end

local function check_chatgpt(res, now, w)
	local data = decode_json(res.body)
	if not data or type(data.rate_limit) ~= "table" then return nil, "unexpected response" end
	local windows = {}
	local rl = data.rate_limit
	local function add_cw(raw, fallback_label)
		if type(raw) ~= "table" then return end
		local used = num(raw.used_percent)
		if used == nil then return end
		local minutes = num(raw.limit_window_seconds) and num(raw.limit_window_seconds) / 60 or nil
		local label = fallback_label
		if minutes == 300 then
			label = w.five_hour
		elseif minutes == 10080 then
			label = w.weekly
		end
		table.insert(windows, window(used, reset_of(raw.reset_at, raw.reset_after_seconds, now), label))
	end
	add_cw(rl.primary_window, "Primary")
	add_cw(rl.secondary_window, "Secondary")
	add_cw(rl.code_review_rate_limit and rl.code_review_rate_limit.primary_window, "Code review")
	local status = status_for(windows)
	if rl.limit_reached == true then status = "rate_limited" end
	local credits = nil
	if type(data.credits) == "table" then
		if data.credits.unlimited == true then
			credits = w.unlimited_credits
		elseif num(data.credits.balance) then
			credits = string.format("%.2f %s", num(data.credits.balance), w.credits)
		end
	end
	return {
		plan = type(data.plan_type) == "string" and data.plan_type or nil,
		windows = windows,
		status = status,
		credits = credits,
	}
end

local function check_anthropic(res, w)
	local data = decode_json(res.body)
	if not data then return nil, "unexpected response" end
	local windows = {}
	local function add(raw, label)
		if type(raw) ~= "table" then return end
		local used = num(raw.utilization)
		if used == nil then return end
		table.insert(windows, window(used, parse_iso(raw.resets_at), label))
	end
	add(data.five_hour, w.five_hour)
	add(data.seven_day, w.weekly)
	if #windows == 0 then return nil, "no usage windows in response" end
	return { windows = windows, status = status_for(windows) }
end

local function check_kimi(res, now, w)
	local data = decode_json(res.body)
	if not data then return nil, "unexpected response" end
	local units = {
		TIME_UNIT_MINUTE = 1,
		TIME_UNIT_HOUR = 60,
		TIME_UNIT_DAY = 1440,
		TIME_UNIT_WEEK = 10080,
		TIME_UNIT_MONTH = 43200,
	}
	local function from_detail(detail)
		if type(detail) ~= "table" then return nil end
		local limit = num(detail.limit)
		local used = num(detail.used)
		local remaining = num(detail.remaining)
		if used == nil and limit and remaining then used = limit - remaining end
		if not limit or limit <= 0 or not used then return nil end
		return window(used / limit * 100, reset_of(detail.resetTime, nil, now))
	end
	local buckets = { rolling = nil, weekly = nil, monthly = nil }
	if type(data.limits) == "table" then
		for _, item in ipairs(data.limits) do
			local w = type(item) == "table" and item.window or nil
			local minutes = w and num(w.duration) and (units[w.timeUnit] or 1) * num(w.duration) or nil
			local win = from_detail(item.detail)
			if win and minutes then
				if minutes <= 1440 and not buckets.rolling then
					buckets.rolling = win
				elseif minutes <= 11520 and not buckets.weekly then
					buckets.weekly = win
				elseif not buckets.monthly then
					buckets.monthly = win
				end
			end
		end
	end
	if not buckets.weekly then buckets.weekly = from_detail(data.usage) end
	local windows = {}
	for _, pair in ipairs({
		{ buckets.rolling, w.five_hour },
		{ buckets.weekly, w.weekly },
		{ buckets.monthly, w.monthly },
	}) do
		if pair[1] then
			pair[1].label = pair[2]
			table.insert(windows, pair[1])
		end
	end
	if #windows == 0 then return nil, "no usage windows in response" end
	return { windows = windows, status = status_for(windows) }
end

local function check_openrouter(res_key, res_credits, now, w)
	local key_data = decode_json(res_key and res_key.body)
	if not key_data or type(key_data.data) ~= "table" then return nil, "unexpected response" end
	local d = key_data.data
	local balance = nil
	local windows = {}
	local limit = num(d.limit)
	local remaining = num(d.limit_remaining)
	if limit and limit > 0 then
		local used = (remaining and limit - remaining) or num(d.usage) or num(d.usage_daily) or 0
		table.insert(windows, window(used / limit * 100, next_utc_reset(d.limit_reset, now), w.key_limit))
	end
	if res_credits then
		local credits = decode_json(res_credits.body)
		if credits and type(credits.data) == "table" then
			local total = num(credits.data.total_credits)
			local used = num(credits.data.total_usage)
			if total and used then balance = { amount = total - used, currency = "USD", credit = true } end
		end
	end
	if not balance and limit == nil then
		local daily = num(d.usage_daily)
		if daily then balance = { amount = daily, spent_daily = true, currency = "USD" } end
	end
	return { windows = windows, balance = balance, status = status_for(windows) }
end

local function check_deepseek(res)
	local data = decode_json(res.body)
	if not data or type(data.balance_infos) ~= "table" or #data.balance_infos == 0 then
		return nil, "unexpected response"
	end
	local best = nil
	for _, info in ipairs(data.balance_infos) do
		if type(info) == "table" and num(info.total_balance) then
			if info.currency == "CNY" then
				best = info
				break
			end
			if not best or num(info.total_balance) > num(best.total_balance) then best = info end
		end
	end
	if not best then return nil, "no balance info" end
	return {
		balance = {
			amount = num(best.total_balance),
			granted = num(best.granted_balance),
			topped_up = num(best.topped_up_balance),
			currency = type(best.currency) == "string" and best.currency or "CNY",
			available = data.is_available ~= false,
		},
		windows = {},
		status = data.is_available == false and "rate_limited" or "available",
	}
end

local function check_moonshot(res, currency)
	local data = decode_json(res.body)
	if not data or data.status == false or (data.code ~= nil and data.code ~= 0) or type(data.data) ~= "table" then
		return nil, "unexpected response"
	end
	local d = data.data
	local available = num(d.available_balance)
	if not available then return nil, "no balance info" end
	return {
		balance = {
			amount = available,
			voucher = num(d.voucher_balance),
			cash = num(d.cash_balance),
			currency = currency or "USD",
			available = available > 0,
		},
		windows = {},
		status = available > 0 and "available" or "rate_limited",
	}
end

local function provider_cfg(opts, id)
	local p = opts.providers and opts.providers[id]
	if p == false then return nil end
	local meta = DEFAULT_META[id]
	local cfg = { connection = meta.connection, currency = meta.currency }
	if type(p) == "string" and p ~= "" then
		cfg.connection = p
	elseif type(p) == "table" then
		if type(p.connection) == "string" and p.connection ~= "" then cfg.connection = p.connection end
		if type(p.currency) == "string" then cfg.currency = p.currency end
	end
	return cfg
end

-- Collect checks for all enabled providers. `deps.http` is mote.http.request;
-- `deps.now` is the current epoch in seconds. Never throws on a missing
-- connection: providers without a credential are omitted.
function M.collect(opts, deps)
	M._decode = deps.decode
	local now = deps.now or os.time()
	local out = { checked_at = now, providers = {} }
	for _, id in ipairs(PROVIDER_ORDER) do
		local cfg = provider_cfg(opts, id)
		if cfg then
			local meta = DEFAULT_META[id]
			local entry = nil
			if id == "chatgpt" or id == "anthropic" or id == "kimi" or id == "deepseek" then
				local res, reason = deps.http({ connection = cfg.connection, url = meta.url })
				if res and res.status == 200 then
					local w = words_of(opts)
					local result, perr
					if id == "chatgpt" then
						result, perr = check_chatgpt(res, now, w)
					elseif id == "anthropic" then
						result, perr = check_anthropic(res, w)
					elseif id == "kimi" then
						result, perr = check_kimi(res, now, w)
					else
						result, perr = check_deepseek(res)
					end
					if result then
						result.id, result.label = id, meta.label
						entry = result
					else
						entry = { id = id, label = meta.label, error = perr or "unreadable response", windows = {} }
					end
				elseif res and res.status ~= 401 and res.status ~= 403 then
					entry = { id = id, label = meta.label, error = "HTTP " .. tostring(res.status), windows = {} }
				elseif res and (res.status == 401 or res.status == 403) then
					entry = {
						id = id,
						label = meta.label,
						error = "HTTP " .. tostring(res.status) .. " (" .. words_of(opts).refused .. ")",
						windows = {},
					}
				elseif reason and reason ~= "unavailable" and reason ~= "denied" then
					entry = { id = id, label = meta.label, error = tostring(reason), windows = {} }
				end
			elseif id == "openrouter" then
				local res_key = deps.http({ connection = cfg.connection, url = "/api/v1/key" })
				local res_credits = deps.http({ connection = cfg.connection, url = "/api/v1/credits" })
				if res_key and res_key.status == 200 then
					local result, perr = check_openrouter(res_key, res_credits, now, words_of(opts))
					if result then
						result.id, result.label = id, meta.label
						entry = result
					else
						entry = { id = id, label = meta.label, error = perr or "unreadable response", windows = {} }
					end
				elseif res_key and (res_key.status == 401 or res_key.status == 403) then
					entry = {
						id = id,
						label = meta.label,
						error = "HTTP " .. tostring(res_key.status) .. " (" .. words_of(opts).refused .. ")",
						windows = {},
					}
				elseif res_key and res_key.status ~= 404 then
					-- Omit unknown/unconfigured providers quietly on non-auth errors.
				end
			elseif id == "moonshot" then
				local res = deps.http({ connection = cfg.connection, url = meta.url })
				if res and res.status == 200 then
					local result, perr = check_moonshot(res, cfg.currency)
					if result then
						result.id, result.label = id, meta.label
						entry = result
					else
						entry = { id = id, label = meta.label, error = perr or "unreadable response", windows = {} }
					end
				elseif res and (res.status == 401 or res.status == 403) then
					entry = {
						id = id,
						label = meta.label,
						error = "HTTP " .. tostring(res.status) .. " (" .. words_of(opts).refused .. ")",
						windows = {},
					}
				end
			end
			if entry then table.insert(out.providers, entry) end
		end
	end
	return out
end

return M
