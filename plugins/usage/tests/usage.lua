-- Usage providers, footer spans, dashboard rows, widget, command and options.

local function span_token(spans, text)
	for _, span in ipairs(spans or {}) do
		if span.text and span.text:find(text, 1, true) then return span.token end
	end
	return nil
end

test("format and provider parsers handle durations, resets, thresholds and payloads", function()
	local s = open({ plugins = "", inside = "mote.usage", http = {} })
	local out = s:inside([[
		local fmt = require("./format.lua")
		local prov = require("./providers.lua")
		local snap = {
			checked_at = 100,
			chatgpt = {
				plan_type = "pro",
				rate_limited = false,
				primary_used_percent = 20,
				primary_reset_after_seconds = 60,
				secondary_used_percent = 85,
				secondary_reset_after_seconds = 600,
			},
			moonshots = {}, minimax = {}, subscriptions = {},
		}
		return {
			d = { fmt.format_duration(0), fmt.format_duration(45), fmt.format_duration(300), fmt.format_duration(3600), fmt.format_duration(172800) },
			bar = fmt.progress_bar(50, 10),
			expired = fmt.is_expired({ reset_at = 99 }, 100),
			not_expired = fmt.is_expired({ reset_at = 101 }, 100),
			reset = prov.parse_reset_at(1700000000000),
			kimi = prov.parse_kimi_usage({
				usage = { limit = "200", used = "50", resetTime = 1700000000 },
				limits = {
					{ window = { duration = 300, timeUnit = "TIME_UNIT_MINUTE" }, detail = { limit = 100, used = 25, resetTime = 1700001000 } },
				},
			}),
			footer = fmt.footer_spans(snap),
			empty = fmt.footer_spans({ checked_at = 0, moonshots = {}, minimax = {}, subscriptions = {} }),
		}
	]])
	eq(out.d, { "now", "45s", "5m", "1h", "2d" })
	eq(out.bar, "█████░░░░░")
	eq({ out.expired, out.not_expired }, { true, false })
	eq(out.reset, 1700000000)
	eq(math.floor(out.kimi.rolling.used_percent), 25)
	eq(math.floor(out.kimi.weekly.used_percent), 25)
	has(out.footer[1].text, "⚡")
	local footer_text = ""
	for _, sp in ipairs(out.footer) do
		footer_text = footer_text .. sp.text
	end
	has(footer_text, "Codex:20%/1m,85%/10m")
	eq(span_token(out.footer, "85%"), "warning")
	eq(out.empty, {})

	local z = s:inside([[
		local prov = require("./providers.lua")
		return prov.parse_zai_usage({ data = { level = "max", limits = {
			{ type = "TOKENS_LIMIT", percentage = 80, nextResetTime = 1700009000000 },
			{ type = "TOKENS_LIMIT", percentage = 30, nextResetTime = 1700003000000 },
		} } })
	]])
	eq(math.floor(z.rolling.used_percent), 30)
	eq(math.floor(z.weekly.used_percent), 80)
end)

test("ChatGPT quota feeds the footer, dashboard, report and widget", function()
	local s = open({
		plugins = "{ 'mote.line' }, 'mote.dashboard', { 'mote.usage', opts = { refresh_on_start = false, providers = { anthropic = false, ['opencode-go'] = false } } }",
		inside = "fixture.reader",
		http = {
			{
				connection = "chatgpt",
				url = "/wham/usage",
				body = {
					plan_type = "pro",
					rate_limit = {
						primary_window = { used_percent = 17, limit_window_seconds = 18000, reset_after_seconds = 3600 },
						secondary_window = {
							used_percent = 42,
							limit_window_seconds = 604800,
							reset_after_seconds = 14400,
						},
					},
				},
			},
		},
	})
	s:command("usage")
	local snap = s:inside([[ return mote.extensions.get("mote.usage", "get")() ]])
	eq(snap.chatgpt.primary_used_percent, 17)
	eq(snap.chatgpt.plan_type, "pro")

	local rows, spans = s:draw(
		"status",
		{ width = 140, model = "gpt-5", provider = "openai", context_window = 1000, context_used = 100 }
	)
	eq(#rows, 1)
	has(rows[1], "Codex:17%/1h,42%/4h")
	eq(span_token(spans[1], "17%"), "text.muted")

	local drows = s:draw("startup", { width = 120, height = 30, version = "1.0", cwd = "~/mote" })
	local joined = table.concat(drows, "\n")
	has(joined, "Codex:")
	has(joined, "17%")

	eq(s:view("limits", { width = 100 }), nil)
	s:command("usage", "widget")
	local wrows = s:view("limits", { width = 100 })
	has(table.concat(wrows, "\n"), "Usage Limits")
	has(table.concat(wrows, "\n"), "17%")
	s:command("usage", "widget")
	eq(s:view("limits", { width = 100 }), nil)

	s:notices()
	s:command("usage")
	local notices = s:notices()
	eq(#notices, 1)
	has(notices[1][2], "Usage Limits")
	has(notices[1][2], "Codex")
end)

test("Codex falls back to header probe and marks 429 limited", function()
	local s = open({
		plugins = "{ 'mote.line' }, 'mote.dashboard', { 'mote.usage', opts = { refresh_on_start = false, providers = { anthropic = false, ['opencode-go'] = false } } }",
		inside = "fixture.reader",
		http = {
			{ connection = "chatgpt", url = "/wham/usage", status = 500, body = { message = "boom" } },
			{
				connection = "chatgpt",
				url = "/codex/responses",
				status = 429,
				headers = { ["x-codex-plan-type"] = "plus", ["retry-after"] = "120" },
				body = { error = { message = "rate limit", resets_at = os.time() + 120 } },
			},
		},
	})
	s:command("usage")
	local snap = s:inside([[ return mote.extensions.get("mote.usage", "get")() ]])
	eq(snap.chatgpt.rate_limited, true)
	eq(snap.chatgpt.source, "probe")
	local reqs = s:http_requests()
	eq(#reqs, 2)
	eq(reqs[2].method, "POST")
	has(reqs[2].url, "/backend-api/codex/responses")
	local rows = s:draw("status", { width = 120, model = "gpt-5", context_window = 1000, context_used = 0 })
	has(rows[1], "limited")
end)

test("Anthropic OAuth usage is read from its endpoint", function()
	local s = open({
		plugins = "{ 'mote.line' }, { 'mote.usage', opts = { refresh_on_start = false, providers = { chatgpt = false, ['opencode-go'] = false } } }",
		inside = "fixture.reader",
		http = {
			{
				connection = "anthropic",
				url = "/api/oauth/usage",
				body = {
					five_hour = { utilization = 36, resets_at = os.time() + 7200 },
					seven_day = { utilization = 3, resets_at = os.time() + 3 * 86400 },
				},
			},
		},
	})
	s:command("usage")
	local snap = s:inside([[ return mote.extensions.get("mote.usage", "get")() ]])
	eq(snap.anthropic.five_hour.used_percent, 36)
	local rows = s:draw("status", { width = 120, model = "m", context_window = 100, context_used = 10 })
	has(rows[1], "Claude:36%/2h,3%/3d")
end)

test("Anthropic API-key unified headers and OpenCode Go quota headers are parsed", function()
	local s = open({
		plugins = "{ 'mote.line' }, { 'mote.usage', opts = { refresh_on_start = false, providers = { chatgpt = false } } }",
		inside = "fixture.reader",
		http = {
			{ connection = "anthropic", url = "oauth/usage", status = 401 },
			{
				connection = "anthropic",
				url = "/v1/messages",
				status = 200,
				headers = {
					["anthropic-ratelimit-unified-status"] = "allowed",
					["anthropic-ratelimit-unified-5h-utilization"] = "0.55",
					["anthropic-ratelimit-unified-7d-utilization"] = "0.25",
					["anthropic-ratelimit-unified-5h-reset"] = tostring(os.time() + 1800),
				},
				body = {},
			},
			{
				connection = "opencode-go",
				url = "chat/completions",
				status = 200,
				headers = {
					["x-opencode-go-model"] = "qwen3.5-plus",
					["x-opencode-go-quota-rolling-used-percent"] = "20",
					["x-opencode-go-quota-rolling-reset-after-seconds"] = "3600",
					["x-opencode-go-quota-weekly-used-percent"] = "40",
					["x-opencode-go-quota-weekly-reset-after-seconds"] = "7200",
				},
				body = {},
			},
		},
	})
	s:command("usage")
	local snap = s:inside([[ return mote.extensions.get("mote.usage", "get")() ]])
	eq(math.floor(snap.anthropic.five_hour.used_percent), 55)
	eq(snap.anthropic.status, "available")
	eq(math.floor(snap.go.rolling.used_percent), 20)
	eq(math.floor(snap.go.weekly.used_percent), 40)
	local rows, spans = s:draw("status", { width = 140, model = "m", context_window = 100, context_used = 10 })
	has(rows[1], "Claude:55%/")
	has(rows[1], "Go:20%r/1h,40%w/2h")
	eq(span_token(spans[1], "55%"), "accent")
end)

test("opt-in subscription and balance providers run on configured connections", function()
	local s = open({
		plugins = "{ 'mote.usage', opts = { refresh_on_start = false, line = false, providers = { chatgpt = false, anthropic = false, ['opencode-go'] = false, ['kimi-coding'] = { connection = 'kimi' }, openrouter = { connection = 'openrouter' }, deepseek = { connection = 'deepseek' } } } }",
		inside = "fixture.reader",
		http = {
			{
				connection = "kimi",
				url = "/coding/v1/usages",
				body = { usage = { limit = 100, used = 40, resetTime = os.time() + 86400 } },
			},
			{
				connection = "openrouter",
				url = "/api/v1/key",
				body = { data = { usage_daily = 1.5, limit = 10, limit_remaining = 8.5 } },
			},
			{
				connection = "openrouter",
				url = "/api/v1/credits",
				body = { data = { total_credits = 25, total_usage = 5 } },
			},
			{
				connection = "deepseek",
				url = "/user/balance",
				body = {
					is_available = true,
					balance_infos = {
						{ currency = "USD", total_balance = "3.00", granted_balance = "0", topped_up_balance = "3.00" },
						{
							currency = "CNY",
							total_balance = "12.34",
							granted_balance = "2",
							topped_up_balance = "10.34",
						},
					},
				},
			},
		},
	})
	s:command("usage")
	local snap = s:inside([[ return mote.extensions.get("mote.usage", "get")() ]])
	eq(snap.subscriptions[1].provider, "kimi-coding")
	eq(math.floor(snap.subscriptions[1].weekly.used_percent), 40)
	eq(snap.openrouter.credit_remaining, 20)
	eq(snap.deepseek.currency, "CNY")
	eq(snap.deepseek.amount, 12.34)
	s:command("usage")
	local notice = s:notices()[1][2]
	has(notice, "Kimi")
	has(notice, "OpenRouter")
	has(notice, "12.34")
end)

test("without a connection credential, default providers stay quiet and /usage still answers", function()
	local s = open({
		plugins = "'mote.line', 'mote.usage'",
		inside = "fixture.reader",
		http = {},
	})
	s:http_reply({ url = "/wham/usage", error = "no credential is stored for chatgpt" })
	s:http_reply({ url = "/oauth/usage", error = "no credential is stored for anthropic" })
	s:http_reply({ url = "chat/completions", error = "no credential is stored for opencode-go" })
	s:command("usage")
	local rows = s:draw("status", { width = 100, model = "m", context_window = 100, context_used = 10 })
	has(rows[1], "m")
	eq(rows[1]:find("⚡", 1, true), nil)
end)

test("looks and user options style the usage item and can hide it", function()
	local s = open({
		plugins = "{ 'mote.line' }, { 'mote.ui.presets', opts = { preset = 'codex' } }, { 'mote.usage', opts = { refresh_on_start = false, icon = '', separator = ' / ', providers = { anthropic = false, ['opencode-go'] = false } } }",
		inside = "fixture.reader",
		http = {
			{
				connection = "chatgpt",
				url = "/wham/usage",
				body = {
					plan_type = "pro",
					rate_limit = { primary_window = { used_percent = 20, reset_after_seconds = 600 } },
				},
			},
		},
	})
	s:command("usage")
	local rows = s:draw(
		"status",
		{ width = 140, model = "gpt-5", effort_effective = "medium", context_window = 1000, context_used = 250 }
	)
	has(rows[1], "20%/10m")
	eq(rows[1]:find("⚡", 1, true), nil)

	local custom = open({
		plugins = "{ 'mote.line', opts = { items = { ['mote.usage'] = false } } }, { 'mote.usage', opts = { refresh_on_start = false, providers = { chatgpt = false, anthropic = false, ['opencode-go'] = false } } }",
		inside = "fixture.reader",
		http = {},
	})
	custom:command("usage")
	local r = custom:draw("status", { width = 100, model = "m", context_window = 100, context_used = 1 })
	eq(r[1]:find("⚡", 1, true), nil)
end)
