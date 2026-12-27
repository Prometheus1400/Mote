-- mote.widgets: the order of the views above the composer, whichever plugins
-- they come from. The views stay with those plugins, so their keys and clicks
-- work as before. See README.md for the options and types.lua for the types.

local DEFAULTS = {
	order = { "*" },
	gap = 0,
	top = 1,
	views = {},
	layout = nil,
}

-- What was given over the defaults, one table level at a time. A list replaces
-- the default list.
local function with_defaults(defaults, given)
	if type(defaults) ~= "table" or #defaults > 0 or type(given) ~= "table" then
		if given == nil then return defaults end
		return given
	end
	local out = {}
	for key, value in pairs(given) do out[key] = value end
	for key, value in pairs(defaults) do out[key] = with_defaults(value, given[key]) end
	return out
end

return {
	setup = function(given)
		mote.register_export("margin", function() return (given or {}).margin end)

		-- The options now: a look can offer some, and the user's win.
		local function options()
			local opts, owners = DEFAULTS, {}
			for owner, exports in pairs(mote.extensions.exports()) do
				if type(exports.widgets_options) == "function" then owners[#owners + 1] = owner end
			end
			table.sort(owners)
			for _, owner in ipairs(owners) do
				opts = with_defaults(opts, mote.extensions.get(owner, "widgets_options")())
			end
			return with_defaults(opts, given)
		end

		mote.register_ui_views(function(ctx)
			local opts, entries, named, placed = options(), {}, {}, mote.json.array()
			for index, entry in ipairs(opts.order) do
				entries[index] = type(entry) == "table" and entry or { entry }
				named[entries[index][1]] = true
			end

			local function place(view, entry)
				local all, one = opts.views[view.owner], opts.views[view.owner .. "/" .. view.id]
				if all == false or one == false then return end
				local settings = with_defaults(with_defaults(all or {}, one), entry)
				if ctx.width < (settings.min_width or 0) or ctx.height < (settings.min_height or 0) then return end
				placed[#placed + 1] = {
					owner = view.owner,
					id = view.id,
					gap = settings.gap or opts.gap,
					top = opts.top,
					-- Whoever has the keys needs to see all of it.
					max_rows = not view.focused and settings.max_rows or nil,
				}
			end

			for _, entry in ipairs(entries) do
				local name = entry[1]
				for _, view in ipairs(ctx.views) do
					local full = view.owner .. "/" .. view.id
					local rest = name == "*" and not named[view.owner] and not named[full]
					-- A view named by itself is not also there for its plugin.
					if rest or name == full or name == view.owner and not named[full] then place(view, entry) end
				end
			end
			if opts.layout then return opts.layout(placed, ctx) end
			return placed
		end)
	end,
}
