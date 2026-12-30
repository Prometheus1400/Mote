-- Formatting helpers for mote.usage. Pure Lua, no mote APIs.

local M = {}

local DEFAULT_WORDS = {
	title = "⚡ Usage Limits",
	no_data = "No usage data yet — run /usage refresh.",
	resets_in = "resets in",
	reset_passed = "reset passed",
	daily_spend = "Daily spend",
	balance = "Balance",
	granted = "granted",
	topped_up = "topped up",
	voucher = "voucher",
	cash = "cash",
	credit_balance = "Credit balance",
	not_available = "balance unavailable",
}

local function words_of(opts)
	local w = {}
	for k, v in pairs(DEFAULT_WORDS) do
		w[k] = v
	end
	if type(opts.words) == "table" then
		for k, v in pairs(opts.words) do
			w[k] = v
		end
	end
	return w
end

local function sanitize(text, max_len)
	if text == nil then return "" end
	local s = tostring(text)
	-- Strip control characters and bidirectional control characters.
	s = s:gsub("[%z\1-\8\11\12\14-\31\127-\159]", " ")
	s = s:gsub("\226\128\170[\170\171\172\173\174\175]", " ")
	s = s:gsub("\226\129\166[\167\168\169\170\171]", " ")
	s = s:gsub("%s+", " "):gsub("^%s+", ""):gsub("%s+$", "")
	max_len = max_len or 160
	if #s > max_len then
		local cut = s:sub(1, max_len - 1)
		-- Avoid slicing inside a UTF-8 sequence.
		cut = cut:gsub("[%128-\191]*$", "")
		return cut .. "…"
	end
	return s
end
M.sanitize = sanitize

local function format_duration(seconds)
	seconds = math.max(0, math.floor(seconds + 0.5))
	if seconds <= 0 then return "now" end
	if seconds < 60 then return seconds .. "s" end
	if seconds < 3600 then return math.max(1, math.floor(seconds / 60 + 0.5)) .. "m" end
	if seconds < 86400 then
		local h = math.floor(seconds / 360) / 10
		return (h % 1 == 0 and string.format("%d", h) or string.format("%.1f", h)) .. "h"
	end
	local d = math.floor(seconds / 8640) / 10
	return (d % 1 == 0 and string.format("%d", d) or string.format("%.1f", d)) .. "d"
end
M.format_duration = format_duration

local function reset_text(reset_at, now)
	if not reset_at then return nil, false end
	local remaining = reset_at - now
	if remaining <= 0 then return nil, true end
	return format_duration(remaining), false
end

local function clamp_pct(p)
	if p < 0 then return 0 end
	if p > 100 then return 100 end
	return p
end

local function progress_bar(percent, width)
	width = width or 20
	local filled = math.floor(clamp_pct(percent) / 100 * width + 0.5)
	return string.rep("█", filled) .. string.rep("░", width - filled)
end

M.progress_bar = progress_bar

local function format_money(amount, currency)
	if currency == "USD" then return string.format("$%.2f", amount) end
	return string.format("%.2f %s", amount, currency or "USD")
end
M.format_money = format_money

local function has_windows(entry) return type(entry.windows) == "table" and #entry.windows > 0 end

local function color_for(used, opts)
	local rounded = math.floor(used + 0.5)
	local t = opts.thresholds
	if rounded >= t.error then return opts.tokens.error end
	if rounded >= t.warning then return opts.tokens.warning end
	if rounded >= t.accent then return opts.tokens.accent end
	return opts.tokens.dim
end

local function build_footer(snapshot, opts, now)
	local dim = opts.tokens.dim
	local spans = {}
	for _, entry in ipairs(snapshot.providers or {}) do
		if has_windows(entry) or entry.balance ~= nil then table.insert(spans, { entry = entry }) end
	end
	if #spans == 0 then return {} end
	local out = {}
	if opts.icon and opts.icon ~= "" then table.insert(out, { text = opts.icon .. " ", token = dim }) end
	for i, piece in ipairs(spans) do
		if i > 1 then table.insert(out, { text = opts.separator, token = dim }) end
		local entry = piece.entry
		table.insert(out, { text = sanitize(entry.label, 40) .. ":", token = dim })
		if has_windows(entry) then
			for j, w in ipairs(entry.windows) do
				if j > 1 then table.insert(out, { text = ",", token = dim }) end
				local reset = reset_text(w.reset_at, now)
				local txt = string.format("%d%%/%s", math.floor(w.used_percent + 0.5), reset or "--")
				table.insert(out, { text = txt, token = color_for(w.used_percent, opts) })
			end
		else
			local b = entry.balance
			table.insert(out, {
				text = format_money(b.amount, b.currency),
				token = b.available == false and opts.tokens.warning or dim,
			})
		end
	end
	return out
end

local function report_lines(snapshot, opts, now)
	local w = words_of(opts)
	local lines = { w.title, "" }
	local any = false
	for _, entry in ipairs(snapshot.providers or {}) do
		local show_windows = has_windows(entry)
		local show_balance = entry.balance ~= nil
		local show_error = not show_windows and not show_balance and entry.error ~= nil
		if show_windows or show_balance or show_error then
			any = true
			local header = sanitize(entry.label, 40)
			if entry.plan then header = header .. " (" .. sanitize(entry.plan, 40) .. ")" end
			table.insert(lines, header)
			if show_windows then
				local label_w = 0
				for _, win in ipairs(entry.windows) do
					label_w = math.max(label_w, #win.label)
				end
				for _, win in ipairs(entry.windows) do
					local label = win.label .. string.rep(" ", label_w - #win.label)
					local reset, stale = reset_text(win.reset_at, now)
					local tail = reset and (w.resets_in .. " " .. reset) or (stale and w.reset_passed or "")
					local line = string.format(
						"  %s  %s %3d%%",
						label,
						progress_bar(win.used_percent, opts.bar_width),
						math.floor(win.used_percent + 0.5)
					)
					if tail ~= "" then line = line .. "  " .. tail end
					table.insert(lines, line)
				end
				if entry.credits then table.insert(lines, "  " .. sanitize(entry.credits, 80)) end
			end
			if show_balance then
				local b = entry.balance
				local label = b.spent_daily and w.daily_spend
					or (b.available == false and w.not_available)
					or (b.credit and w.credit_balance or w.balance)
				table.insert(lines, string.format("  %s: %s", label, format_money(b.amount, b.currency)))
				local extra = {}
				if b.granted then table.insert(extra, w.granted .. " " .. format_money(b.granted, b.currency)) end
				if b.topped_up then table.insert(extra, w.topped_up .. " " .. format_money(b.topped_up, b.currency)) end
				if b.voucher then table.insert(extra, w.voucher .. " " .. format_money(b.voucher, b.currency)) end
				if b.cash then table.insert(extra, w.cash .. " " .. format_money(b.cash, b.currency)) end
				if #extra > 0 then table.insert(lines, "  " .. table.concat(extra, ", ")) end
			end
			if show_error then table.insert(lines, "  " .. sanitize(entry.error, 120)) end
		end
	end
	if not any then lines = { w.no_data } end
	return lines
end

return {
	footer_spans = function(snapshot, opts, now) return build_footer(snapshot, opts, now) end,
	report_lines = report_lines,
	format_duration = format_duration,
	format_money = format_money,
	progress_bar = progress_bar,
	sanitize = sanitize,
}
