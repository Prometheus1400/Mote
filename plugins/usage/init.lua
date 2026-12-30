-- mote.usage: Codex and OpenCode Go limits in the footer, via the line items of
-- mote.line, and a /usage report. Parts are ported from pi-usage.

local restyle = require("bundled.look")
local format = require("./format.lua")
local providers = require("./providers.lua")

local OWNER = "mote.usage"
local ITEM_ID = "limits"

local DEFAULTS = {
	command = "usage",
	line = true,
	icon = "⚡",
	separator = " │ ",
	bar_width = 20,
	refresh_on_start = true,
	startup_delay_ms = 2000,
	refresh_minutes = 30,
	ui_refresh_seconds = 60,
	expired_debounce_seconds = 300,
	thresholds = { accent = 51, warning = 81, error = 100 },
	tokens = {
		dim = "text.muted",
		accent = "accent",
		warning = "warning",
		error = "error",
	},
	providers = { "chatgpt", "opencode-go" },
	words = {
		codex = "Codex",
		opencode_go = "OpenCode Go",
		opencode_go_short = "Go",
		five_hour = "5-hour",
		weekly = "Weekly",
		monthly = "Monthly",
		primary = "Primary",
		secondary = "Secondary",
		code_review = "Code review",
		unlimited_credits = "unlimited credits",
		credits = "credits",
		title = "⚡ Usage Limits",
		resets_in = "resets in",
		reset_passed = "reset passed",
		no_data = "No usage data yet — run /usage refresh.",
		no_providers = "No limits to show. Sign in to ChatGPT or OpenCode Go with /login.",
		checking = "Checking usage limits. The report follows.",
		stale = "Not refreshed",
		refused = "sign-in refused",
		denied = "Could not use the sign-in. Try /login.",
		unexpected = "unexpected response",
	},
}

return {
	setup = function(given)
		local function current_opts() return restyle.options(mote, OWNER, DEFAULTS, given) end
		local opts = current_opts()

		local snapshot = { checked_at = 0, providers = {} }
		local loading = false
		-- `/usage` was asked for while a check ran, so the check posts the report.
		local report_wanted = false

		local function emit_change()
			mote.emit("usage.changed", { loading = loading, checked_at = snapshot.checked_at })
			mote.ui.request_refresh("<status>")
		end

		local function show_report()
			local lines = format.report_lines(snapshot, current_opts(), os.time())
			mote.ui.notify(table.concat(lines, "\n"), { level = "info" })
		end

		local function refresh()
			if loading then return snapshot end
			loading = true
			emit_change()
			local o = current_opts()
			local ok, result = pcall(providers.collect, o.providers, o.words, {
				http = mote.http.request,
				decode = mote.json.decode,
				now = os.time(),
			})
			loading = false
			if ok then snapshot = providers.keep_readings(snapshot, result) end
			emit_change()
			if report_wanted then
				report_wanted = false
				show_report()
			end
			return snapshot
		end

		if opts.command ~= false then
			mote.commands.register(opts.command, function(call)
				local action = (call.arguments[1] or ""):lower()
				if loading then
					report_wanted = true
					mote.ui.notify(current_opts().words.checking, { level = "info" })
					return
				end
				if action == "refresh" or snapshot.checked_at == 0 then refresh() end
				show_report()
			end, {
				description = "Show usage limits (or refresh them now)",
				completions = { "refresh" },
			})
		end

		mote.extensions.export("get", function() return snapshot end)
		mote.extensions.export("refresh", refresh)

		mote.extensions.export("line_items", function()
			local o = current_opts()
			if o.line == false then return {} end
			local draw = o.render or format.footer_spans
			local spans = draw(snapshot, o, os.time())
			if not spans or #spans == 0 then return {} end
			return { { id = ITEM_ID, spans = spans, when = "main" } }
		end)

		local function schedule_auto(minutes)
			if minutes and minutes > 0 then
				mote.timers.after("auto-refresh", math.max(1000, math.floor(minutes * 60 * 1000)), function()
					refresh()
					schedule_auto(current_opts().refresh_minutes)
				end)
			end
		end

		local function schedule_ui_tick(seconds)
			if seconds and seconds > 0 then
				mote.timers.after("ui-tick", math.max(1000, math.floor(seconds * 1000)), function()
					local now = os.time()
					local expired = false
					for _, entry in ipairs(snapshot.providers) do
						for _, w in ipairs(entry.windows) do
							if w.reset_at and w.reset_at <= now then expired = true end
						end
					end
					if expired and now - snapshot.checked_at >= current_opts().expired_debounce_seconds then
						refresh()
					else
						mote.ui.request_refresh("<status>")
					end
					schedule_ui_tick(current_opts().ui_refresh_seconds)
				end)
			end
		end

		if opts.refresh_on_start then
			mote.timers.after("startup-refresh", math.max(0, opts.startup_delay_ms), function() refresh() end)
		end
		schedule_auto(opts.refresh_minutes)
		schedule_ui_tick(opts.ui_refresh_seconds)
	end,
}
