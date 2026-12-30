-- Pure formatting for mote.usage, ported from pi-usage's format.ts and render.ts.
-- Report builders return lists of MoteStyledSpan[] rows; `to_text` makes plain text.

local M = {}

local CONTROL_OR_BIDI = {
	"[\0-\31\127-\159]",
	"\226\128\170",
	"\226\128\171",
	"\226\128\172",
	"\226\128\173",
	"\226\128\174",
	"\226\129\166",
	"\226\129\167",
	"\226\129\168",
	"\226\129\169",
}

local function take_chars(text, max_len)
	local len = utf8.len(text)
	if len and len <= max_len then return text end
	if len then
		local byte_end = utf8.offset(text, max_len + 1)
		if byte_end then return text:sub(1, byte_end - 1) .. "…" end
	end
	if #text <= max_len then return text end
	return text:sub(1, max_len) .. "…"
end

---Make provider-supplied text safe for terminal display.
function M.sanitize(value, max_len)
	if value == nil then return nil end
	local text = tostring(value)
	for _, pattern in ipairs(CONTROL_OR_BIDI) do
		text = text:gsub(pattern, " ")
	end
	-- C1 controls encoded as UTF-8 (U+0080..U+009F).
	text = text:gsub("\194[\128-\159]", " ")
	text = text:gsub("%s+", " "):match("^%s*(.-)%s*$") or ""
	return take_chars(text, max_len or 120)
end

function M.clamp_percent(value)
	local n = tonumber(value)
	if not n or n ~= n or n == math.huge or n == -math.huge then return 0 end
	if n < 0 then return 0 end
	if n > 100 then return 100 end
	return n
end

local function round(n) return math.floor(n + 0.5) end

function M.format_duration(seconds, now_word)
	seconds = tonumber(seconds) or 0
	if seconds <= 0 then return now_word or "now" end
	if seconds < 60 then return tostring(round(seconds)) .. "s" end
	if seconds < 3600 then return tostring(round(seconds / 60)) .. "m" end
	if seconds < 86400 then return (string.format("%.1fh", round(seconds / 360) / 10):gsub("%.0h$", "h")) end
	return (string.format("%.1fd", round(seconds / 8640) / 10):gsub("%.0d$", "d"))
end

function M.now_seconds() return os.time() end

function M.is_expired(window, now)
	return window ~= nil
		and window.reset_at ~= nil
		and window.reset_at > 0
		and window.reset_at <= (now or M.now_seconds())
end

function M.reset_duration(reset_at, reset_after_seconds, now)
	now = now or M.now_seconds()
	if reset_at and reset_at > 0 then return M.format_duration(reset_at - now) end
	if reset_after_seconds and reset_after_seconds > 0 then return M.format_duration(reset_after_seconds) end
	return nil
end

local function reset_phrase(reset_at, reset_after_seconds, now, words)
	local duration = M.reset_duration(reset_at, reset_after_seconds, now)
	if not duration then return "" end
	local now_sec = (words and words.now) or "now"
	if duration == now_sec then return (words and words.resets_now) or " resets now" end
	return ((words and words.resets_in) or " resets in ") .. duration
end

function M.progress_bar(percent, width)
	width = width or 20
	local filled = round(M.clamp_percent(percent) / 100 * width)
	return string.rep("█", filled) .. string.rep("░", width - filled)
end

local STATUS_ICONS = {
	available = "✓",
	rate_limited = "⏳",
	credits_error = "✗",
	error = "⚠",
	no_key = "—",
}

function M.status_icon(status) return STATUS_ICONS[status] or "⚠" end

local GO_STATUS_TEXT = {
	available = "available",
	rate_limited = "rate limited",
	credits_error = "credits exhausted",
	error = "error",
	no_key = "no key",
}

local function status_text(status, no_key_text, credits_text, words)
	if status == "no_key" and no_key_text then return no_key_text end
	if status == "credits_error" and credits_text then return credits_text end
	words = words or {}
	if status == "available" then return words.available or GO_STATUS_TEXT.available end
	if status == "rate_limited" then return words.rate_limited or GO_STATUS_TEXT.rate_limited end
	if status == "credits_error" then return words.credits_error or GO_STATUS_TEXT.credits_error end
	if status == "no_key" then return words.no_key or GO_STATUS_TEXT.no_key end
	return words.error or GO_STATUS_TEXT.error
end

local function status_token(status)
	if status == "available" then return "success" end
	if status == "credits_error" then return "error" end
	if status == "no_key" then return "dim" end
	return "warning"
end

local DEFAULT_TOKENS = {
	dim = "text.muted",
	muted = "text.muted",
	accent = "accent",
	success = "success",
	warning = "warning",
	error = "error",
}

local DEFAULT_WORDS = {
	title = "⚡ Usage Limits",
	checking = "⚡ Checking usage limits...",
	now = "now",
	resets_now = " resets now",
	resets_in = " resets in ",
	reset = "reset",
	retry_label = "retry: ",
	window = "window",
	limited_suffix = " limited",
	stale = "stale",
	stale_prefix = "--",
	available = "available",
	rate_limited = "rate limited",
	credits_error = "credits exhausted",
	error = "error",
	no_key = "no key",
	no_auth = "no auth",
	quota_exhausted = "quota exhausted",
	week = "week",
	rolling = "rolling",
	month = "month",
	premium = "premium",
	requests = "requests",
	review = "review",
	credits = "credits",
	today = "today",
	budget = "budget",
	key = "key",
	credit = "credit",
	balance = "balance",
	granted = "granted",
	topped_up = "topped up",
	cash = "cash",
	voucher = "voucher",
	owed = "owed",
	unavailable = "unavailable",
	balance_too_low = "balance too low",
}

local DEFAULT_THRESHOLDS = { accent = 51, warning = 81, error = 100 }

local function make_context(opts)
	opts = opts or {}
	local tokens = {}
	for k, v in pairs(DEFAULT_TOKENS) do
		tokens[k] = v
	end
	for k, v in pairs(opts.tokens or {}) do
		tokens[k] = v
	end
	local thresholds = {}
	for k, v in pairs(DEFAULT_THRESHOLDS) do
		thresholds[k] = v
	end
	for k, v in pairs(opts.thresholds or {}) do
		thresholds[k] = v
	end
	local words = {}
	for k, v in pairs(DEFAULT_WORDS) do
		words[k] = v
	end
	for k, v in pairs(opts.words or {}) do
		words[k] = v
	end
	local bar_width = opts.bar_width or 20
	local function fmt(color, text, bold)
		if text == nil or text == "" then return nil end
		return { text = text, token = tokens[color] or color, bold = bold or nil }
	end
	local function push(line, span)
		if span then line[#line + 1] = span end
	end
	return {
		tokens = tokens,
		thresholds = thresholds,
		words = words,
		bar_width = bar_width,
		now = opts.now,
		fmt = fmt,
		push = push,
	}
end

local function usage_token(percent)
	if percent >= 90 then return "error" end
	if percent >= 70 then return "warning" end
	return "success"
end

function M.format_money(value)
	if value ~= 0 and math.abs(value) < 0.01 then return value < 0 and "-<$0.01" or "<$0.01" end
	if value < 0 then return "-$" .. string.format("%.2f", math.abs(value)) end
	return "$" .. string.format("%.2f", value)
end

local function currency_symbol(currency)
	local code = type(currency) == "string" and currency:upper():match("^%s*([%a][%a][%a])%s*$") or ""
	if code == "" then return "¥" end
	if code == "USD" then return "$" end
	if code == "CNY" then return "¥" end
	return code .. " "
end

function M.money_amount(amount, currency)
	local symbol = currency_symbol(currency)
	if amount < 0 then return "-" .. symbol .. string.format("%.2f", math.abs(amount)) end
	return symbol .. string.format("%.2f", amount)
end

local function pad(text, width)
	local len = utf8.len(text) or #text
	if len >= width then return text end
	return text .. string.rep(" ", width - len)
end

local function window_lines(ctx, windows, label_width, suffix, now)
	local lines = {}
	for _, w in ipairs(windows) do
		if w.used_percent ~= nil then
			local expired = M.is_expired(w, now)
			local percent = expired and ((ctx.words.stale_prefix or "--") .. suffix)
				or (string.format("%.0f%%", w.used_percent) .. suffix)
			local remaining = ""
			if not expired and w.remaining_percent ~= nil then
				remaining = string.format(" / %.0f%% left", w.remaining_percent)
			end
			local reset = expired and " stale" or reset_phrase(w.reset_at, w.reset_after_seconds, now)
			local bar = M.progress_bar(expired and 0 or w.used_percent, ctx.bar_width) .. " "
			local color = expired and "dim" or usage_token(w.used_percent)
			local line = { ctx.fmt("dim", "  " .. pad(w.label, label_width) .. " ") }
			ctx.push(line, ctx.fmt(color, bar))
			ctx.push(line, ctx.fmt(color, percent))
			ctx.push(line, ctx.fmt("dim", remaining .. reset))
			lines[#lines + 1] = line
		end
	end
	return lines
end

local function section_lines(ctx, title, title_token, subtitle)
	local lines = {
		{ ctx.fmt("dim", string.rep("─", 40)) },
		{
			ctx.fmt(title_token or "accent", title),
			ctx.fmt("dim", subtitle and subtitle ~= "" and (" " .. subtitle) or ""),
		},
	}
	return lines
end

local function append_all(target, rows)
	for _, row in ipairs(rows) do
		target[#target + 1] = row
	end
end

local function detail_lines(ctx, usage, model_noun, has_window_data, now)
	local lines = {}
	local limited = usage.status == "rate_limited" or usage.status == "credits_error"
	local retry = M.reset_duration(usage.retry_reset_at, usage.retry_after_seconds, now)
	if limited and retry and not has_window_data then
		lines[#lines + 1] = { ctx.fmt("warning", "  " .. ctx.words.retry_label .. retry) }
	end
	if usage.working_model then
		lines[#lines + 1] = { ctx.fmt("dim", "  working: " .. M.sanitize(usage.working_model, 80)) }
	end
	if usage.checked_models and usage.total_models then
		lines[#lines + 1] = {
			ctx.fmt(
				"dim",
				string.format("  checked: %d/%d %s models", usage.checked_models, usage.total_models, model_noun)
			),
		}
	end
	if usage.available_models then
		lines[#lines + 1] = { ctx.fmt("dim", "  available: " .. usage.available_models .. " account models") }
	end
	if usage.rate_limited_model then
		lines[#lines + 1] = { ctx.fmt("warning", "  limited: " .. M.sanitize(usage.rate_limited_model, 80)) }
	end
	local err = usage.error_message or usage.error
	if err then lines[#lines + 1] = { ctx.fmt("dim", "  " .. M.sanitize(err, 80)) } end
	return lines
end

function M.codex_window_label(window_minutes, fallback)
	window_minutes = tonumber(window_minutes)
	if not window_minutes or window_minutes <= 0 then return fallback end
	if window_minutes == 300 then return "5hr" end
	if window_minutes == 10080 then return "week" end
	if window_minutes >= 1440 and window_minutes % 1440 == 0 then
		return tostring(math.floor(window_minutes / 1440)) .. "d"
	end
	if window_minutes >= 60 then return tostring(math.floor(window_minutes / 60)) .. "h" end
	return tostring(math.floor(window_minutes)) .. "m"
end

local function render_codex(ctx, c)
	if c.error and not c.rate_limited then
		return section_lines(ctx, "✗ Codex", "error", "— " .. M.sanitize(c.error, 120))
	end
	local plan = c.plan_type and c.plan_type ~= "unknown" and (" (" .. M.sanitize(c.plan_type, 24) .. ")") or ""
	local limit = (c.active_limit and c.active_limit ~= "unknown" and c.active_limit ~= "normal")
			and (" [" .. M.sanitize(c.active_limit, 24) .. "]")
		or ""
	local limited = c.rate_limited and " [rate_limited]" or ""
	local primary_label = M.codex_window_label(c.primary_window_minutes, "5hr")
	local secondary_label = M.codex_window_label(c.secondary_window_minutes, "week")
	local lines = section_lines(ctx, "Codex", "accent", "")
	lines[2] = { ctx.fmt("accent", "Codex"), ctx.fmt("dim", plan .. limit .. limited) }
	append_all(
		lines,
		window_lines(ctx, {
			{
				label = primary_label,
				used_percent = c.primary_used_percent,
				reset_at = c.primary_reset_at,
				reset_after_seconds = c.primary_reset_after_seconds,
			},
			{
				label = secondary_label,
				used_percent = c.secondary_used_percent,
				reset_at = c.secondary_reset_at,
				reset_after_seconds = c.secondary_reset_after_seconds,
			},
			{
				label = ctx.words.review,
				used_percent = c.code_review_used_percent,
				reset_at = c.code_review_reset_at,
				reset_after_seconds = c.code_review_reset_after_seconds,
			},
		}, 6, "", ctx.now)
	)
	local retry = M.reset_duration(c.primary_reset_at, c.primary_reset_after_seconds, ctx.now)
	if c.rate_limited and c.primary_used_percent == nil and retry then
		lines[#lines + 1] = { ctx.fmt("warning", "  " .. ctx.words.retry_label .. retry) }
	end
	if c.credits_has_credits and c.credits_balance then
		lines[#lines + 1] = { ctx.fmt("dim", "  " .. ctx.words.credits .. ": " .. M.sanitize(c.credits_balance, 32)) }
	end
	if (c.primary_over_secondary_limit_percent or 0) > 0 then
		lines[#lines + 1] = {
			ctx.fmt(
				"warning",
				string.format(
					"  ⚠ %s exceeds %s allocation: %s%%",
					primary_label,
					secondary_label,
					tostring(c.primary_over_secondary_limit_percent)
				)
			),
		}
	end
	return lines
end

local function render_anthropic(ctx, a)
	local auth_label = a.auth_type == "oauth" and "Claude Pro/Max" or a.auth_type == "api_key" and "API" or "Claude"
	local lines = section_lines(
		ctx,
		M.status_icon(a.status) .. " Anthropic",
		status_token(a.status),
		"(" .. auth_label .. ") — " .. status_text(a.status, ctx.words.no_auth, nil, ctx.words)
	)
	append_all(
		lines,
		window_lines(ctx, {
			{
				label = "5hr",
				used_percent = a.five_hour and a.five_hour.used_percent,
				reset_at = a.five_hour and a.five_hour.reset_at,
				reset_after_seconds = a.five_hour and a.five_hour.reset_after_seconds,
			},
			{
				label = "week",
				used_percent = a.weekly and a.weekly.used_percent,
				reset_at = a.weekly and a.weekly.reset_at,
				reset_after_seconds = a.weekly and a.weekly.reset_after_seconds,
			},
		}, 6, "", ctx.now)
	)
	append_all(lines, detail_lines(ctx, a, "Anthropic", a.five_hour ~= nil or a.weekly ~= nil, ctx.now))
	return lines
end

local function render_subscription(ctx, sub, title_override)
	local label = title_override or sub.label
	local windows = {
		{ label = ctx.words.rolling, w = sub.rolling },
		{ label = ctx.words.week, w = sub.weekly },
		{ label = ctx.words.month, w = sub.monthly },
	}
	local flat = {}
	for _, item in ipairs(windows) do
		local w = item.w or {}
		flat[#flat + 1] = {
			label = item.label,
			used_percent = w.used_percent,
			remaining_percent = w.remaining_percent,
			reset_at = w.reset_at,
			reset_after_seconds = w.reset_after_seconds,
		}
	end
	local plan = sub.plan and sub.plan ~= "" and M.sanitize(sub.plan, 32) or ""
	local subtitle = "— " .. status_text(sub.status) .. (plan ~= "" and (" · " .. plan) or "")
	local lines = section_lines(ctx, M.status_icon(sub.status) .. " " .. label, status_token(sub.status), subtitle)
	append_all(lines, window_lines(ctx, flat, 7, " used", ctx.now))
	local has_windows = sub.rolling ~= nil or sub.weekly ~= nil or sub.monthly ~= nil
	append_all(lines, detail_lines(ctx, sub, sub.short_label or label, has_windows, ctx.now))
	return lines
end

local function render_copilot(ctx, cop)
	local windows = {}
	for _, item in ipairs({ { ctx.words.premium, cop.premium_requests }, { ctx.words.requests, cop.requests } }) do
		local w = item[2] or {}
		windows[#windows + 1] = {
			label = item[1],
			used_percent = w.used_percent,
			remaining_percent = w.remaining_percent,
			reset_at = w.reset_at,
			reset_after_seconds = w.reset_after_seconds,
		}
	end
	local lines = section_lines(
		ctx,
		M.status_icon(cop.status) .. " GitHub Copilot",
		status_token(cop.status),
		"— " .. status_text(cop.status, ctx.words.no_auth, ctx.words.quota_exhausted, ctx.words)
	)
	append_all(lines, window_lines(ctx, windows, 8, " used", ctx.now))
	append_all(lines, detail_lines(ctx, cop, "Copilot", cop.premium_requests ~= nil or cop.requests ~= nil, ctx.now))
	return lines
end

local function budget_percent(budget)
	if not budget or budget.used == nil then return nil end
	if budget.limit == 0 then return 100 end
	return M.clamp_percent(budget.used / budget.limit * 100)
end

local function budget_text(budget, now)
	local used = (M.is_expired(budget, now) or budget.used == nil) and "--" or M.format_money(budget.used)
	return tostring(used) .. "/" .. (M.format_money(budget.limit):gsub("%.00$", ""))
end

local function render_openrouter(ctx, usage)
	local now = ctx.now
	local lines = section_lines(ctx, "OpenRouter", "accent", "")
	if usage.daily_spend ~= nil then
		local daily = M.is_expired({ reset_at = usage.daily_reset_at }, now) and "--"
			or M.format_money(usage.daily_spend)
		lines[#lines + 1] = { ctx.fmt("dim", "  " .. ctx.words.today .. ": " .. daily) }
	end
	if usage.budget then
		local b = usage.budget
		local expired = M.is_expired(b, now)
		local percent = budget_percent(b)
		local bar = (percent and not expired) and (M.progress_bar(percent, ctx.bar_width) .. " ") or ""
		local reset = expired and " stale" or reset_phrase(b.reset_at, nil, now)
		local color = (expired or not percent) and "dim" or usage_token(percent)
		local line = { ctx.fmt("dim", "  key: ") }
		ctx.push(line, ctx.fmt(color, bar .. budget_text(b, now)))
		ctx.push(line, ctx.fmt("dim", reset))
		lines[#lines + 1] = line
	end
	if usage.credit_remaining ~= nil then
		local token = usage.credit_remaining <= 0 and "error" or "dim"
		lines[#lines + 1] = { ctx.fmt(token, "  credit: " .. M.format_money(usage.credit_remaining) .. " left") }
	end
	if usage.error then lines[#lines + 1] = { ctx.fmt("warning", "  " .. M.sanitize(usage.error, 120)) } end
	return lines
end

local function balance_rows(ctx, label, usage, details, now)
	local unavailable = usage.available == false
	local lines = section_lines(
		ctx,
		label,
		unavailable and "warning" or "accent",
		unavailable and ctx.words.balance_too_low or ""
	)
	if usage.amount ~= nil then
		local currency = usage.currency or "CNY"
		local detail_text = #details > 0 and (" · " .. table.concat(details, " · ")) or ""
		local line = { ctx.fmt("dim", "  " .. ctx.words.balance .. ": ") }
		ctx.push(line, ctx.fmt(unavailable and "warning" or "accent", M.money_amount(usage.amount, currency)))
		ctx.push(line, ctx.fmt("dim", detail_text))
		lines[#lines + 1] = line
	end
	if usage.error then lines[#lines + 1] = { ctx.fmt("warning", "  " .. M.sanitize(usage.error, 120)) } end
	return lines
end

local function render_deepseek(ctx, usage)
	local currency = usage.currency or "CNY"
	local details = {}
	if usage.granted and usage.granted > 0 then
		details[#details + 1] = "grant " .. M.money_amount(usage.granted, currency)
		if usage.topped_up ~= nil then
			details[#details + 1] = "top-up " .. M.money_amount(usage.topped_up, currency)
		end
	end
	return balance_rows(
		ctx,
		"DeepSeek",
		{ amount = usage.amount, currency = currency, available = usage.available },
		details
	)
end

local function render_moonshot(ctx, usage)
	local currency = usage.currency or "USD"
	local details = {}
	if (usage.voucher_balance or 0) > 0 or (usage.cash_balance or 0) < 0 then
		if usage.voucher_balance ~= nil then
			details[#details + 1] = "voucher " .. M.money_amount(usage.voucher_balance, currency)
		end
		if usage.cash_balance ~= nil then
			details[#details + 1] = "cash " .. M.money_amount(usage.cash_balance, currency)
		end
	end
	return balance_rows(
		ctx,
		usage.label or "Moonshot",
		{ amount = usage.available_balance, currency = currency, available = usage.available },
		details
	)
end

local function render_minimax(ctx, usage)
	if usage.kind == "token-plan" then return render_subscription(ctx, usage) end
	local currency = usage.currency or "USD"
	local details = {}
	local has_breakdown = (usage.voucher_balance or 0) > 0
		or (usage.credit_balance or 0) > 0
		or (usage.owed_amount or 0) > 0
		or (usage.cash_balance or 0) < 0
	if has_breakdown then
		if usage.cash_balance ~= nil then
			details[#details + 1] = "cash " .. M.money_amount(usage.cash_balance, currency)
		end
		if (usage.voucher_balance or 0) > 0 then
			details[#details + 1] = "voucher " .. M.money_amount(usage.voucher_balance, currency)
		end
		if (usage.credit_balance or 0) > 0 then
			details[#details + 1] = "credit " .. M.money_amount(usage.credit_balance, currency)
		end
		if (usage.owed_amount or 0) > 0 then
			details[#details + 1] = "owed " .. M.money_amount(usage.owed_amount, currency)
		end
	end
	return balance_rows(
		ctx,
		usage.label or "MiniMax",
		{ amount = usage.available_balance, currency = currency, available = usage.available },
		details
	)
end

local function codex_has_data(c) return c ~= nil and (c.error == nil or c.rate_limited == true) end

local function usage_has_data(u) return u ~= nil and u.status ~= "no_key" end

local function has_subscription_data(sub)
	if not usage_has_data(sub) then return false end
	if sub.source == "usage_api" or sub.rolling or sub.weekly or sub.monthly then return true end
	return sub.status ~= "error" or sub.error_message ~= nil
end

---Build the full report as a list of MoteStyledSpan[] rows.
function M.report_lines(snapshot, opts)
	local ctx = make_context(opts)
	local lines = { { ctx.fmt("accent", ctx.words.title, true) } }
	if snapshot.chatgpt then append_all(lines, render_codex(ctx, snapshot.chatgpt)) end
	if usage_has_data(snapshot.anthropic) then append_all(lines, render_anthropic(ctx, snapshot.anthropic)) end
	if usage_has_data(snapshot.copilot) then append_all(lines, render_copilot(ctx, snapshot.copilot)) end
	if has_subscription_data(snapshot.go) then append_all(lines, render_subscription(ctx, snapshot.go)) end
	if snapshot.openrouter then append_all(lines, render_openrouter(ctx, snapshot.openrouter)) end
	if snapshot.deepseek then append_all(lines, render_deepseek(ctx, snapshot.deepseek)) end
	for _, usage in ipairs(snapshot.moonshots or {}) do
		append_all(lines, render_moonshot(ctx, usage))
	end
	for _, usage in ipairs(snapshot.minimax or {}) do
		if usage.kind ~= "token-plan" or has_subscription_data(usage) then
			append_all(lines, render_minimax(ctx, usage))
		end
	end
	for _, sub in ipairs(snapshot.subscriptions or {}) do
		if has_subscription_data(sub) then append_all(lines, render_subscription(ctx, sub)) end
	end
	return lines
end

---Widget lines: the report plus a checking line while a refresh runs.
function M.widget_lines(snapshot, loading, opts)
	local lines = M.report_lines(snapshot, opts)
	if loading then
		local ctx = make_context(opts)
		lines[#lines + 1] = { ctx.fmt("dim", string.rep("─", 40)) }
		lines[#lines + 1] = { ctx.fmt("muted", ctx.words.checking) }
	end
	return lines
end

function M.to_ui_lines(lines)
	local out = {}
	for i, spans in ipairs(lines) do
		out[i] = { spans = spans }
	end
	return out
end

function M.to_text(lines)
	local out = {}
	for i, spans in ipairs(lines) do
		local parts = {}
		for _, span in ipairs(spans) do
			parts[#parts + 1] = span.text or ""
		end
		out[i] = table.concat(parts)
	end
	return table.concat(out, "\n")
end

local function footer_window_summary(ctx, window)
	local suffix = window.suffix or ""
	if M.is_expired(window, ctx.now) then return ctx.fmt("dim", (ctx.words.stale_prefix or "--") .. suffix) end
	local reset = M.reset_duration(window.reset_at, window.reset_after_seconds, ctx.now)
	local used = string.format("%.0f%%%s", M.clamp_percent(window.used_percent), suffix)
	local color_name
	local rounded = math.floor(M.clamp_percent(window.used_percent) + 0.5)
	local th = ctx.thresholds
	if rounded >= th.error then
		color_name = "error"
	elseif rounded >= th.warning then
		color_name = "warning"
	elseif rounded >= th.accent then
		color_name = "accent"
	else
		color_name = "dim"
	end
	return ctx.fmt(color_name, reset and (used .. "/" .. reset) or used)
end

local function footer_quota_parts(ctx, windows)
	local parts = {}
	for _, window in ipairs(windows) do
		if window.used_percent ~= nil then parts[#parts + 1] = footer_window_summary(ctx, window) end
	end
	return parts
end

local function join_spans(parts, separator)
	local out = {}
	for i, span in ipairs(parts) do
		if i > 1 then out[#out + 1] = separator end
		out[#out + 1] = span
	end
	return out
end

local function footer_summary(ctx, windows, status, retry_after_seconds, retry_reset_at)
	local parts = footer_quota_parts(ctx, windows)
	local dim_sep = ctx.fmt("dim", ",")
	if #parts > 0 then return join_spans(parts, dim_sep) end
	local retry = M.reset_duration(retry_reset_at, retry_after_seconds, ctx.now)
	if (status == "rate_limited" or status == "credits_error") and retry then
		return { ctx.fmt("warning", "limited/" .. retry) }
	end
	return { ctx.fmt("dim", M.status_icon(status)) }
end

local footer_color_name
local separator_or_default

local function openrouter_footer_spans(ctx, usage)
	local now = ctx.now
	local parts = {}
	if usage.daily_spend ~= nil then
		local daily = M.is_expired({ reset_at = usage.daily_reset_at }, now) and "--"
			or M.format_money(usage.daily_spend)
		parts[#parts + 1] = ctx.fmt("dim", daily .. "/d")
	end
	if usage.budget then
		local b = usage.budget
		local expired = M.is_expired(b, now)
		local percent = budget_percent(b)
		local reset = (not expired) and M.reset_duration(b.reset_at, nil, now) or nil
		local color = (expired or not percent) and "dim" or footer_color_name(ctx, percent)
		parts[#parts + 1] = ctx.fmt(color, budget_text(b, now) .. (reset and ("/" .. reset) or ""))
	end
	if usage.credit_remaining ~= nil then
		parts[#parts + 1] =
			ctx.fmt(usage.credit_remaining <= 0 and "error" or "dim", M.format_money(usage.credit_remaining) .. " left")
	end
	if usage.error then parts[#parts + 1] = ctx.fmt("warning", "error") end
	return parts
end

footer_color_name = function(ctx, percent)
	local rounded = math.floor(M.clamp_percent(percent) + 0.5)
	local th = ctx.thresholds
	if rounded >= th.error then return "error" end
	if rounded >= th.warning then return "warning" end
	if rounded >= th.accent then return "accent" end
	return "dim"
end

---Compact footer spans, e.g. `⚡ Codex:17%/4.9h,42%/3.8d │ Go:20%r/3.2h`.
function M.footer_spans(snapshot, opts)
	local ctx = make_context(opts)
	local separator = (opts and opts.separator) or " │ "
	local icon = opts and opts.icon
	if icon == nil then icon = "⚡" end
	local parts = {}
	local function add_part(label, limited, summary_spans)
		if #summary_spans == 0 then return end
		local prefix = label .. (limited and ctx.words.limited_suffix or "") .. ":"
		parts[#parts + 1] = { spans = { ctx.fmt("dim", prefix), table.unpack(summary_spans) } }
	end

	local c = snapshot.chatgpt
	if codex_has_data(c) then
		local quota = footer_quota_parts(ctx, {
			{
				used_percent = c.primary_used_percent,
				reset_at = c.primary_reset_at,
				reset_after_seconds = c.primary_reset_after_seconds,
			},
			{
				used_percent = c.secondary_used_percent,
				reset_at = c.secondary_reset_at,
				reset_after_seconds = c.secondary_reset_after_seconds,
			},
		})
		local retry = M.reset_duration(c.primary_reset_at, c.primary_reset_after_seconds, ctx.now)
		if c.rate_limited and c.primary_used_percent == nil and retry then
			table.insert(quota, 1, ctx.fmt("warning", "⏳/" .. retry))
		end
		local summary = #quota > 0 and join_spans(quota, ctx.fmt("dim", ","))
			or { ctx.fmt(c.rate_limited and "warning" or "dim", c.rate_limited and "⏳" or "✓") }
		add_part("Codex", c.rate_limited == true, summary)
	end
	if usage_has_data(snapshot.anthropic) then
		local a = snapshot.anthropic
		local summary = footer_summary(ctx, {
			{
				used_percent = a.five_hour and a.five_hour.used_percent,
				reset_at = a.five_hour and a.five_hour.reset_at,
				reset_after_seconds = a.five_hour and a.five_hour.reset_after_seconds,
			},
			{
				used_percent = a.weekly and a.weekly.used_percent,
				reset_at = a.weekly and a.weekly.reset_at,
				reset_after_seconds = a.weekly and a.weekly.reset_after_seconds,
			},
		}, a.status, a.retry_after_seconds, a.retry_reset_at)
		add_part("Claude", a.status == "rate_limited", summary)
	end
	if usage_has_data(snapshot.copilot) then
		local cop = snapshot.copilot
		local summary = footer_summary(ctx, {
			cop.premium_requests and {
				used_percent = cop.premium_requests.used_percent,
				reset_at = cop.premium_requests.reset_at,
				reset_after_seconds = cop.premium_requests.reset_after_seconds,
				suffix = "p",
			} or {},
			cop.requests and {
				used_percent = cop.requests.used_percent,
				reset_at = cop.requests.reset_at,
				reset_after_seconds = cop.requests.reset_after_seconds,
				suffix = "r",
			} or {},
		}, cop.status, cop.retry_after_seconds, cop.retry_reset_at)
		add_part("Copilot", cop.status == "rate_limited" or cop.status == "credits_error", summary)
	end
	local function add_sub(sub)
		if not usage_has_data(sub) then return end
		local summary = footer_summary(ctx, {
			sub.rolling and {
				used_percent = sub.rolling.used_percent,
				reset_at = sub.rolling.reset_at,
				reset_after_seconds = sub.rolling.reset_after_seconds,
				suffix = "r",
			} or {},
			sub.weekly and {
				used_percent = sub.weekly.used_percent,
				reset_at = sub.weekly.reset_at,
				reset_after_seconds = sub.weekly.reset_after_seconds,
				suffix = "w",
			} or {},
			sub.monthly and {
				used_percent = sub.monthly.used_percent,
				reset_at = sub.monthly.reset_at,
				reset_after_seconds = sub.monthly.reset_after_seconds,
				suffix = "m",
			} or {},
		}, sub.status, sub.retry_after_seconds, sub.retry_reset_at)
		add_part(sub.short_label or sub.label, sub.status == "rate_limited" or sub.status == "credits_error", summary)
	end
	if has_subscription_data(snapshot.go) then add_sub(snapshot.go) end
	for _, sub in ipairs(snapshot.subscriptions or {}) do
		if has_subscription_data(sub) then add_sub(sub) end
	end
	if snapshot.openrouter then
		local spans = openrouter_footer_spans(ctx, snapshot.openrouter)
		add_part("OpenRouter", false, spans)
	end
	if snapshot.deepseek then
		local d = snapshot.deepseek
		if d.amount ~= nil then
			local currency = d.currency or "CNY"
			add_part(
				"DeepSeek",
				false,
				{ ctx.fmt(d.available == false and "warning" or "dim", M.money_amount(d.amount, currency)) }
			)
		elseif d.error then
			add_part("DeepSeek", false, { ctx.fmt("warning", "error") })
		end
	end
	for _, u in ipairs(snapshot.moonshots or {}) do
		local short = u.short_label or u.label or "Moonshot"
		if u.available_balance ~= nil then
			add_part(short, false, {
				ctx.fmt(
					u.available == false and "warning" or "dim",
					M.money_amount(u.available_balance, u.currency or "USD")
				),
			})
		elseif u.error then
			add_part(short, false, { ctx.fmt("warning", "error") })
		end
	end
	for _, u in ipairs(snapshot.minimax or {}) do
		if u.kind == "token-plan" then
			if has_subscription_data(u) then add_sub(u) end
		elseif u.available_balance ~= nil then
			add_part(u.short_label or u.label or "MiniMax", false, {
				ctx.fmt(
					u.available == false and "warning" or "dim",
					M.money_amount(u.available_balance, u.currency or "USD")
				),
			})
		elseif u.error then
			add_part(u.short_label or "MiniMax", false, { ctx.fmt("warning", "error") })
		end
	end

	if #parts == 0 then return {} end
	local flat = {}
	if icon ~= "" then flat[#flat + 1] = ctx.fmt("dim", icon .. " ") end
	for i, part in ipairs(parts) do
		if i > 1 then flat[#flat + 1] = ctx.fmt("dim", separator) end
		append_all(flat, part.spans)
	end
	return flat
end

local function separator_or_default(opts) return opts.separator or " · " end

---Compact startup dashboard rows: one line per provider with data, up to max_rows.
function M.dashboard_rows(snapshot, opts)
	local ctx = make_context(opts)
	opts = opts or {}
	local max_rows = opts.max_rows or 3
	local icon = opts.icon
	if icon == nil then icon = "" end
	local footer = M.footer_spans(
		snapshot,
		{ tokens = opts.tokens, thresholds = opts.thresholds, icon = icon, separator = separator_or_default(opts) }
	)
	if #footer == 0 then return {} end
	-- Split the footer on its separator span so each provider gets its own row.
	local sep_text = separator_or_default(opts)
	local sep_index = {}
	local current = {}
	for _, span in ipairs(footer) do
		if span.text == sep_text and span.token == (opts.tokens and opts.tokens.dim or "text.muted") then
			sep_index[#sep_index + 1] = current
			current = {}
		else
			current[#current + 1] = span
		end
	end
	sep_index[#sep_index + 1] = current
	local rows = {}
	for i = 1, math.min(#sep_index, max_rows) do
		rows[i] = { spans = sep_index[i] }
	end
	return rows
end

return M
