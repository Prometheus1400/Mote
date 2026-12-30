-- The two limit checks, the footer items, the /usage report and the preset
-- styles. Every reply is scripted.

local CODEX = "/backend-api/wham/usage"
local GO = "/inference/go/v1/usage"

local function span_token(spans, text)
	for _, span in ipairs(spans or {}) do
		if span.text and span.text:find(text, 1, true) then return span.token end
	end
	return nil
end

local function codex_reply(used1, used2)
	return {
		connection = "chatgpt",
		url = CODEX,
		body = {
			plan_type = "pro",
			rate_limit = {
				primary_window = { used_percent = used1, limit_window_seconds = 18000, reset_after_seconds = 3600 },
				secondary_window = { used_percent = used2, limit_window_seconds = 604800, reset_after_seconds = 14400 },
			},
			credits = { has_credits = true, unlimited = false, balance = 12.5 },
		},
	}
end

local function go_reply(rolling, weekly, monthly)
	local function meter(percent)
		return {
			status = percent >= 100 and "rate-limited" or "ok",
			percent = percent,
			resetsAt = "2099-01-01T00:00:00.000Z",
		}
	end
	return {
		connection = "opencode-go",
		url = GO,
		body = { usage = { rolling = meter(rolling), weekly = meter(weekly), monthly = meter(monthly) } },
	}
end

local function session(replies, usage_opts)
	return open({
		plugins = "{ 'mote.line' }, { 'mote.usage', opts = { refresh_on_start = false, "
			.. (usage_opts or "")
			.. " } }",
		inside = "fixture.reader",
		http = replies,
	})
end

local function footer(s) return (s:draw("status", { width = 200 }))[1] or "" end

local function report(s, argument)
	s:notices()
	if argument then
		s:command("usage", argument)
	else
		s:command("usage")
	end
	local notices = s:notices()
	eq(#notices, 1)
	return notices[1][2]
end

test("durations, bars and safe text", function()
	local s = open({ plugins = "", inside = "mote.usage", http = {} })
	local out = s:inside([[
		local format = require("./format.lua")
		local durations = {}
		for _, seconds in ipairs({ 0, 45, 300, 3600, 5400, 86400, 172800 }) do
			table.insert(durations, format.format_duration(seconds))
		end
		return {
			durations = durations,
			bar = format.progress_bar(50, 10),
			kept = format.sanitize("5 小时 — €"),
			controls = format.sanitize("a\27[31m\tb\226\128\174c\194\155d"),
			cut = format.sanitize(("x"):rep(50), 10),
			cut_wide = format.sanitize(("é"):rep(50), 4),
			invalid = format.sanitize("a\255\254b"),
		}
	]])
	eq(out.durations, { "0s", "45s", "5m", "1h", "1.5h", "1d", "2d" })
	eq(out.bar, "█████░░░░░")
	eq(out.kept, "5 小时 — €")
	eq(out.controls, "a [31m b c d")
	eq(out.cut, "xxxxxxxxx…")
	eq(out.cut_wide, "ééé…")
	eq(out.invalid, "a?b")
end)

test("Codex and OpenCode Go replies are read", function()
	local s = open({ plugins = "", inside = "mote.usage", http = {} })
	local out = s:inside([==[
		local providers = require("./providers.lua")
		local words = setmetatable({}, { __index = function(_, key) return key end })
		local bodies = {
			chatgpt = [[{"plan_type":"plus","rate_limit":{"primary_window":{"used_percent":25,"limit_window_seconds":604800,"reset_at":1800000600},"secondary_window":null},"code_review_rate_limit":{"primary_window":{"used_percent":100,"limit_window_seconds":86400,"reset_after_seconds":60}},"credits":{"unlimited":true}}]],
			["opencode-go"] = [[{"usage":{"rolling":{"status":"ok","percent":30,"resetsAt":"2026-11-21T15:00:00.000Z"},"weekly":{"status":"rate-limited","percent":100,"resetsAt":"2026-11-21T16:00:00+01:00"},"monthly":{"status":"ok","percent":50,"resetsAt":null}}}]],
		}
		local asked = {}
		local snapshot = providers.collect({ "opencode-go", "chatgpt" }, words, {
			now = 1800000000,
			decode = mote.json.decode,
			http = function(spec)
				table.insert(asked, spec.connection .. " " .. spec.url)
				return { status = 200, body = bodies[spec.connection] }
			end,
		})
		return { providers = snapshot.providers, asked = asked }
	]==])
	eq(out.asked, { "opencode-go " .. GO, "chatgpt " .. CODEX })

	local go, codex = out.providers[1], out.providers[2]
	eq(go.status, "rate_limited")
	eq(#go.windows, 3)
	eq(go.windows[1], { label = "five_hour", used_percent = 30, reset_at = 1795273200 })
	eq(go.windows[2].reset_at, 1795273200)
	eq(go.windows[3].reset_at, nil)

	eq(codex.plan, "plus")
	eq(codex.credits, "unlimited_credits")
	eq(codex.status, "rate_limited")
	eq(codex.windows, {
		{ label = "weekly", used_percent = 25, reset_at = 1800000600 },
		{ label = "code_review", used_percent = 100, reset_at = 1800000060 },
	})
end)

test("a failed check says why, and only a signed-out provider is left out", function()
	local s = open({ plugins = "", inside = "mote.usage", http = {} })
	local out = s:inside([==[
		local providers = require("./providers.lua")
		local words = setmetatable({}, { __index = function(_, key) return key end })
		local function read(reply, reason, detail)
			return providers.collect({ "opencode-go" }, words, {
				now = 0,
				decode = mote.json.decode,
				http = function() return reply, reason, detail end,
			}).providers[1]
		end
		return {
			signed_out = read(nil, "unavailable") or "left out",
			denied = read(nil, "denied", "several accounts are signed in"),
			offline = read(nil, "could not reach the provider"),
			down = read({ status = 503, body = "" }),
			refused = read({ status = 401, body = "" }),
			no_plan = read({
				status = 403,
				body = [[{"type":"error","error":{"type":"EntitlementError","message":"OpenCode Go subscription required."}}]],
			}),
			odd = read({ status = 200, body = "<html>" }),
		}
	]==])
	eq(out.signed_out, "left out")
	eq(out.denied.error, "denied: several accounts are signed in")
	eq(out.offline.error, "could not reach the provider")
	eq(out.offline.transient, true)
	eq(out.down.error, "HTTP 503")
	eq(out.down.transient, true)
	eq(out.refused.error, "HTTP 401 (refused)")
	eq(out.refused.transient, nil)
	eq(out.no_plan.error, "HTTP 403: OpenCode Go subscription required.")
	eq(out.odd.error, "unexpected")
end)

test("a check fills the footer and the report", function()
	local s = session({ codex_reply(17, 85), go_reply(36, 3, 100) })
	eq(footer(s):find("Codex", 1, true), nil)

	local first = report(s, "refresh")
	has(first, "⚡ Usage Limits")
	has(first, "Codex (pro)")
	has(first, "12.50 credits")
	has(first, "OpenCode Go")
	has(first, "Monthly")
	has(first, "resets in")

	local rows, spans = s:draw("status", { width = 200 })
	has(rows[1], "Codex:17%/1h,85%/4h")
	has(rows[1], "Go:36%/")
	eq(span_token(spans[1], "17%"), "text.muted")
	eq(span_token(spans[1], "85%"), "warning")
	eq(span_token(spans[1], "100%"), "error")

	-- Without `refresh` the reading is reused.
	eq(report(s), first)
	eq(#s:http_requests(), 2)
end)

test("a provider that cannot be reached keeps its last reading", function()
	local s = session({ go_reply(36, 3, 4) }, "providers = { 'opencode-go' }")
	report(s, "refresh")
	s:http_reply({ connection = "opencode-go", status = 503 })
	local stale = report(s, "refresh")
	has(stale, "Not refreshed: HTTP 503")
	has(stale, "36%")
	has(footer(s), "Go:36%/")

	-- A refused key is not a passing fault.
	s:http_reply({ connection = "opencode-go", status = 401 })
	local refused = report(s, "refresh")
	has(refused, "HTTP 401 (sign-in refused)")
	eq(refused:find("36%", 1, true), nil)
	eq(footer(s):find("Go:", 1, true), nil)
end)

test("/usage during a check posts the report when it ends", function()
	local reply = go_reply(36, 3, 4)
	reply.hold = true
	local s = session({ reply }, "providers = { 'opencode-go' }")
	-- Start a check that is still running when the test goes on.
	s:inside([[ mote.timers.after("check", 0, function() mote.extensions.get("mote.usage", "refresh")() end) ]])
	s:eventually(function() eq(#s:http_requests(), 1) end)
	s:notices()
	s:command("usage")
	local waiting = s:notices()
	eq(#waiting, 1)
	has(waiting[1][2], "Checking usage limits")

	s:http_release()
	local texts = ""
	s:eventually(function()
		for _, notice in ipairs(s:notices()) do
			texts = texts .. notice[2]
		end
		has(texts, "36%")
	end)
	eq(#s:http_requests(), 1)
end)

test("providers are chosen and ordered, and none signed in says so", function()
	local s = session({ codex_reply(1, 2), go_reply(3, 4, 5) }, "providers = { 'opencode-go', 'chatgpt' }")
	report(s, "refresh")
	has(footer(s), "Go:3%/")
	eq(footer(s):find("Go:", 1, true) < footer(s):find("Codex:", 1, true), true)

	local none = session({})
	has(report(none, "refresh"), "Sign in to ChatGPT or OpenCode Go")
	eq(footer(none):find("⚡", 1, true), nil)
end)

test("line = false hides the item and render replaces it", function()
	local hidden = session({ codex_reply(10, 20) }, "line = false")
	report(hidden, "refresh")
	eq(footer(hidden):find("Codex", 1, true), nil)

	local drawn = session(
		{ codex_reply(10, 20) },
		"render = function(snap) return { { text = 'custom:' .. #snap.providers, token = 'text.muted' } } end"
	)
	report(drawn, "refresh")
	has(footer(drawn), "custom:1")
end)

for _, case in ipairs({
	{ look = "codex", icon = true, accent_muted = true },
	{ look = "claude-code", icon = true, accent_muted = false },
	{ look = "mote-minimal", icon = false, accent_muted = true },
}) do
	test("preset look " .. case.look .. " restyles the usage footer", function()
		local s = open({
			plugins = ("{ 'mote.line', opts = { lines = { { left = { 'model', 'mote.usage', '*' }, right = {} } } } }, { 'mote.ui.presets', opts = { preset = '%s' } }, { 'mote.usage', opts = { refresh_on_start = false } }"):format(
				case.look
			),
			http = { codex_reply(65, 42), go_reply(1, 2, 3) },
		})
		s:command("usage", "refresh")
		local rows, spans =
			s:draw("status", { width = 200, model = "gpt-5", context_window = 1000, context_used = 100 })
		local all = table.concat(rows, " ")
		if case.icon then
			has(all, "⚡")
		else
			eq(all:find("⚡", 1, true), nil)
		end
		has(all, "Go:")
		eq(all:find(" │ ", 1, true), nil)
		local token = span_token(spans[1], "65%") or span_token(spans[2], "65%")
		eq(token, case.accent_muted and "text.muted" or "accent")
	end)
end
