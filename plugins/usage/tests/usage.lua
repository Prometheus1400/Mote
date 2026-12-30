-- Read-only checks, formatters, footer items, /usage report and preset styles.

local function span_token(spans, text)
	for _, span in ipairs(spans or {}) do
		if span.text and span.text:find(text, 1, true) then return span.token end
	end
	return nil
end

local function footer_text(spans)
	local out = ""
	for _, sp in ipairs(spans or {}) do
		out = out .. sp.text
	end
	return out
end

local ALL_OFF = "openrouter = false, deepseek = false, moonshot = false, kimi = false"

local function codex_reply(used1, used2)
	return {
		connection = "chatgpt",
		url = "/wham/usage",
		body = {
			plan_type = "pro",
			rate_limit = {
				primary_window = {
					used_percent = used1 or 17,
					limit_window_seconds = 18000,
					reset_after_seconds = 3600,
				},
				secondary_window = {
					used_percent = used2 or 42,
					limit_window_seconds = 604800,
					reset_after_seconds = 14400,
				},
			},
			credits = { has_credits = true, unlimited = false, balance = 12.5 },
		},
	}
end

test("format helpers apply durations, bars, thresholds and words", function()
	local s = open({ plugins = "", inside = "mote.usage", http = {} })
	local out = s:inside([[
		local fmt = require("./format.lua")
		local snap = {
			providers = {
				{ id = "a", label = "Codex", windows = {
					{ label = "5-hour", used_percent = 17, reset_at = 100 + 3600 },
					{ label = "Weekly", used_percent = 85, reset_at = 50 },
					{ label = "Extra", used_percent = 100, reset_at = 100 + 86400 },
				} },
			},
		}
		local opts = {
			icon = "⚡", separator = " │ ", bar_width = 10,
			thresholds = { accent = 51, warning = 81, error = 100 },
			tokens = { dim = "text.muted", accent = "accent", warning = "warning", error = "error" },
			words = { no_data = "Nothing read" },
		}
		local lines = fmt.report_lines(snap, opts, 100)
		return {
			d = { fmt.format_duration(0), fmt.format_duration(45), fmt.format_duration(300), fmt.format_duration(3600), fmt.format_duration(172800) },
			bar = fmt.progress_bar(50, 10),
			spans = fmt.footer_spans(snap, opts, 100),
			empty = fmt.footer_spans({ providers = {} }, opts, 100),
			empty_report = table.concat(fmt.report_lines({ providers = {} }, opts, 100), "\n"),
			report = table.concat(lines, "\n"),
			money = fmt.format_money(3.5, "USD") .. "/" .. fmt.format_money(10, "CNY"),
		}
	]])
	eq(out.d, { "now", "45s", "5m", "1h", "2d" })
	eq(out.bar, "█████░░░░░")
	eq(out.spans[1].text, "⚡ ")
	eq(out.spans[1].token, "text.muted")
	eq(out.empty, {})
	has(footer_text(out.spans), "Codex:17%/1h,85%/--,100%/1d")
	eq(span_token(out.spans, "17%"), "text.muted")
	eq(span_token(out.spans, "85%"), "warning")
	eq(span_token(out.spans, "100%"), "error")
	has(out.report, "⚡ Usage Limits")
	has(out.report, "██░░░░░░░░  17%")
	has(out.report, "resets in 1h")
	eq(out.empty_report, "Nothing read")
	eq(out.money, "$3.50/10.00 CNY")
end)

test("provider parsers decode JSON GET responses and omit unconfigured connections", function()
	local s = open({ plugins = "", inside = "mote.usage", http = {} })
	local out = s:inside([==[
		local prov = require("./providers.lua")
		local bodies = {
			chatgpt = [[{"plan_type":"plus","rate_limit":{"primary_window":{"used_percent":25,"limit_window_seconds":18000,"reset_after_seconds":600},"secondary_window":{"used_percent":10,"limit_window_seconds":604800,"reset_after_seconds":1200}},"credits":{"unlimited":true}}]],
			anthropic = [[{"five_hour":{"utilization":36,"resets_at":"2099-01-01T00:00:00Z"},"seven_day":{"utilization":3,"resets_at":"2099-01-07T00:00:00Z"}}]],
			openrouter = [[{"data":{"limit":10,"limit_remaining":7.5,"limit_reset":"daily"}}]],
			deepseek = [[{"is_available":true,"balance_infos":[{"currency":"USD","total_balance":"99.00"},{"currency":"CNY","total_balance":"12.50","granted_balance":"2.00","topped_up_balance":"10.50"}]}]],
			moonshot = [[{"code":0,"status":true,"data":{"available_balance":"4.25","voucher_balance":"1.25","cash_balance":"3.00"}}]],
			kimi = [[{"usage":{"limit":"200","used":"50","resetTime":"4092592800"},"limits":[{"window":{"duration":300,"timeUnit":"TIME_UNIT_MINUTE"},"detail":{"limit":"100","used":"20","resetTime":"4092592800"}}]}]],
		}
		local urls = {}
		local snap = prov.collect({ providers = {} }, {
			now = 1800000000,
			decode = mote.json.decode,
			http = function(spec)
				table.insert(urls, spec.connection .. " " .. spec.url)
				if spec.url == "/api/v1/credits" then
					return { status = 200, body = [[{"data":{"total_credits":25,"total_usage":5}}]] }
				end
				return { status = 200, body = bodies[spec.connection] }
			end,
		})
		local missing = prov.collect({ providers = {} }, {
			now = 1800000000,
			decode = mote.json.decode,
			http = function() return nil, "unavailable" end,
		})
		return { providers = snap.providers, urls = urls, missing = missing.providers }
	]==])
	eq(#out.providers, 6)
	eq(out.missing, {})
	local by_id = {}
	for _, p in ipairs(out.providers) do
		by_id[p.id] = p
	end
	eq(by_id.chatgpt.plan, "plus")
	eq(by_id.chatgpt.credits, "unlimited credits")
	eq(math.floor(by_id.chatgpt.windows[1].used_percent), 25)
	eq(math.floor(by_id.anthropic.windows[1].used_percent), 36)
	has(by_id.anthropic.windows[1].label, "5-hour")
	eq(math.floor(by_id.kimi.windows[1].used_percent), 20)
	eq(math.floor(by_id.kimi.windows[2].used_percent), 25)
	eq(by_id.openrouter.balance.amount, 20)
	eq(math.floor(by_id.openrouter.windows[1].used_percent), 25)
	eq(by_id.deepseek.balance.currency, "CNY")
	eq(by_id.deepseek.balance.amount, 12.5)
	eq(by_id.moonshot.balance.amount, 4.25)
	-- Every URL requested is a usage or balance endpoint path, never inference.
	for _, u in ipairs(out.urls) do
		eq(u:find("/responses", 1, true), nil)
		eq(u:find("/chat/completions", 1, true), nil)
		eq(u:find("/messages", 1, true), nil)
	end
end)

test("plugin refresh fills footer and report, emits usage.changed and makes no inference calls", function()
	local s = open({
		plugins = "{ 'mote.line' }, { 'mote.usage', opts = { refresh_on_start = false, providers = { "
			.. ALL_OFF
			.. " } } }",
		inside = "fixture.reader",
		http = {
			codex_reply(17, 85),
			{
				connection = "anthropic",
				url = "/api/oauth/usage",
				body = {
					five_hour = { utilization = 36, resets_at = "2099-01-01T00:00:00Z" },
					seven_day = { utilization = 3, resets_at = "2099-01-07T00:00:00Z" },
				},
			},
		},
	})

	-- Before any reading the footer is unchanged.
	local before = s:draw(
		"status",
		{ width = 140, model = "gpt-5", provider = "openai", context_window = 1000, context_used = 100 }
	)
	eq(before[1]:find("Codex", 1, true), nil)

	-- Count usage.changed completions through settings (cross-callback safe).
	s:inside(
		[[ mote.on("usage.changed", function(ev) if not ev.loading then mote.settings.set("done", (mote.settings.get("done", 0) or 0) + 1) end end) ]]
	)
	s:command("usage", "refresh")

	local snap = s:inside([[ return mote.extensions.get("mote.usage", "get")() ]])
	eq(snap.checked_at > 0, true)
	eq(#snap.providers, 2)
	eq(snap.providers[1].id, "chatgpt")
	eq(snap.providers[2].id, "anthropic")
	eq(s:inside([[ return mote.settings.get("done", 0) ]]) >= 1, true)

	local rows, spans = s:draw(
		"status",
		{ width = 160, model = "gpt-5", provider = "openai", context_window = 1000, context_used = 100 }
	)
	has(rows[1], "Codex:17%/1h,85%/4h")
	has(rows[1], "Claude:36%/")
	eq(span_token(spans[1], "17%"), "text.muted")
	eq(span_token(spans[1], "85%"), "warning")
	eq(span_token(spans[1], "36%"), "text.muted")

	-- /usage without refresh reuses cached data and posts the report.
	s:notices()
	s:command("usage")
	local notices = s:notices()
	eq(#notices, 1)
	has(notices[1][2], "⚡ Usage Limits")
	has(notices[1][2], "Codex (pro)")
	has(notices[1][2], "12.50 credits")
	has(notices[1][2], "Claude")

	local reqs = s:http_requests()
	eq(#reqs, 2)
	for _, r in ipairs(reqs) do
		eq(r.method, nil) -- driver records {connection, url}; method is fixed GET in Rust
		eq(r.url:find("/responses", 1, true), nil)
		eq(r.url:find("/messages", 1, true), nil)
	end
end)

test("unconfigured providers stay quiet and line=false or custom render overrides footer", function()
	local s = open({
		plugins = "{ 'mote.line' }, { 'mote.usage', opts = { refresh_on_start = false, line = false } }",
		inside = "fixture.reader",
		http = { { connection = "chatgpt", url = "/wham/usage", status = 401, body = {} } },
	})
	s:command("usage", "refresh")
	local items = s:inside([[ return mote.extensions.get("mote.usage", "line_items")() ]])
	eq(items, {})
	local rows = s:draw("status", { width = 140 })
	eq((rows[1] or ""):find("⚡", 1, true), nil)

	-- Custom renderer takes over line_items spans.
	local s2 = open({
		plugins = [['mote.line', { 'mote.usage', opts = {
			refresh_on_start = false,
			line = true,
			render = function(snap) return { { text = "custom:" .. #snap.providers, token = "text.muted" } } end,
		} }]],
		http = { codex_reply(10, 20) },
	})
	s2:command("usage", "refresh")
	local r2 = s2:draw("status", { width = 140 })
	has(r2[1], "custom:1")
end)

test("providers option remaps connection names and disables providers", function()
	local s = open({
		plugins = "{ 'mote.line' }, { 'mote.usage', opts = { refresh_on_start = false, providers = { chatgpt = false, anthropic = false, openrouter = 'my-openrouter', moonshot = false, kimi = false } } }",
		inside = "fixture.reader",
		http = {
			{
				connection = "my-openrouter",
				url = "/api/v1/key",
				body = { data = { limit = 100, limit_remaining = 60, limit_reset = "monthly" } },
			},
			{
				connection = "my-openrouter",
				url = "/api/v1/credits",
				body = { data = { total_credits = 50, total_usage = 12 } },
			},
			{
				connection = "deepseek",
				url = "/user/balance",
				body = { is_available = true, balance_infos = { { currency = "USD", total_balance = "3.25" } } },
			},
		},
	})
	s:command("usage", "refresh")
	local rows = s:draw("status", { width = 160 })
	has(rows[1], "OpenRouter:40%/")
	has(rows[1], "DeepSeek:$3.25")
	s:notices()
	s:command("usage")
	local text = s:notices()[1][2]
	has(text, "Credit balance: $38.00")
	has(text, "Balance: $3.25")
end)

for _, case in ipairs({
	{ look = "codex", icon = true, separator = " · ", accent_muted = true },
	{ look = "claude-code", icon = true, separator = " · ", accent_muted = false },
	{ look = "mote-minimal", icon = false, separator = " · ", accent_muted = true },
}) do
	test("preset look " .. case.look .. " restyles the usage footer", function()
		local s = open({
			plugins = ("{ 'mote.line', opts = { lines = { { left = { 'model', 'mote.usage', '*' }, right = {} } } } }, { 'mote.ui.presets', opts = { preset = '%s' } }, { 'mote.usage', opts = { refresh_on_start = false, providers = { anthropic = false, %s } } }"):format(
				case.look,
				ALL_OFF
			),
			http = { codex_reply(65, 42) },
		})
		s:command("usage", "refresh")
		local rows, spans =
			s:draw("status", { width = 160, model = "gpt-5", context_window = 1000, context_used = 100 })
		local all = table.concat(rows, " ")
		if case.icon then
			has(all, "⚡")
		else
			eq(all:find("⚡", 1, true), nil)
		end
		eq(all:find(" │ ", 1, true), nil)
		local tok = span_token(spans[1] or {}, "65%") or span_token(spans[2] or {}, "65%")
		if case.accent_muted then
			eq(tok, "text.muted")
		else
			eq(tok, "accent")
		end
	end)
end
