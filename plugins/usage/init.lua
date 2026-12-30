-- mote.usage: subscription and balance limits from pi-usage, drawn in Mote's
-- footer, startup dashboard and an optional widget above the composer.

local restyle = require("bundled.look")
local format = require("./format.lua")
local providers = require("./providers.lua")

local OWNER = "mote.usage"
local VIEW = "limits"
local ITEM_ID = "limits"

local DEFAULTS = {
	command = "usage",
	refresh_minutes = 30,
	refresh_on_start = true,
	startup_delay_ms = 2000,
	expired_debounce_seconds = 300,
	ui_refresh_seconds = 60,
	timeout_ms = 15000,
	icon = "⚡",
	separator = " │ ",
	bar_width = 20,
	margin = nil,
	thresholds = { accent = 51, warning = 81, error = 100 },
	tokens = {
		dim = "text.muted",
		muted = "text.muted",
		accent = "accent",
		success = "success",
		warning = "warning",
		error = "error",
	},
	line = true,
	dashboard = {
		max_rows = 3,
		label = nil,
		icon = "",
		separator = " · ",
	},
	widget = false,
	words = {},
	render = {},
	providers = {
		chatgpt = {},
		anthropic = {},
		["opencode-go"] = {},
	},
	subscriptions = {},
}

local function empty_snapshot() return { checked_at = 0, moonshots = {}, minimax = {}, subscriptions = {} } end

return {
	setup = function(given)
		local function current_opts() return restyle.options(mote, OWNER, DEFAULTS, given) end
		local opts = current_opts()

		local snapshot = empty_snapshot()
		local loading = false
		local last_started = 0

		local function format_opts(o, extra)
			local out = {
				tokens = o.tokens,
				thresholds = o.thresholds,
				bar_width = o.bar_width,
				words = o.words,
			}
			for k, v in pairs(extra or {}) do
				out[k] = v
			end
			return out
		end

		local function notify_refresh()
			mote.ui.request_refresh("<status>")
			mote.ui.request_refresh(VIEW)
			mote.emit("usage.changed", {
				loading = loading,
				checked_at = snapshot.checked_at or 0,
			})
		end

		local function deps()
			return {
				http = function(spec) return mote.http.request(spec) end,
				encode = function(value) return mote.json.encode(value) end,
				decode = function(text)
					if type(text) ~= "string" or text == "" then return nil end
					local ok, value = pcall(mote.json.decode, text)
					if ok and type(value) == "table" then return value end
					return nil
				end,
				now = os.time(),
			}
		end

		local function refresh(source)
			if loading then return false end
			loading = true
			last_started = os.time()
			mote.ui.request_refresh(VIEW)
			mote.emit("usage.changed", { loading = true, checked_at = snapshot.checked_at or 0, source = source })
			local ok, result = pcall(providers.collect, current_opts(), deps())
			loading = false
			if ok and type(result) == "table" then snapshot = result end
			notify_refresh()
			return ok and snapshot or nil, ok and nil or result
		end

		local function schedule_auto(o)
			local minutes = o.refresh_minutes or 0
			if minutes <= 0 then return end
			mote.timers.after("auto-refresh", math.max(1000, math.floor(minutes * 60 * 1000)), function()
				refresh("timer")
				schedule_auto(current_opts())
			end)
		end

		local function schedule_ui_tick(o)
			local seconds = o.ui_refresh_seconds or 0
			if seconds <= 0 then return end
			mote.timers.after("ui-tick", math.max(1000, math.floor(seconds * 1000)), function()
				local now = os.time()
				local tick_opts = current_opts()
				local debounce = tick_opts.expired_debounce_seconds or 300
				if now - last_started >= debounce then
					local lines = format.report_lines(snapshot, { bar_width = tick_opts.bar_width })
					if format.to_text(lines):find(" stale", 1, true) then refresh("expired") end
				end
				mote.ui.request_refresh("<status>")
				mote.ui.request_refresh(VIEW)
				schedule_ui_tick(current_opts())
			end)
		end

		local function widget_default(o)
			if o.widget == true then return true end
			if type(o.widget) == "table" then return o.widget.enabled ~= false end
			return false
		end

		local saved_widget = mote.settings.get("widget_enabled", nil)
		local widget_on = saved_widget ~= nil and saved_widget or widget_default(opts)

		local function set_widget(on)
			widget_on = on
			mote.settings.set("widget_enabled", on)
			mote.ui.request_refresh(VIEW)
			mote.ui.request_refresh("<status>")
		end

		local function show_report()
			local o = current_opts()
			local lines = format.report_lines(snapshot, format_opts(o))
			mote.ui.notify(format.to_text(lines), { level = "info" })
		end

		mote.ui.register_view({
			id = VIEW,
			area = (type(opts.widget) == "table" and opts.widget.area) or "above-composer",
			when = "main",
			render = function(outer)
				if not widget_on then return nil end
				local o = current_opts()
				return restyle.in_margin(mote, o.margin, outer, function(ctx)
					local custom = type(o.render) == "table" and o.render.widget
					local rows = custom and custom(snapshot, loading, o)
						or format.widget_lines(snapshot, loading, format_opts(o))
					local ui_lines = {}
					for i, row in ipairs(rows) do
						local spans = type(row) == "string" and { { text = row, token = o.tokens.text } }
							or row.spans
							or row
						ui_lines[i] = { spans = mote.ui.truncate_spans(spans, ctx.width, true) }
					end
					return { lines = ui_lines }
				end)
			end,
		})

		if opts.command ~= false then
			mote.commands.register(opts.command or "usage", function(call)
				local args = call.arguments or {}
				local action = (args[1] or ""):lower()
				if action == "widget" then
					set_widget(not widget_on)
					return
				end
				if action == "refresh" or not (snapshot.checked_at and snapshot.checked_at > 0) then
					local snap, err = refresh("command")
					if not snap and err then
						mote.ui.notify("Usage check failed: " .. tostring(err), { level = "warning" })
						return
					end
				end
				show_report()
			end, {
				description = "Show subscription usage and balances, or toggle the widget with /"
					.. (opts.command or "usage")
					.. " widget",
				completions = { "refresh", "widget" },
			})
		end

		mote.extensions.export("get", function() return snapshot end)
		mote.extensions.export("refresh", function() return refresh("export") end)
		mote.extensions.export("set_widget", function(enabled)
			set_widget(enabled ~= false)
			return widget_on
		end)

		mote.extensions.export("line_items", function()
			local o = current_opts()
			if o.line == false then return {} end
			local custom = type(o.render) == "table" and o.render.line
			local spans = custom and custom(snapshot, o)
				or format.footer_spans(snapshot, format_opts(o, { icon = o.icon, separator = o.separator }))
			if #spans == 0 then return {} end
			return { { id = ITEM_ID, spans = spans, when = "main" } }
		end)

		mote.extensions.export("dashboard_items", function()
			local o = current_opts()
			if o.dashboard == false or o.dashboard == nil then return {} end
			local d = type(o.dashboard) == "table" and o.dashboard or {}
			local custom = type(o.render) == "table" and o.render.dashboard
			local rows = custom and custom(snapshot, o)
				or format.dashboard_rows(snapshot, {
					tokens = o.tokens,
					thresholds = o.thresholds,
					max_rows = d.max_rows,
					icon = d.icon,
					separator = d.separator,
				})
			if #rows == 0 then return {} end
			local item = { id = ITEM_ID, rows = rows }
			if type(d.label) == "string" and d.label ~= "" then item.label = d.label end
			return { item }
		end)

		if opts.refresh_on_start then
			local delay = math.max(0, opts.startup_delay_ms or 2000)
			mote.timers.after("startup-refresh", delay, function() refresh("startup") end)
		end
		schedule_auto(opts)
		schedule_ui_tick(opts)
	end,
}
