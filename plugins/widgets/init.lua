-- mote.widgets: the order of the views above the composer, whichever plugins
-- they come from. The views stay with those plugins, so their keys and clicks
-- work as before. See README.md for the options and types.lua for the types.

local restyle = require("bundled.look")

local DEFAULTS = {
	order = { "*" },
	gap = 0,
	top = 1,
	views = {},
	layout = nil,
}

return {
	setup = function(given)
		-- What the user sets here goes before what a look wants.
		mote.extensions.export("ui.margin", function() return { margin = (given or {}).margin, priority = 1 } end)

		-- The options now: a look can offer some, and the user's win.
		local function options()
			return restyle.options(mote, "mote.widgets", DEFAULTS, given)
		end

		mote.ui.register_layout(function(ctx)
			local opts, entries, named, placed = options(), {}, {}, mote.json.array()
			for index, entry in ipairs(opts.order) do
				entries[index] = type(entry) == "table" and entry or { entry }
				named[entries[index][1]] = true
			end

			local function place(view, entry)
				local all, one = opts.views[view.owner], opts.views[view.owner .. "/" .. view.id]
				if all == false or one == false then return end
				-- A plugin may suggest to hide a view. Naming it here shows it.
				if view.hidden and entry[1] == "*" and not (all == true or one == true) then return end
				if all == true then all = nil end
				if one == true then one = nil end
				local settings = restyle.merge(restyle.merge(all or {}, one), entry)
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
