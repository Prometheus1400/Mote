-- mote.usage: read-only subscription and balance limits in the footer, via
-- line items from plugins/line, and a /usage report. Ported from pi-usage.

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
	providers = {
		chatgpt = true,
		anthropic = true,
		openrouter = true,
		deepseek = true,
		moonshot = true,
		kimi = true,
	},
	words = {},
}

return {
	setup = function(given)
		local function current_opts() return restyle.options(mote, OWNER, DEFAULTS, given) end
		local opts = current_opts()

		local snapshot = { checked_at = 0, providers = {} }
		local loading = false
		local last_checked = 0

		local function deps()
			return {
				http = function(spec) return mote.http.request(spec) end,
				decode = mote.json.decode,
				now = os.time(),
			}
		end

		local function emit_change()
			mote.emit("usage.changed", { loading = loading, checked_at = snapshot.checked_at or 0 })
			mote.ui.request_refresh("<status>")
		end

		local function refresh()
			if loading then return snapshot end
			loading = true
			emit_change()
			local ok, result = pcall(providers.collect, current_opts(), deps())
			loading = false
			last_checked = os.time()
			if ok and type(result) == "table" then snapshot = result end
			emit_change()
			return snapshot
		end

		local function show_report()
			local o = current_opts()
			local lines = format.report_lines(snapshot, o, os.time())
			mote.ui.notify(table.concat(lines, "\n"), { level = "info" })
		end

		if opts.command ~= false then
			mote.commands.register(opts.command or "usage", function(call)
				local action = ((call.arguments or {})[1] or ""):lower()
				if action == "refresh" or (snapshot.checked_at or 0) == 0 then refresh() end
				show_report()
			end, {
				description = "Show usage limits and balances (or refresh them now)",
				completions = { "refresh" },
			})
		end

		mote.extensions.export("get", function() return snapshot end)
		mote.extensions.export("refresh", function() return refresh() end)

		mote.extensions.export("line_items", function()
			local o = current_opts()
			if o.line == false then return {} end
			local spans = type(o.render) == "function" and o.render(snapshot, o, os.time())
				or format.footer_spans(snapshot, o, os.time())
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
					local o = current_opts()
					local now = os.time()
					local expired = false
					for _, entry in ipairs(snapshot.providers or {}) do
						for _, w in ipairs(entry.windows or {}) do
							if w.reset_at and w.reset_at <= now then expired = true end
						end
					end
					if expired and now - last_checked >= (o.expired_debounce_seconds or 300) then
						refresh()
					else
						mote.ui.request_refresh("<status>")
					end
					schedule_ui_tick(current_opts().ui_refresh_seconds)
				end)
			end
		end

		if opts.refresh_on_start then
			mote.timers.after("startup-refresh", math.max(0, opts.startup_delay_ms or 2000), function() refresh() end)
		end
		schedule_auto(opts.refresh_minutes)
		schedule_ui_tick(opts.ui_refresh_seconds)
	end,
}
