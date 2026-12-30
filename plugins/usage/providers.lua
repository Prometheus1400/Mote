-- Provider checks for mote.usage, ported from pi-usage's provider modules.
-- Every network call goes through `mote.http.request` (passed in as `call.http`),
-- so Lua never reads a credential. Rust binds each connection's secret to its
-- origin, sets the auth header itself and refuses redirects.

local fmt = require("./format.lua")

local M = {}

local function round(n) return math.floor(n + 0.5) end

local function clamp(n, lo, hi)
	if n < lo then return lo end
	if n > hi then return hi end
	return n
end

local function to_number(value)
	if type(value) == "number" then
		if value == value and value ~= math.huge and value ~= -math.huge then return value end
		return nil
	end
	if type(value) ~= "string" then return nil end
	local s = value:gsub("%%", ""):match("^%s*(.-)%s*$")
	if s == "" then return nil end
	return tonumber(s)
end

M.to_number = to_number

---Days since 1970-01-01 from a civil date (Howard Hinnant's algorithm).
local function days_from_civil(y, m, d)
	y = (m <= 2) and (y - 1) or y
	local era = math.floor(y / 400)
	local yoe = y - era * 400
	local doy = math.floor((153 * (m + (m > 2 and -3 or 9)) + 2) / 5) + d - 1
	local doe = yoe * 365 + math.floor(yoe / 4) - math.floor(yoe / 100) + doy
	return era * 146097 + doe - 719468
end

local function civil_unix(y, m, d, hh, mm, ss) return days_from_civil(y, m, d) * 86400 + hh * 3600 + mm * 60 + ss end

local MONTHS =
	{ jan = 1, feb = 2, mar = 3, apr = 4, may = 5, jun = 6, jul = 7, aug = 8, sep = 9, oct = 10, nov = 11, dec = 12 }

---Parse an ISO 8601 timestamp or HTTP-date into unix seconds, or 0.
local function parse_date_string(s)
	local y, mo, d, hh, mm, ss, tz = s:match("^(%d%d%d%d)%-(%d%d)%-(%d%d)[Tt ](%d%d):(%d%d):(%d%d)%.?%d*([Zz%+%-].*)$")
	if y then
		local offset = 0
		tz = tz:gsub("%s+$", "")
		if tz ~= "Z" and tz ~= "z" and tz ~= "+00:00" and tz ~= "-00:00" then
			local sign, th, tm = tz:match("^([%+%-])(%d%d):?(%d?%d?)$")
			if not sign then return 0 end
			offset = (tonumber(th) * 3600 + tonumber(tm) * 60) * (sign == "-" and -1 or 1)
		end
		return civil_unix(tonumber(y), tonumber(mo), tonumber(d), tonumber(hh), tonumber(mm), tonumber(ss)) - offset
	end
	local mon, day, year, h2, m2, s2 = s:match("^%a+,%s+(%d+)%s+(%a+)%s+(%d+)%s+(%d+):(%d+):(%d+)")
	if mon then
		local mnum = MONTHS[mon:lower()]
		if not mnum then return 0 end
		return civil_unix(tonumber(year), mnum, tonumber(day), tonumber(h2), tonumber(m2), tonumber(s2))
	end
	return 0
end

function M.parse_reset_at(value)
	if type(value) == "number" then
		if value > 1e12 then return math.floor(value / 1000 + 0.5) end
		return value > 0 and math.floor(value + 0.5) or 0
	end
	if type(value) ~= "string" then return 0 end
	local trimmed = value:match("^%s*(.-)%s*$")
	if trimmed == "" then return 0 end
	local n = tonumber(trimmed)
	if n and n > 0 then
		if n > 1e12 then return math.floor(n / 1000 + 0.5) end
		return math.floor(n + 0.5)
	end
	return parse_date_string(trimmed)
end

function M.parse_retry_after(value)
	if type(value) == "number" then return math.max(0, round(value)) end
	if type(value) ~= "string" or value == "" then return 0 end
	local seconds = tonumber(value)
	if seconds then return math.max(0, round(seconds)) end
	local ts = parse_date_string(value)
	if ts > 0 then return math.max(0, round(ts - os.time())) end
	return 0
end

function M.header(headers, name)
	if not headers then return nil end
	local lower = name:lower()
	if headers[lower] ~= nil then return headers[lower] end
	for k, v in pairs(headers) do
		if tostring(k):lower() == lower then return v end
	end
	return nil
end

function M.has_prefix(headers, prefix)
	local lower = prefix:lower()
	for k in pairs(headers or {}) do
		if tostring(k):lower():sub(1, #lower) == lower then return true end
	end
	return false
end

local function first_number(headers, names)
	for _, name in ipairs(names) do
		local raw = M.header(headers, name)
		if raw ~= nil and raw ~= "" then
			local n = to_number(raw)
			if n ~= nil then return n end
		end
	end
	return nil
end

local function first_string(headers, names)
	for _, name in ipairs(names) do
		local raw = M.header(headers, name)
		if raw ~= nil then return raw end
	end
	return nil
end

local function first_for_prefixes(headers, prefixes, suffix)
	for _, prefix in ipairs(prefixes) do
		local v = M.header(headers, "x-" .. prefix .. "-" .. suffix)
		if v ~= nil then return v end
	end
	return nil
end

local VALID_STATUS = { available = true, rate_limited = true, credits_error = true, error = true, no_key = true }

local function reset_fields(reset_at, reset_after_seconds)
	local ra, raff
	if reset_at and reset_at > 0 then
		ra = reset_at
		raff = math.max(0, reset_at - os.time())
	end
	if raff == nil and reset_after_seconds then raff = math.max(0, reset_after_seconds) end
	return ra, raff
end

M.parse_quota_window = function(headers, prefixes, kind)
	local function names(metric)
		local out = {}
		for _, p in ipairs(prefixes) do
			out[#out + 1] = "x-" .. p .. "-" .. kind .. "-" .. metric
			out[#out + 1] = "x-" .. p .. "-quota-" .. kind .. "-" .. metric
		end
		return out
	end
	local used = first_number(headers, names("used-percent"))
	local remaining = first_number(headers, names("remaining-percent"))
	local reset_after = first_number(headers, names("reset-after-seconds"))
	if reset_after == nil then reset_after = first_number(headers, names("reset-after")) end
	local reset_at = M.parse_reset_at(first_string(headers, names("reset-at")))
	if used == nil and remaining == nil and reset_after == nil and reset_at <= 0 then return nil, false end
	if remaining == nil and used ~= nil then remaining = 100 - used end
	return {
		used_percent = used ~= nil and fmt.clamp_percent(used) or nil,
		remaining_percent = remaining ~= nil and fmt.clamp_percent(remaining) or nil,
		reset_after_seconds = reset_after ~= nil and math.max(0, round(reset_after)) or nil,
		reset_at = reset_at > 0 and reset_at or nil,
	},
		true
end

local function retry_fields(limited, retry_after, previous)
	if not limited then return nil, nil end
	if retry_after and retry_after > 0 then return retry_after, os.time() + retry_after end
	return previous and previous.retry_after_seconds or nil, previous and previous.retry_reset_at or nil
end

local function parse_subscription_headers(cfg, headers, status, model_id, now)
	local prefixes = cfg.prefixes or { cfg.provider }
	local has_provider = false
	for _, p in ipairs(prefixes) do
		if M.has_prefix(headers, "x-" .. p .. "-") then has_provider = true end
	end
	local status_header = first_for_prefixes(headers, prefixes, "status")
	local header_status = status_header and VALID_STATUS[status_header] and status_header or nil
	local response_model = first_for_prefixes(headers, prefixes, "model") or model_id
	local retry_after = M.parse_retry_after(M.header(headers, "retry-after"))
	local rolling, has_r = M.parse_quota_window(headers, prefixes, "rolling")
	local weekly, has_w = M.parse_quota_window(headers, prefixes, "weekly")
	local monthly, has_m = M.parse_quota_window(headers, prefixes, "monthly")
	local has_quota = has_r or has_w or has_m
	local has_signal = has_provider or has_quota or status == 429 or status == 402
	if not has_signal and not (status >= 200 and status < 300 and response_model ~= nil) then return nil end

	local st = header_status
		or (
			status == 429 and "rate_limited"
			or status == 402 and "credits_error"
			or status >= 400 and "error"
			or "available"
		)
	local available = st == "available"
	local limited = st == "rate_limited" or st == "credits_error"
	return {
		provider = cfg.provider,
		label = cfg.label,
		short_label = cfg.short_label,
		available = available,
		status = st,
		quota_source = has_quota and "response headers" or nil,
		rolling = rolling,
		weekly = weekly,
		monthly = monthly,
		retry_after_seconds = limited and (retry_after > 0 and retry_after or nil) or nil,
		retry_reset_at = limited and retry_after > 0 and (now + retry_after) or nil,
		error_message = limited
				and (retry_after > 0 and ("Rate limited; retry after " .. retry_after .. "s") or (st == "credits_error" and "Quota exhausted" or "Rate limited"))
			or st == "error" and ("HTTP " .. tostring(status))
			or nil,
		_response_model = response_model,
		_source = "headers",
	},
		has_quota
end

M.is_model_unavailable = function(message)
	local s = message:lower()
	return s:find("model") ~= nil
			and (s:find("disabled", 1, true) ~= nil or s:find("not found", 1, true) ~= nil or s:find(
				"unsupported",
				1,
				true
			) ~= nil or s:find("unavailable", 1, true) ~= nil or s:find("not available", 1, true) ~= nil or s:find(
				"does not exist",
				1,
				true
			) ~= nil or s:find("invalid", 1, true) ~= nil or s:find("not enabled", 1, true) ~= nil or s:find(
				"not authorized",
				1,
				true
			) ~= nil)
		or s:find("unsupported model", 1, true) ~= nil
		or s:find("disabled model", 1, true) ~= nil
end

M.is_quota_message = function(message)
	local s = message:lower()
	if s:find("error from provider", 1, true) then return false end
	local patterns = {
		"insufficient.-credit",
		"insufficient.-balance",
		"insufficient.-fund",
		"balance.-insufficient",
		"credits? exhausted",
		"quota",
		"usage limit",
		"too many requests",
		"subscription.-%a*limit",
		"limit.-exceeded",
		"exceeded.-limit",
		"rate limit",
	}
	for _, pat in ipairs(patterns) do
		if s:match(pat) then return true end
	end
	return false
end

local function is_credits_message(message)
	local s = message:lower()
	return s:find("credit", 1, true) ~= nil
		or s:find("balance", 1, true) ~= nil
		or s:find("quota exhausted", 1, true) ~= nil
end

local function error_message_from_body(decode, body, status)
	if body and body ~= "" then
		local data = decode(body)
		if type(data) == "table" then
			local err = data.error
			if type(err) == "table" and type(err.message) == "string" then return err.message end
			if type(err) == "string" then return err end
			if type(data.message) == "string" then return data.message end
		end
		return body
	end
	return "HTTP " .. tostring(status)
end

local function classify_no_key_err(message)
	local s = tostring(message):lower()
	return s:find("no credential", 1, true) ~= nil or s:find("no connection named", 1, true) ~= nil
end

---Call `http` safely. Returns `res` on HTTP response, or nil, kind, message.
local function call_http(http, spec)
	local ok, res = pcall(http, spec)
	if not ok then
		local msg = tostring(res)
		if msg:find("the request was cancelled", 1, true) then return nil, "cancelled", msg end
		if classify_no_key_err(msg) then return nil, "no_key", msg end
		return nil, "error", msg
	end
	return res, nil, nil
end

local function make_probe_body(model)
	if model.api == "anthropic-messages" then
		return {
			model = model.id,
			messages = { { role = "user", content = "Reply with exactly: ok" } },
			max_tokens = 1,
			stream = false,
		}
	elseif model.api == "openai-responses" then
		return {
			model = model.id,
			input = "Reply with exactly: ok",
			max_output_tokens = 1,
			stream = false,
			store = false,
		}
	end
	return {
		model = model.id,
		messages = { { role = "user", content = "Reply with exactly: ok" } },
		max_tokens = 1,
		stream = false,
	}
end

---Generic one-token model probe loop, following pi-usage probeProviderUsage.
local function probe_models(ctx, cfg, models, parse_headers)
	local checked = 0
	local last_unavailable
	local base = {
		provider = cfg.provider,
		label = cfg.label,
		short_label = cfg.short_label,
		available = false,
		status = "error",
	}
	local total = #models
	local function build(extra, model)
		local out = {}
		for k, v in pairs(base) do
			out[k] = v
		end
		for k, v in pairs(extra or {}) do
			if v ~= nil then out[k] = v end
		end
		out.checked_models = checked
		out.total_models = total
		out.source = "probe"
		if model then
			if out.available then out.working_model = model.id end
			if out.status == "rate_limited" or out.status == "credits_error" then out.rate_limited_model = model.id end
		end
		return out
	end

	for _, model in ipairs(models) do
		checked = checked + 1
		local headers = { accept = "application/json", ["content-type"] = "application/json" }
		if model.api == "anthropic-messages" then headers["anthropic-version"] = "2023-06-01" end
		local body = model.body and ctx.encode(model.body) or ctx.encode(make_probe_body(model))
		local res, kind, err_msg = call_http(ctx.http, {
			connection = cfg.connection,
			method = "POST",
			url = model.url,
			headers = headers,
			body = body,
			timeout_ms = ctx.timeout_ms,
		})
		if kind == "cancelled" then return { provider = cfg.provider, status = "no_key", _cancelled = true } end
		if not res then
			if kind == "no_key" then
				return {
					provider = cfg.provider,
					label = cfg.label,
					short_label = cfg.short_label,
					available = false,
					status = "no_key",
				}
			end
			return build({
				status = "error",
				error_message = fmt.sanitize(err_msg, 180),
				error = fmt.sanitize(err_msg, 180),
			})
		end
		local parsed = parse_headers and parse_headers(res.headers, res.status, model.id, ctx.now)
		if res.status >= 200 and res.status < 300 then
			local fallback = { available = true, status = "available" }
			if parsed then
				parsed.available = parsed.available ~= nil and parsed.available or true
				parsed.working_model = parsed.working_model or model.id
			end
			return build(parsed or fallback, model)
		end
		local message = error_message_from_body(ctx.decode, res.body, res.status)
		local short_message = fmt.sanitize(message, 180) or ("HTTP " .. res.status)
		local classified
		if cfg.classify_error then
			classified = cfg.classify_error(res.status, message)
		elseif M.is_model_unavailable(message) then
			classified = "unavailable"
		elseif res.status == 429 or res.status == 402 or M.is_quota_message(message) then
			if res.status == 402 or is_credits_message(message) then
				classified = "credits_error"
			else
				classified = "rate_limited"
			end
		else
			classified = "failed"
		end
		if classified == "unavailable" then
			last_unavailable = model.id .. ": " .. short_message
		elseif classified == "failed" then
			local extra = { available = false, status = "error", error_message = model.id .. ": " .. short_message }
			if parsed then
				for k, v in pairs(parsed) do
					extra[k] = v
				end
			end
			extra.available = false
			extra.status = "error"
			extra.error_message = model.id .. ": " .. short_message
			return build(extra, model)
		else
			local extra =
				{ available = false, status = classified, error_message = short_message, error = short_message }
			if parsed then
				for k, v in pairs(parsed) do
					if extra[k] == nil then extra[k] = v end
				end
			end
			local out = build(extra, model)
			out.working_model = nil
			return out
		end
	end
	local suffix = last_unavailable and (" Last: " .. last_unavailable) or ""
	local msg = "No " .. cfg.label .. " probe models were available." .. suffix
	return build({ status = "error", error_message = msg, error = msg })
end

-- ---------------------------------------------------------------------------
-- Dedicated quota API parsers (Kimi, Z.AI / BigModel)
-- ---------------------------------------------------------------------------

local TIME_UNIT_MINUTES =
	{ TIME_UNIT_MINUTE = 1, TIME_UNIT_HOUR = 60, TIME_UNIT_DAY = 1440, TIME_UNIT_WEEK = 10080, TIME_UNIT_MONTH = 43200 }

local function kimi_window(detail, now)
	if type(detail) ~= "table" then return nil end
	local limit = to_number(detail.limit)
	local used = to_number(detail.used)
	local remaining = to_number(detail.remaining)
	if used == nil and limit and remaining then used = limit - remaining end
	if remaining == nil and limit and used then remaining = limit - used end
	local used_percent, remaining_percent
	if limit and limit > 0 then
		if used ~= nil then used_percent = fmt.clamp_percent(used / limit * 100) end
		if remaining ~= nil then remaining_percent = fmt.clamp_percent(remaining / limit * 100) end
	elseif detail.remaining_percent ~= nil or detail.used_percent ~= nil then
		used_percent = to_number(detail.used_percent)
		remaining_percent = to_number(detail.remaining_percent)
	end
	if used_percent == nil and remaining_percent == nil then return nil end
	local reset_at = M.parse_reset_at(detail.resetTime or detail.reset_time)
	return {
		used_percent = used_percent or fmt.clamp_percent(100 - (remaining_percent or 0)),
		remaining_percent = remaining_percent or fmt.clamp_percent(100 - (used_percent or 0)),
		reset_at = reset_at > 0 and reset_at or nil,
	}
end

function M.parse_kimi_usage(payload)
	if type(payload) ~= "table" then return nil end
	local windows = {}
	if payload.usage then windows.weekly = kimi_window(payload.usage) end
	local limits = payload.limits
	if type(limits) == "table" then
		for _, item in ipairs(limits) do
			local window = type(item) == "table" and item.window or nil
			local duration = window and to_number(window.duration)
			local unit = window and window.timeUnit
			local minutes = duration
				and (
						TIME_UNIT_MINUTES[unit]
						or (unit == "MINUTE" and 1 or unit == "HOUR" and 60 or unit == "DAY" and 1440)
					)
					* duration
			local w = kimi_window(item.detail or item)
			if w and minutes then
				if minutes <= 1440 and not windows.rolling then
					windows.rolling = w
				elseif minutes <= 11520 and not windows.weekly then
					windows.weekly = w
				elseif not windows.monthly then
					windows.monthly = w
				end
			end
		end
	end
	if not windows.rolling and not windows.weekly and not windows.monthly then return nil end
	return windows
end

function M.parse_zai_usage(payload)
	if type(payload) ~= "table" or type(payload.data) ~= "table" then return nil end
	local data = payload.data
	local limits = type(data.limits) == "table" and data.limits or {}
	local token_limits = {}
	for _, item in ipairs(limits) do
		if type(item) == "table" and item.type == "TOKENS_LIMIT" then
			local pct = to_number(item.percentage)
			if pct ~= nil then
				local reset_at = M.parse_reset_at(item.nextResetTime)
				token_limits[#token_limits + 1] = {
					used_percent = fmt.clamp_percent(pct),
					remaining_percent = fmt.clamp_percent(100 - pct),
					reset_at = reset_at > 0 and reset_at or nil,
					_sort = reset_at,
				}
			end
		end
	end
	table.sort(token_limits, function(a, b) return a._sort < b._sort end)
	local plan = type(data.level) == "string" and data.level ~= "" and data.level or nil
	return { rolling = token_limits[1], weekly = token_limits[2] }, plan
end

local function subscription_usage_from_windows(cfg, windows, plan)
	local exhausted = false
	for _, w in ipairs({ windows.rolling, windows.weekly, windows.monthly }) do
		if w and ((w.used_percent or 0) >= 100 or (w.remaining_percent or 100) <= 0) then exhausted = true end
	end
	return {
		provider = cfg.provider,
		label = cfg.label,
		short_label = cfg.short_label,
		available = not exhausted,
		status = exhausted and "rate_limited" or "available",
		quota_source = "usage api",
		plan = plan,
		rolling = windows.rolling,
		weekly = windows.weekly,
		monthly = windows.monthly,
		source = "usage_api",
	}
end

local function check_subscription(ctx, cfg)
	-- Dedicated quota endpoint first: no model request, no billed tokens.
	local usage_api_error
	if cfg.usage_api then
		local headers = { accept = "application/json" }
		local res, kind, err_msg = call_http(ctx.http, {
			connection = cfg.connection,
			method = "GET",
			url = cfg.usage_api.url,
			headers = headers,
			timeout_ms = ctx.timeout_ms,
		})
		if kind == "cancelled" then return { status = "no_key", _cancelled = true } end
		if kind == "no_key" then return { status = "no_key" } end
		if not res then
			usage_api_error = err_msg
		elseif res.status >= 200 and res.status < 300 then
			local payload = ctx.decode(res.body)
			local windows, plan
			if cfg.usage_api.parse == M.parse_zai_usage then
				windows, plan = M.parse_zai_usage(payload)
			elseif payload ~= nil and cfg.usage_api.parse then
				windows = cfg.usage_api.parse(payload)
				if cfg.usage_api.plan then plan = cfg.usage_api.plan(payload) end
			end
			if windows then return subscription_usage_from_windows(cfg, windows, plan) end
			usage_api_error = cfg.label .. " usage API: no usage windows"
		else
			usage_api_error = cfg.label
				.. " usage API: "
				.. (
					fmt.sanitize(error_message_from_body(ctx.decode, res.body, res.status), 120)
					or ("HTTP " .. res.status)
				)
		end
	end

	local parsed_headers = cfg.no_header_parse and nil
		or function(headers, status, model_id, now)
			local u = parse_subscription_headers(cfg, headers, status, model_id, now)
			if u then u._response_model = nil end
			return u
		end
	local result = probe_models(ctx, cfg, cfg.models or {}, parsed_headers)
	if usage_api_error and result.status == "error" then
		local prev = result.error_message or result.error or "failed"
		local merged = fmt.sanitize(usage_api_error, 180) .. "; fallback probe: " .. prev
		result.error_message = merged
		result.error = merged
	end
	return result
end

M.check_subscription = check_subscription

-- ---------------------------------------------------------------------------
-- Built-in checks: ChatGPT/Codex, Anthropic, OpenCode Go, OpenRouter, DeepSeek,
-- Moonshot, MiniMax and GitHub Copilot.
-- ---------------------------------------------------------------------------

local function codex_window(w)
	if type(w) ~= "table" then return nil, nil, nil, nil end
	local used = to_number(w.used_percent)
	local minutes = to_number(w.limit_window_seconds)
	if minutes then minutes = math.floor(minutes / 60) end
	local after = to_number(w.reset_after_seconds)
	local reset_at = to_number(w.reset_at)
	if not reset_at and after then reset_at = os.time() + after end
	return used, minutes, reset_at, after
end

local function parse_codex_payload(payload)
	if type(payload) ~= "table" then return nil end
	local rl = type(payload.rate_limit) == "table" and payload.rate_limit or {}
	local p_used, p_min, p_at, p_after = codex_window(rl.primary_window)
	local s_used, s_min, s_at, s_after = codex_window(rl.secondary_window)
	local review = type(payload.code_review_rate_limit) == "table" and payload.code_review_rate_limit.primary_window
		or nil
	local cr_used, _, cr_at, cr_after = codex_window(review)
	local credits = type(payload.credits) == "table" and payload.credits or {}
	if p_used == nil and s_used == nil and not rl.limit_reached then return nil end
	return {
		plan_type = type(payload.plan_type) == "string" and payload.plan_type or "unknown",
		active_limit = type(payload.active_limit) == "string" and payload.active_limit
			or (type(rl.active_limit) == "string" and rl.active_limit or "unknown"),
		rate_limited = rl.limit_reached == true,
		primary_used_percent = p_used,
		primary_window_minutes = p_min,
		primary_reset_at = p_at,
		primary_reset_after_seconds = p_after,
		secondary_used_percent = s_used,
		secondary_window_minutes = s_min,
		secondary_reset_at = s_at,
		secondary_reset_after_seconds = s_after,
		code_review_used_percent = cr_used,
		code_review_reset_at = cr_at,
		code_review_reset_after_seconds = cr_after,
		credits_has_credits = credits.has_credits == true,
		credits_balance = credits.balance ~= nil and tostring(credits.balance) or nil,
	}
end

local function codex_headers_parse(headers, status, now)
	if not M.has_prefix(headers, "x-codex-") and status ~= 429 then return nil end
	local function num(name) return to_number(M.header(headers, name)) end
	local function bool(name)
		local v = M.header(headers, name)
		return type(v) == "string" and v:lower() == "true"
	end
	local p_after = num("x-codex-primary-reset-after-seconds")
	local s_after = num("x-codex-secondary-reset-after-seconds")
	local cr_after = num("x-codex-code-review-reset-after-seconds")
	if p_after == nil and status == 429 then
		local retry = M.parse_retry_after(M.header(headers, "retry-after"))
		if retry > 0 then p_after = retry end
	end
	local p_at = num("x-codex-primary-reset-at")
	local s_at = num("x-codex-secondary-reset-at")
	local cr_at = num("x-codex-code-review-reset-at")
	if not p_at and p_after then p_at = now + p_after end
	if not s_at and s_after then s_at = now + s_after end
	if not cr_at and cr_after then cr_at = now + cr_after end
	return {
		plan_type = M.header(headers, "x-codex-plan-type"),
		active_limit = M.header(headers, "x-codex-active-limit"),
		primary_used_percent = num("x-codex-primary-used-percent"),
		secondary_used_percent = num("x-codex-secondary-used-percent"),
		code_review_used_percent = num("x-codex-code-review-used-percent"),
		primary_window_minutes = num("x-codex-primary-window-minutes"),
		secondary_window_minutes = num("x-codex-secondary-window-minutes"),
		code_review_window_minutes = num("x-codex-code-review-window-minutes"),
		primary_reset_at = p_at,
		secondary_reset_at = s_at,
		code_review_reset_at = cr_at,
		primary_reset_after_seconds = p_after,
		secondary_reset_after_seconds = s_after,
		code_review_reset_after_seconds = cr_after,
		primary_over_secondary_limit_percent = num("x-codex-primary-over-secondary-limit-percent"),
		credits_has_credits = bool("x-codex-credits-has-credits"),
		credits_balance = M.header(headers, "x-codex-credits-balance"),
	}
end

local function check_chatgpt(ctx, cfg, provider_opts)
	local connection = (provider_opts and provider_opts.connection) or "chatgpt"
	local usage_url = (provider_opts and provider_opts.usage_url) or "https://chatgpt.com/backend-api/wham/usage"
	local res, kind, err_msg = call_http(ctx.http, {
		connection = connection,
		method = "GET",
		url = usage_url,
		headers = { accept = "application/json" },
		timeout_ms = ctx.timeout_ms,
	})
	if kind == "cancelled" then return { status = "no_key", _cancelled = true } end
	if kind == "no_key" then return nil end
	if res and res.status >= 200 and res.status < 300 then
		local parsed = parse_codex_payload(ctx.decode(res.body))
		if parsed then
			parsed.source = "usage_api"
			parsed.auth_type = "oauth"
			return parsed
		end
	end

	local api_error = res and ("HTTP " .. tostring(res.status)) or fmt.sanitize(err_msg, 120)
	local probe_url = (provider_opts and provider_opts.probe_url) or "https://chatgpt.com/backend-api/codex/responses"
	local probe_model = (provider_opts and provider_opts.probe_model) or "gpt-5.4-mini"
	local pres, pkind, perr = call_http(ctx.http, {
		connection = connection,
		method = "POST",
		url = probe_url,
		headers = {
			["OpenAI-Beta"] = "responses=experimental",
			accept = "text/event-stream",
			originator = "pi-usage",
		},
		body = ctx.encode({
			model = probe_model,
			instructions = "Reply with just: ok",
			input = { { type = "message", role = "user", content = "hi" } },
			store = false,
			stream = true,
		}),
		timeout_ms = ctx.timeout_ms,
	})
	if pkind == "cancelled" then return { status = "no_key", _cancelled = true } end
	if pkind == "no_key" then return nil end
	if not pres then
		return { plan_type = "unknown", active_limit = "unknown", rate_limited = false, error = fmt.sanitize(perr, 180) }
	end
	local parsed = codex_headers_parse(pres.headers, pres.status, ctx.now) or {}
	parsed.source = "probe"
	parsed.auth_type = "oauth"
	parsed.plan_type = parsed.plan_type or "unknown"
	parsed.active_limit = parsed.active_limit or "unknown"
	if pres.status == 429 then
		parsed.rate_limited = true
		local data = ctx.decode(pres.body)
		local resets_at = type(data) == "table" and type(data.error) == "table" and to_number(data.error.resets_at)
		if resets_at and resets_at > 0 then parsed.primary_reset_at = resets_at end
	elseif pres.status < 200 or pres.status >= 300 then
		parsed.rate_limited = false
		parsed.error = fmt.sanitize(
			api_error and ("Usage endpoint " .. api_error .. "; probe HTTP " .. pres.status) or ("HTTP " .. pres.status),
			180
		)
		return parsed
	end
	parsed.rate_limited = parsed.rate_limited
		or (parsed.primary_used_percent ~= nil and parsed.primary_used_percent >= 100)
	return parsed
end

local ANTHROPIC_PROBE_MODELS =
	{ "claude-haiku-4-5", "claude-sonnet-4-5", "claude-sonnet-4-0", "claude-3-5-haiku-latest" }

local function anthropic_window(headers, key)
	local util = to_number(M.header(headers, "anthropic-ratelimit-unified-" .. key .. "-utilization"))
	if util == nil then return nil end
	local reset_at = M.parse_reset_at(M.header(headers, "anthropic-ratelimit-unified-" .. key .. "-reset"))
	return {
		used_percent = fmt.clamp_percent(util * 100),
		reset_at = reset_at > 0 and reset_at or nil,
		reset_after_seconds = reset_at > 0 and math.max(0, reset_at - os.time()) or nil,
		status = M.header(headers, "anthropic-ratelimit-unified-" .. key .. "-status"),
	}
end

local function anthropic_headers_parse(headers, status, model_id, now)
	if not M.has_prefix(headers, "anthropic-ratelimit-unified-") and status ~= 429 and status ~= 402 then return nil end
	local five_hour = anthropic_window(headers, "5h")
	local weekly = anthropic_window(headers, "7d")
	local overall = M.header(headers, "anthropic-ratelimit-unified-status")
	local rejected = status == 429
		or overall == "rejected"
		or (five_hour and five_hour.status == "rejected")
		or (weekly and weekly.status == "rejected")
		or (five_hour and (five_hour.used_percent or 0) >= 100)
		or (weekly and (weekly.used_percent or 0) >= 100)
	local st = rejected and "rate_limited"
		or status == 402 and "credits_error"
		or status >= 400 and "error"
		or "available"
	local retry_after = M.parse_retry_after(M.header(headers, "retry-after"))
	local limited = st == "rate_limited" or st == "credits_error"
	return {
		status = st,
		available = st == "available",
		five_hour = five_hour and {
			used_percent = five_hour.used_percent,
			reset_at = five_hour.reset_at,
			reset_after_seconds = five_hour.reset_after_seconds,
		} or nil,
		weekly = weekly and {
			used_percent = weekly.used_percent,
			reset_at = weekly.reset_at,
			reset_after_seconds = weekly.reset_after_seconds,
		} or nil,
		working_model = st == "available" and model_id or nil,
		rate_limited_model = limited and model_id or nil,
		retry_after_seconds = limited and retry_after > 0 and retry_after or nil,
		retry_reset_at = limited and retry_after > 0 and (now + retry_after) or nil,
		error_message = limited
				and (retry_after > 0 and ("Rate limited; retry after " .. retry_after .. "s") or "Rate limited")
			or (st == "error" and ("HTTP " .. status) or nil),
	}
end

local function check_anthropic(ctx, cfg, provider_opts)
	local connection = (provider_opts and provider_opts.connection) or "anthropic"
	-- Try Claude Pro/Max OAuth usage endpoint when the token is OAuth (Rust sets Bearer for sk-ant-oat keys).
	if not (provider_opts and provider_opts.oauth_usage == false) then
		local usage_url = (provider_opts and provider_opts.usage_url) or "https://api.anthropic.com/api/oauth/usage"
		local res, kind = call_http(ctx.http, {
			connection = connection,
			method = "GET",
			url = usage_url,
			headers = {
				["anthropic-beta"] = "claude-code-20250219,oauth-2025-04-20",
				["anthropic-version"] = "2023-06-01",
				["user-agent"] = "claude-cli/2.1.75",
				["x-app"] = "cli",
				accept = "application/json",
			},
			timeout_ms = ctx.timeout_ms,
		})
		if kind == "cancelled" then return { status = "no_key", _cancelled = true } end
		if kind == "no_key" then return { status = "no_key" } end
		if res and res.status >= 200 and res.status < 300 then
			local payload = ctx.decode(res.body)
			if type(payload) == "table" then
				local five, seven = payload.five_hour, payload.seven_day
				local function parse_w(w)
					if type(w) ~= "table" then return nil end
					local u = to_number(w.utilization)
					if u == nil then return nil end
					local ra = M.parse_reset_at(w.resets_at)
					return { used_percent = fmt.clamp_percent(u), reset_at = ra > 0 and ra or nil }
				end
				local f, s = parse_w(five), parse_w(seven)
				if f or s then
					local limited = (f and f.used_percent >= 100) or (s and s.used_percent >= 100)
					return {
						auth_type = "oauth",
						status = limited and "rate_limited" or "available",
						available = not limited,
						five_hour = f,
						weekly = s,
						source = "usage_api",
					}
				end
			end
		end
	end

	local base_url = (provider_opts and provider_opts.base_url) or "https://api.anthropic.com"
	local models = {}
	local preferred = provider_opts and provider_opts.probe_model
	local ids = {}
	if preferred then ids[#ids + 1] = preferred end
	for _, m in ipairs(ANTHROPIC_PROBE_MODELS) do
		if m ~= preferred then ids[#ids + 1] = m end
	end
	for _, id in ipairs(ids) do
		models[#models + 1] = { id = id, api = "anthropic-messages", url = base_url:gsub("/+$", "") .. "/v1/messages" }
	end
	local sub_cfg = {
		provider = "anthropic",
		label = "Anthropic",
		short_label = "Claude",
		connection = connection,
		classify_error = function(status, message)
			if M.is_model_unavailable(message) then return "unavailable" end
			if status == 429 or status == 402 or M.is_quota_message(message) then
				return status == 402 and "credits_error" or "rate_limited"
			end
			return "failed"
		end,
	}
	local result = probe_models(ctx, sub_cfg, models, anthropic_headers_parse)
	if result._cancelled then return result end
	result.auth_type = (provider_opts and provider_opts.auth_type) or "api_key"
	result.provider = "anthropic"
	result.label = "Anthropic"
	result.short_label = "Claude"
	return result
end

local function make_models(base, specs)
	local models = {}
	local clean = base:gsub("/+$", "")
	for _, s in ipairs(specs) do
		local id, api = s[1], s[2]
		local leaf = api == "anthropic-messages" and "messages"
			or api == "openai-responses" and "responses"
			or "chat/completions"
		models[#models + 1] = { id = id, api = api, url = clean .. "/" .. leaf }
	end
	return models
end

local GO_SPECS = {
	{ "qwen3.5-plus", "openai-chat" },
	{ "minimax-m2.5", "anthropic-messages" },
	{ "minimax-m2.7", "anthropic-messages" },
	{ "qwen3.6-plus", "openai-chat" },
	{ "mimo-v2-omni", "openai-chat" },
	{ "kimi-k2.5", "openai-chat" },
	{ "glm-5", "openai-chat" },
	{ "kimi-k2.6", "openai-chat" },
	{ "mimo-v2-pro", "openai-chat" },
	{ "glm-5.1", "openai-chat" },
}

local function subscription_configs(connection, base_override)
	return {
		go = {
			provider = "opencode-go",
			label = "OpenCode Go",
			short_label = "Go",
			connection = connection or "opencode-go",
			prefixes = { "opencode-go", "opencode" },
			models = make_models(base_override or "https://opencode.ai/zen/go/v1", GO_SPECS),
		},
		opencode = {
			provider = "opencode",
			label = "OpenCode Zen",
			short_label = "Zen",
			connection = connection or "opencode",
			prefixes = { "opencode" },
			models = make_models(base_override or "https://opencode.ai/zen/v1", {
				{ "big-pickle", "openai-chat" },
				{ "deepseek-v4-flash-free", "openai-chat" },
				{ "gpt-5-nano", "openai-responses" },
				{ "claude-haiku-4-5", "anthropic-messages" },
			}),
		},
		["kimi-coding"] = {
			provider = "kimi-coding",
			label = "Kimi for Coding",
			short_label = "Kimi",
			connection = connection or "kimi-coding",
			prefixes = { "kimi-coding", "kimi" },
			usage_api = { url = "https://api.kimi.com/coding/v1/usages", parse = M.parse_kimi_usage },
			models = make_models(base_override or "https://api.kimi.com/coding/v1", {
				{ "k2p7", "anthropic-messages" },
				{ "kimi-for-coding", "anthropic-messages" },
				{ "kimi-k2-thinking", "anthropic-messages" },
			}),
		},
		zai = {
			provider = "zai",
			label = "Z.AI",
			short_label = "Z.AI",
			connection = connection or "zai",
			prefixes = { "zai" },
			usage_api = {
				url = "https://api.z.ai/api/monitor/usage/quota/limit",
				auth_header = "raw",
				parse = M.parse_zai_usage,
			},
			models = make_models(base_override or "https://api.z.ai/api/coding/paas/v4", {
				{ "glm-4.5-air", "openai-chat" },
				{ "glm-5-turbo", "openai-chat" },
				{ "glm-5.1", "openai-chat" },
			}),
		},
		["zai-coding-cn"] = {
			provider = "zai-coding-cn",
			label = "Z.AI Coding (CN)",
			short_label = "Z.AI CN",
			connection = connection or "zai-coding-cn",
			prefixes = { "zai-coding-cn", "zai" },
			usage_api = {
				url = "https://open.bigmodel.cn/api/monitor/usage/quota/limit",
				auth_header = "raw",
				parse = M.parse_zai_usage,
			},
			models = make_models(base_override or "https://open.bigmodel.cn/api/coding/paas/v4", {
				{ "glm-4.5-air", "openai-chat" },
				{ "glm-5-turbo", "openai-chat" },
				{ "glm-5.1", "openai-chat" },
			}),
		},
		["xiaomi-token-plan-ams"] = {
			provider = "xiaomi-token-plan-ams",
			label = "Xiaomi MiMo (AMS)",
			short_label = "Xiaomi AMS",
			connection = connection or "xiaomi-token-plan-ams",
			prefixes = { "xiaomi-token-plan-ams", "xiaomi" },
			models = make_models(base_override or "https://token-plan-ams.xiaomimimo.com/v1", {
				{ "mimo-v2-omni", "openai-chat" },
				{ "mimo-v2.5", "openai-chat" },
				{ "mimo-v2-pro", "openai-chat" },
			}),
		},
		["xiaomi-token-plan-cn"] = {
			provider = "xiaomi-token-plan-cn",
			label = "Xiaomi MiMo (CN)",
			short_label = "Xiaomi CN",
			connection = connection or "xiaomi-token-plan-cn",
			prefixes = { "xiaomi-token-plan-cn", "xiaomi" },
			models = make_models(base_override or "https://token-plan-cn.xiaomimimo.com/v1", {
				{ "mimo-v2-omni", "openai-chat" },
				{ "mimo-v2.5", "openai-chat" },
				{ "mimo-v2-pro", "openai-chat" },
			}),
		},
		["xiaomi-token-plan-sgp"] = {
			provider = "xiaomi-token-plan-sgp",
			label = "Xiaomi MiMo (SGP)",
			short_label = "Xiaomi SGP",
			connection = connection or "xiaomi-token-plan-sgp",
			prefixes = { "xiaomi-token-plan-sgp", "xiaomi" },
			models = make_models(base_override or "https://token-plan-sgp.xiaomimimo.com/v1", {
				{ "mimo-v2-omni", "openai-chat" },
				{ "mimo-v2.5", "openai-chat" },
				{ "mimo-v2-pro", "openai-chat" },
			}),
		},
		["qwen-token-plan"] = {
			provider = "qwen-token-plan",
			label = "Qwen Token Plan",
			short_label = "Qwen",
			connection = connection or "qwen-token-plan",
			prefixes = { "qwen-token-plan", "qwen" },
			models = make_models(
				base_override or "https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1",
				{
					{ "qwen3.6-flash", "openai-chat" },
					{ "qwen3.8-flash", "openai-chat" },
					{ "qwen3.6-plus", "openai-chat" },
					{ "qwen3.7-plus", "openai-chat" },
					{ "qwen3.7-max", "openai-chat" },
					{ "qwen3.8-max", "openai-chat" },
				}
			),
		},
		["qwen-token-plan-cn"] = {
			provider = "qwen-token-plan-cn",
			label = "Qwen Token Plan (CN)",
			short_label = "Qwen CN",
			connection = connection or "qwen-token-plan-cn",
			prefixes = { "qwen-token-plan-cn", "qwen" },
			models = make_models(
				base_override or "https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1",
				{
					{ "qwen3.6-flash", "openai-chat" },
					{ "qwen3.8-flash", "openai-chat" },
					{ "qwen3.6-plus", "openai-chat" },
					{ "qwen3.7-plus", "openai-chat" },
					{ "qwen3.7-max", "openai-chat" },
					{ "qwen3.8-max", "openai-chat" },
				}
			),
		},
		["qwen-token-plan-individual"] = {
			provider = "qwen-token-plan-individual",
			label = "Qwen Token Plan (Individual)",
			short_label = "Qwen Ind",
			connection = connection or "qwen-token-plan-individual",
			prefixes = { "qwen-token-plan-individual", "qwen" },
			models = make_models(
				base_override or "https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1",
				{
					{ "qwen3.6-flash", "openai-chat" },
					{ "qwen3.8-flash", "openai-chat" },
					{ "qwen3.6-plus", "openai-chat" },
					{ "qwen3.7-plus", "openai-chat" },
					{ "qwen3.7-max", "openai-chat" },
					{ "qwen3.8-max", "openai-chat" },
				}
			),
		},
	}
end

local function check_openrouter(ctx, cfg)
	local key_res, kind, err_msg = call_http(ctx.http, {
		connection = cfg.connection,
		method = "GET",
		url = "https://openrouter.ai/api/v1/key",
		headers = { accept = "application/json" },
		timeout_ms = ctx.timeout_ms,
	})
	if kind == "cancelled" then return { status = "no_key", _cancelled = true } end
	if kind == "no_key" then return nil end
	local credits_res = call_http(ctx.http, {
		connection = cfg.connection,
		method = "GET",
		url = "https://openrouter.ai/api/v1/credits",
		headers = { accept = "application/json" },
		timeout_ms = ctx.timeout_ms,
	})
	if not key_res then return { error = fmt.sanitize(err_msg, 120) } end
	local now = ctx.now
	if key_res.status < 200 or key_res.status >= 300 then
		return { error = fmt.sanitize(error_message_from_body(ctx.decode, key_res.body, key_res.status), 120) }
	end
	local key_data = ctx.decode(key_res.body)
	key_data = type(key_data) == "table" and type(key_data.data) == "table" and key_data.data or nil
	if not key_data then return { error = "OpenRouter returned no key info" } end
	local out = {}
	local daily = to_number(key_data.usage_daily)
	if daily and daily >= 0 then
		out.daily_spend = daily
		-- Next UTC midnight.
		out.daily_reset_at = math.floor(now / 86400) * 86400 + 86400
	end
	local limit = to_number(key_data.limit)
	local remaining = to_number(key_data.limit_remaining)
	if limit and limit >= 0 then
		local used = remaining and (limit >= remaining and (limit - remaining) or limit) or nil
		local period = tostring(key_data.limit_reset or "monthly"):lower()
		local reset_at
		if period == "daily" or period == "day" then
			reset_at = math.floor(now / 86400) * 86400 + 86400
		elseif period == "weekly" or period == "week" then
			-- Next Monday 00:00 UTC: epoch day 0 (1970-01-01) was a Thursday, so (day + 3) % 7 == 0 on Monday.
			local day = math.floor(now / 86400)
			local days_until = (1 - ((day + 3) % 7)) % 7
			if days_until == 0 then days_until = 7 end
			reset_at = (day + days_until) * 86400
		else
			-- First of next UTC month.
			local t = os.date("!*t", now)
			local m, y = t.month + 1, t.year
			if m > 12 then
				m, y = 1, y + 1
			end
			reset_at = civil_unix(y, m, 1, 0, 0, 0)
		end
		out.budget = { limit = limit, used = used, reset_at = reset_at }
	end
	if credits_res and credits_res.status >= 200 and credits_res.status < 300 then
		local c = ctx.decode(credits_res.body)
		local data = type(c) == "table" and type(c.data) == "table" and c.data or {}
		local total_credits, total_usage = to_number(data.total_credits), to_number(data.total_usage)
		if total_credits and total_usage then out.credit_remaining = total_credits - total_usage end
	end
	return out
end

local function check_deepseek(ctx, cfg)
	local res, kind, err_msg = call_http(ctx.http, {
		connection = cfg.connection,
		method = "GET",
		url = "https://api.deepseek.com/user/balance",
		headers = { accept = "application/json" },
		timeout_ms = ctx.timeout_ms,
	})
	if kind == "cancelled" or kind == "no_key" then return nil end
	if not res then return { error = fmt.sanitize(err_msg, 120) } end
	if res.status < 200 or res.status >= 300 then
		return { error = fmt.sanitize(error_message_from_body(ctx.decode, res.body, res.status), 120) }
	end
	local payload = ctx.decode(res.body)
	local infos = type(payload) == "table" and payload.balance_infos
	if type(infos) ~= "table" then return { error = "DeepSeek returned no balance info" } end
	local chosen
	for _, info in ipairs(infos) do
		if type(info) == "table" and info.currency == "CNY" then
			chosen = info
			break
		end
		if type(info) == "table" then
			local amount = to_number(info.total_balance) or -math.huge
			local best = chosen and (to_number(chosen.total_balance) or -math.huge) or -math.huge
			if amount > best then chosen = info end
		end
	end
	if not chosen then return { error = "DeepSeek returned no balance info" } end
	return {
		amount = to_number(chosen.total_balance),
		currency = chosen.currency or "CNY",
		granted = to_number(chosen.granted_balance),
		topped_up = to_number(chosen.topped_up_balance),
		available = payload.is_available ~= false,
	}
end

local function check_moonshot(ctx, cfg, provider_opts)
	local cn = cfg.id == "moonshotai-cn"
	local url = (provider_opts and provider_opts.url)
		or (cn and "https://api.moonshot.cn/v1/users/me/balance" or "https://api.moonshot.ai/v1/users/me/balance")
	local res, kind, err_msg = call_http(ctx.http, {
		connection = cfg.connection,
		method = "GET",
		url = url,
		headers = { accept = "application/json" },
		timeout_ms = ctx.timeout_ms,
	})
	if kind == "cancelled" or kind == "no_key" then return nil end
	if not res then
		return {
			label = cfg.label,
			short_label = cfg.short_label,
			currency = cn and "CNY" or "USD",
			error = fmt.sanitize(err_msg, 120),
		}
	end
	local payload = ctx.decode(res.body)
	if
		res.status < 200
		or res.status >= 300
		or type(payload) ~= "table"
		or payload.status == false
		or (payload.code ~= nil and payload.code ~= 0)
	then
		return {
			label = cfg.label,
			short_label = cfg.short_label,
			currency = cn and "CNY" or "USD",
			error = fmt.sanitize(error_message_from_body(ctx.decode, res.body, res.status), 120),
		}
	end
	local data = type(payload.data) == "table" and payload.data or {}
	local avail = to_number(data.available_balance)
	return {
		label = cfg.label,
		short_label = cfg.short_label,
		currency = cn and "CNY" or "USD",
		available_balance = avail,
		voucher_balance = to_number(data.voucher_balance),
		cash_balance = to_number(data.cash_balance),
		available = avail ~= nil and avail > 0,
	}
end

local MINIMAX_AUTH_CODES = { [1003] = true, [1004] = true, [1016] = true, [2049] = true }

local function minimax_response_error(payload)
	if type(payload) ~= "table" then return "invalid response", false end
	local base = type(payload.base_resp) == "table" and payload.base_resp or nil
	if base and to_number(base.status_code) and to_number(base.status_code) ~= 0 then
		local code = to_number(base.status_code)
		return fmt.sanitize(base.status_msg or ("MiniMax status " .. code), 120) or "MiniMax error",
			MINIMAX_AUTH_CODES[code] == true or code == 2049
	end
	local code = to_number(payload.code)
	if code and code ~= 0 then
		return fmt.sanitize(payload.msg or payload.message or ("MiniMax code " .. code), 120),
			MINIMAX_AUTH_CODES[code] == true
	end
	return nil, false
end

local function minimax_window(row, prefix, end_key, remains_key, now)
	local status = to_number(row[prefix .. "status"])
	if status == 3 then return nil end
	local total = to_number(row[prefix .. "total_count"])
	local used_count = to_number(row[prefix .. "usage_count"])
	local used_pct = to_number(row[prefix .. "used_percent"])
	local rem_pct = to_number(row[prefix .. "remaining_percent"])
	local used, remaining
	if used_pct ~= nil then
		used = fmt.clamp_percent(used_pct)
		remaining = rem_pct ~= nil and fmt.clamp_percent(rem_pct) or fmt.clamp_percent(100 - used)
	elseif rem_pct ~= nil then
		remaining = fmt.clamp_percent(rem_pct)
		used = fmt.clamp_percent(100 - remaining)
	elseif total and total > 0 and used_count ~= nil then
		-- MiniMax's usage_count field is the remaining count when no percent is present.
		remaining = fmt.clamp_percent(used_count / total * 100)
		used = fmt.clamp_percent(100 - remaining)
	elseif status == 2 then
		used, remaining = 100, 0
	else
		return nil
	end
	if status == 2 then
		used, remaining = 100, 0
	end
	local reset_at = to_number(row[end_key])
	if reset_at and reset_at > 1e11 then reset_at = math.floor(reset_at / 1000) end
	if (not reset_at or reset_at == 0) and row[remains_key] then
		local rem_ms = to_number(row[remains_key])
		if rem_ms and rem_ms > 0 then reset_at = now + math.floor(rem_ms / 1000) end
	end
	return {
		used_percent = used,
		remaining_percent = remaining,
		reset_at = reset_at and reset_at > 0 and reset_at or nil,
	}
end

local function select_minimax_row(rows, preferred_model)
	if type(rows) ~= "table" or #rows == 0 then return nil end
	local function find(pred)
		for _, row in ipairs(rows) do
			if type(row) == "table" and pred(tostring(row.model_name or row.model or "")) then return row end
		end
		return nil
	end
	return (preferred_model and find(function(n) return n:lower() == preferred_model:lower() end))
		or find(function(n) return n:lower() == "general" end)
		or find(function(n) return n:lower():find("^minimax") ~= nil end)
		or find(
			function(n)
				return not n:lower():match("^video")
					and not n:lower():match("^image")
					and not n:lower():match("^speech")
					and not n:lower():match("^music")
			end
		)
		or rows[1]
end

local function check_minimax(ctx, cfg, provider_opts)
	local is_cn = cfg.id == "minimax-cn"
	local root = (provider_opts and provider_opts.base_url)
		or (is_cn and "https://api.minimaxi.com" or "https://api.minimax.io")
	root = root:gsub("/+$", "")
	local currency = is_cn and "CNY" or "USD"
	local label = is_cn and "MiniMax (CN)" or "MiniMax"
	local short = is_cn and "MiniMax CN" or "MiniMax"
	local preferred = (provider_opts and provider_opts.probe_model) or "MiniMax-M3.1-Flash"

	local kind_opt = provider_opts and provider_opts.kind
	local try_plan = kind_opt ~= "balance"
	local try_balance = kind_opt == "balance"
	local plan_usage

	if try_plan then
		local res, kind, err_msg = call_http(ctx.http, {
			connection = cfg.connection,
			method = "GET",
			url = root .. "/v1/token_plan/remains",
			headers = { accept = "application/json" },
			timeout_ms = ctx.timeout_ms,
		})
		if kind == "cancelled" then return { status = "no_key", _cancelled = true } end
		if kind == "no_key" then return nil end
		if res and res.status >= 200 and res.status < 300 then
			local payload = ctx.decode(res.body)
			local perr, auth_err = minimax_response_error(payload)
			if not perr and type(payload) == "table" then
				local row = select_minimax_row(
					type(payload.data) == "table" and payload.data.model_remains or payload.model_remains,
					preferred
				)
				if row then
					plan_usage = {
						kind = "token-plan",
						provider = cfg.id,
						label = label,
						short_label = short,
						status = "available",
						available = true,
						rolling = minimax_window(row, "current_interval_", "end_time", "remains_time", ctx.now),
						weekly = minimax_window(
							row,
							"current_weekly_",
							"weekly_end_time",
							"weekly_remains_time",
							ctx.now
						),
						source = "usage_api",
					}
					if
						(plan_usage.rolling and plan_usage.rolling.used_percent >= 100)
						or (plan_usage.weekly and plan_usage.weekly.used_percent >= 100)
					then
						plan_usage.status, plan_usage.available = "rate_limited", false
					end
					return plan_usage
				end
			elseif auth_err then
				return { kind = "token-plan", label = label, short_label = short, status = "no_key" }
			elseif perr and not try_balance then
				plan_usage = { error_message = perr }
			end
		else
			plan_usage = { error_message = res and ("HTTP " .. res.status) or fmt.sanitize(err_msg, 120) }
		end
		try_balance = kind_opt == nil
	end

	if try_balance then
		local res, kind, err_msg = call_http(ctx.http, {
			connection = cfg.connection,
			method = "GET",
			url = root .. "/account/query_balance",
			headers = { accept = "application/json" },
			timeout_ms = ctx.timeout_ms,
		})
		if kind == "no_key" then return nil end
		if res and res.status >= 200 and res.status < 300 then
			local payload = ctx.decode(res.body)
			local perr = minimax_response_error(payload)
			if not perr and type(payload) == "table" then
				local data = type(payload.data) == "table" and payload.data or payload
				local avail = to_number(data.available_amount) or to_number(data.balance)
				if avail ~= nil then
					return {
						kind = "account-balance",
						label = label,
						short_label = short,
						currency = currency,
						available_balance = avail,
						cash_balance = to_number(data.cash_balance),
						voucher_balance = to_number(data.voucher_balance),
						credit_balance = to_number(data.credit_balance),
						owed_amount = to_number(data.owed_amount),
						available = avail > 0,
					}
				end
			end
		end
	end

	if plan_usage and plan_usage.error_message and kind_opt ~= "balance" then
		-- Token-plan fallback probe on the documented endpoint.
		local probe = check_subscription(ctx, {
			provider = cfg.id,
			label = label,
			short_label = short,
			connection = cfg.connection,
			prefixes = { "minimax" },
			models = make_models(root .. "/anthropic/v1", {
				{ "MiniMax-M3.1-Flash", "anthropic-messages" },
				{ "MiniMax-M3", "anthropic-messages" },
				{ "MiniMax-M2.7", "anthropic-messages" },
			}),
		})
		if probe.status ~= "no_key" then
			probe.kind = "token-plan"
			return probe
		end
	end
	return {
		kind = "account-balance",
		label = label,
		short_label = short,
		status = "error",
		error = "MiniMax balance unavailable",
	}
end

local COPILOT_HEADERS = {
	["User-Agent"] = "GitHubCopilotChat/0.35.0",
	["Editor-Version"] = "vscode/1.107.0",
	["Editor-Plugin-Version"] = "copilot-chat/0.35.0",
	["Copilot-Integration-Id"] = "vscode-chat",
	["X-Initiator"] = "user",
	["Openai-Intent"] = "conversation-edits",
	["X-GitHub-Api-Version"] = "2026-06-01",
	accept = "application/json",
}

local function copilot_window(headers, prefix)
	local used = first_number(headers, { prefix .. "-used-percent", prefix .. "-usage-percent" })
	local remaining = to_number(M.header(headers, prefix .. "-remaining-percent"))
	local lim = to_number(M.header(headers, prefix .. "-limit"))
	local rem = to_number(M.header(headers, prefix .. "-remaining"))
	local used_count = to_number(M.header(headers, prefix .. "-used"))
	if used == nil and lim and lim > 0 and used_count ~= nil then used = used_count / lim * 100 end
	if used == nil and lim and lim > 0 and rem ~= nil then used = (lim - rem) / lim * 100 end
	if remaining == nil and used ~= nil then remaining = 100 - used end
	local after = first_number(headers, { prefix .. "-reset-after-seconds", prefix .. "-reset-after" })
	local reset_at = M.parse_reset_at(M.header(headers, prefix .. "-reset-at") or M.header(headers, prefix .. "-reset"))
	if reset_at <= 0 and after then reset_at = os.time() + after end
	if used == nil and remaining == nil and reset_at <= 0 then return nil end
	return {
		used_percent = used and fmt.clamp_percent(used) or nil,
		remaining_percent = remaining and fmt.clamp_percent(remaining) or nil,
		reset_at = reset_at > 0 and reset_at or nil,
		reset_after_seconds = after,
	}
end

local function check_copilot(ctx, cfg, provider_opts)
	-- Copilot needs a configured connection pointing at api.individual.githubcopilot.com
	-- with a Copilot token; Mote has no GitHub sign-in of its own.
	local base = (provider_opts and provider_opts.base_url) or "https://api.individual.githubcopilot.com"
	local res, kind, err_msg = call_http(ctx.http, {
		connection = cfg.connection,
		method = "POST",
		url = base:gsub("/+$", "") .. "/chat/completions",
		headers = COPILOT_HEADERS,
		body = ctx.encode({
			model = (provider_opts and provider_opts.probe_model) or "gpt-5-mini",
			messages = { { role = "user", content = "ok" } },
			max_tokens = 1,
			stream = false,
		}),
		timeout_ms = ctx.timeout_ms,
	})
	if kind == "cancelled" then return { status = "no_key", _cancelled = true } end
	if kind == "no_key" then return { status = "no_key" } end
	if not res then return { status = "error", available = false, error_message = fmt.sanitize(err_msg, 120) } end
	local st = res.status == 429 and "rate_limited"
		or res.status == 402 and "credits_error"
		or res.status >= 400 and "error"
		or "available"
	local retry_after = M.parse_retry_after(M.header(res.headers, "retry-after"))
	return {
		provider = "copilot",
		status = st,
		available = st == "available",
		premium_requests = copilot_window(res.headers, "x-copilot-premium-requests"),
		requests = copilot_window(res.headers, "x-ratelimit"),
		retry_after_seconds = retry_after > 0 and retry_after or nil,
		retry_reset_at = retry_after > 0 and (ctx.now + retry_after) or nil,
		error_message = st ~= "available"
				and (res.status == 429 and "Rate limited" or res.status == 402 and "Quota exhausted" or ("HTTP " .. res.status))
			or nil,
	}
end

---Run all enabled providers. `opts` is the resolved plugin options; `deps` has
---`http`, `decode`, `encode`, `now`.
function M.collect(opts, deps)
	local ctx = {
		http = deps.http,
		decode = deps.decode,
		encode = deps.encode,
		now = deps.now or os.time(),
		timeout_ms = opts.timeout_ms or 15000,
	}
	local providers = opts.providers or {}
	local snapshot = {
		checked_at = ctx.now,
		moonshots = {},
		minimax = {},
		subscriptions = {},
	}

	local function popt(name, default_enabled)
		local p = providers[name]
		if p == false or (type(p) == "table" and p.enabled == false) then return nil end
		if p == nil and not default_enabled then return nil end
		if p == true then return {} end
		return p or {}
	end

	local function merge_override(cfg, po)
		local out = {}
		for k, v in pairs(cfg) do
			out[k] = v
		end
		for k, v in pairs(po or {}) do
			if
				k ~= "enabled"
				and k ~= "connection"
				and k ~= "base_url"
				and k ~= "usage_url"
				and k ~= "probe_url"
				and k ~= "probe_model"
				and k ~= "kind"
				and k ~= "oauth_usage"
				and k ~= "auth_type"
			then
				out[k] = v
			end
		end
		if po and po.connection then out.connection = po.connection end
		if po and po.models then out.models = po.models end
		if po and po.usage_api ~= nil then out.usage_api = po.usage_api end
		return out
	end

	local cp = popt("chatgpt", true)
	if cp then
		local r = check_chatgpt(ctx, nil, cp)
		if r and r.status ~= "no_key" then snapshot.chatgpt = r end
	end

	local ap = popt("anthropic", true)
	if ap then
		local r = check_anthropic(ctx, nil, ap)
		if r and r.status ~= "no_key" and not r._cancelled then snapshot.anthropic = r end
	end

	local go_po = popt("opencode-go", true)
	if go_po then
		local cfg = merge_override(subscription_configs(go_po.connection, go_po.base_url).go, go_po)
		local r = check_subscription(ctx, cfg)
		if r and r.status ~= "no_key" and not r._cancelled then
			r.short_label = r.short_label or "Go"
			snapshot.go = r
		end
	end

	-- Opt-in subscription probe providers (keyed by provider id in opts.providers).
	local sub_catalog = subscription_configs(nil, nil)
	local sub_order = {
		"opencode",
		"kimi-coding",
		"zai",
		"zai-coding-cn",
		"xiaomi-token-plan-ams",
		"xiaomi-token-plan-cn",
		"xiaomi-token-plan-sgp",
		"qwen-token-plan",
		"qwen-token-plan-cn",
		"qwen-token-plan-individual",
	}
	-- Also run custom subscription specs from opts.subscriptions (list of cfg tables).
	for _, id in ipairs(sub_order) do
		local po = popt(id, false)
		if po then
			local base = sub_catalog[id]
			local cfg = merge_override(base, po)
			cfg.connection = po.connection or base.connection
			if po.base_url then
				-- Rebuild default model URLs against base_url when models not explicitly given.
				if not po.models then
					local rebuilt = {}
					for _, m in ipairs(base.models) do
						local leaf = m.api == "anthropic-messages" and "messages"
							or m.api == "openai-responses" and "responses"
							or "chat/completions"
						rebuilt[#rebuilt + 1] =
							{ id = m.id, api = m.api, url = po.base_url:gsub("/+$", "") .. "/" .. leaf }
					end
					cfg.models = rebuilt
				end
				if base.usage_api and not po.usage_api then cfg.usage_api = nil end
			end
			local r = check_subscription(ctx, cfg)
			if r and r.status ~= "no_key" and not r._cancelled then
				snapshot.subscriptions[#snapshot.subscriptions + 1] = r
			end
		end
	end

	local custom_subs = opts.subscriptions or {}
	for _, spec in ipairs(custom_subs) do
		if type(spec) == "table" and spec.provider and spec.connection and spec.models then
			local cfg = merge_override(spec, {})
			cfg.prefixes = spec.prefixes or { spec.provider }
			local r = check_subscription(ctx, cfg)
			if r and r.status ~= "no_key" and not r._cancelled then
				snapshot.subscriptions[#snapshot.subscriptions + 1] = r
			end
		end
	end

	local or_po = popt("openrouter", false)
	if or_po then
		local r = check_openrouter(ctx, { connection = or_po.connection or "openrouter" })
		if r and r.status ~= "no_key" and not r._cancelled then snapshot.openrouter = r end
	end

	local ds_po = popt("deepseek", false)
	if ds_po then
		local r = check_deepseek(ctx, { connection = ds_po.connection or "deepseek" })
		if r and r.status ~= "no_key" and not r._cancelled then snapshot.deepseek = r end
	end

	for _, id in ipairs({ "moonshotai", "moonshotai-cn" }) do
		local po = popt(id, false)
		if po then
			local is_cn = id == "moonshotai-cn"
			local cfg = {
				id = id,
				label = is_cn and "Moonshot (CN)" or "Moonshot AI",
				short_label = is_cn and "Moonshot CN" or "Moonshot",
				connection = po.connection or id,
			}
			local r = check_moonshot(ctx, cfg, po)
			if r then snapshot.moonshots[#snapshot.moonshots + 1] = r end
		end
	end

	for _, id in ipairs({ "minimax", "minimax-cn" }) do
		local po = popt(id, false)
		if po then
			local r = check_minimax(ctx, { id = id, connection = po.connection or id }, po)
			if r and r.status ~= "no_key" and not r._cancelled then snapshot.minimax[#snapshot.minimax + 1] = r end
		end
	end

	local cop_po = popt("copilot", false)
	if cop_po then
		local r = check_copilot(ctx, { connection = cop_po.connection or "copilot" }, cop_po)
		if r and r.status ~= "no_key" and not r._cancelled then snapshot.copilot = r end
	end

	return snapshot
end

M._internal = {
	call_http = call_http,
	parse_subscription_headers = parse_subscription_headers,
	parse_codex_payload = parse_codex_payload,
	parse_date_string = parse_date_string,
}

return M
