-- The limit checks of mote.usage. Each is a single authenticated GET through
-- mote.http.request, so none sends a model prompt or spends tokens. A pure
-- module: the request and the JSON decoder are given to it.

local M = {}

local function num(value)
	if type(value) == "number" then return value end
	if type(value) == "string" then return tonumber(value) end
	return nil
end

-- Seconds since 1970 of a UTC date, without the local time zone.
local function utc_epoch(year, month, day, hour, min, sec)
	if month <= 2 then
		year, month = year - 1, month + 12
	end
	local days = 365 * year + year // 4 - year // 100 + year // 400 + (153 * (month - 3) + 2) // 5 + day - 719469
	return days * 86400 + hour * 3600 + min * 60 + sec
end

local function parse_iso(text)
	if type(text) ~= "string" then return nil end
	local y, mo, d, h, mi, s = text:match("^(%d+)-(%d+)-(%d+)T(%d+):(%d+):(%d+)")
	if not y then return nil end
	local epoch = utc_epoch(tonumber(y), tonumber(mo), tonumber(d), tonumber(h), tonumber(mi), tonumber(s))
	local sign, oh, om = text:match("([+-])(%d+):(%d+)$")
	if sign then
		local offset = tonumber(oh) * 3600 + tonumber(om) * 60
		epoch = epoch + (sign == "+" and -offset or offset)
	end
	return epoch
end

local function window(used, reset_at, label)
	return { label = label, used_percent = math.max(0, math.min(100, used)), reset_at = reset_at }
end

local function status_for(windows)
	for _, w in ipairs(windows) do
		if w.used_percent >= 100 then return "rate_limited" end
	end
	return "available"
end

local function read_chatgpt(data, now, words)
	if type(data.rate_limit) ~= "table" then return nil end
	local windows = {}
	local function add(limit, key, fallback)
		local raw = type(limit) == "table" and limit[key] or nil
		if type(raw) ~= "table" then return end
		local used = num(raw.used_percent)
		if used == nil then return end
		local seconds = num(raw.limit_window_seconds)
		local label = fallback
		if not label then
			label = key == "primary_window" and words.primary or words.secondary
			if seconds == 18000 then
				label = words.five_hour
			elseif seconds == 604800 then
				label = words.weekly
			end
		end
		local reset_at = num(raw.reset_at)
		local after = num(raw.reset_after_seconds)
		if not reset_at and after and after > 0 then reset_at = now + after end
		table.insert(windows, window(used, reset_at, label))
	end
	add(data.rate_limit, "primary_window")
	add(data.rate_limit, "secondary_window")
	add(data.code_review_rate_limit, "primary_window", words.code_review)
	if #windows == 0 then return nil end

	local status = status_for(windows)
	if data.rate_limit.limit_reached == true then status = "rate_limited" end
	local credits = nil
	if type(data.credits) == "table" then
		if data.credits.unlimited == true then
			credits = words.unlimited_credits
		elseif num(data.credits.balance) then
			credits = string.format("%.2f %s", num(data.credits.balance), words.credits)
		end
	end
	return {
		plan = type(data.plan_type) == "string" and data.plan_type or nil,
		windows = windows,
		status = status,
		credits = credits,
	}
end

local function read_opencode_go(data, _, words)
	if type(data.usage) ~= "table" then return nil end
	local windows = {}
	local status = "available"
	for _, pair in ipairs({
		{ "rolling", words.five_hour },
		{ "weekly", words.weekly },
		{ "monthly", words.monthly },
	}) do
		local meter = data.usage[pair[1]]
		if type(meter) == "table" and num(meter.percent) then
			table.insert(windows, window(num(meter.percent), parse_iso(meter.resetsAt), pair[2]))
			if meter.status == "rate-limited" then status = "rate_limited" end
		end
	end
	if #windows == 0 then return nil end
	return { windows = windows, status = status }
end

local PROVIDERS = {
	chatgpt = {
		url = "/backend-api/wham/usage",
		label = "codex",
		short = "codex",
		read = read_chatgpt,
	},
	["opencode-go"] = {
		url = "/inference/go/v1/usage",
		label = "opencode_go",
		short = "opencode_go_short",
		read = read_opencode_go,
	},
}

-- One provider's entry, or nil when it has no sign-in to report about.
local function check(id, words, deps)
	local provider = PROVIDERS[id]
	local function decode(text)
		local ok, value = pcall(deps.decode, text)
		if ok and type(value) == "table" then return value end
		return nil
	end
	local entry = { id = id, label = words[provider.label], short = words[provider.short], windows = {} }
	-- `transient`: the last reading still holds, so it is worth keeping.
	local function failed(message, transient)
		entry.error, entry.transient = message, transient or nil
		return entry
	end

	local res, reason, detail = deps.http({ connection = id, url = provider.url })
	if not res then
		if reason == "unavailable" then return nil end
		if reason == "denied" then return failed(detail and words.denied .. ": " .. detail or words.denied) end
		return failed(tostring(reason), true)
	end
	local data = decode(res.body)
	if res.status ~= 200 then
		local message = "HTTP " .. tostring(res.status)
		local detail = data and type(data.error) == "table" and data.error.message
		if type(detail) == "string" then
			message = message .. ": " .. detail
		elseif res.status == 401 or res.status == 403 then
			message = message .. " (" .. words.refused .. ")"
		end
		return failed(message, res.status == 429 or res.status >= 500)
	end
	local reading = data and provider.read(data, deps.now, words)
	if not reading then return failed(words.unexpected) end
	for key, value in pairs(reading) do
		entry[key] = value
	end
	return entry
end

--- Check the providers of `ids`, in that order. `deps` has `http`
--- (`mote.http.request`), `decode` (`mote.json.decode`) and `now`.
function M.collect(ids, words, deps)
	local out = { checked_at = deps.now, providers = {} }
	for _, id in ipairs(ids) do
		if PROVIDERS[id] then
			local entry = check(id, words, deps)
			if entry then table.insert(out.providers, entry) end
		end
	end
	return out
end

--- `new`, with the earlier reading of every provider that could not be reached.
function M.keep_readings(old, new)
	local earlier = {}
	for _, entry in ipairs(old.providers) do
		if #entry.windows > 0 then earlier[entry.id] = entry end
	end
	for index, entry in ipairs(new.providers) do
		local kept = entry.transient and earlier[entry.id]
		if kept then
			local copy = {}
			for key, value in pairs(kept) do
				copy[key] = value
			end
			copy.error, copy.transient = entry.error, true
			new.providers[index] = copy
		end
	end
	return new
end

return M
