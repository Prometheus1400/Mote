-- The footer items, for `mote.line` or whatever else reads `line_items`. They
-- show what is kept and read no history, except once when a session opens.
local restyle = require("bundled.look")
local projection = require("./projection.lua")

local DEFAULTS = {
	words = {
		paused = "fold reminders paused",
		cutting = { one = "shortened %d message", many = "shortened %d messages" },
		suggested = "fold suggested",
		cut = "%d shortened",
		folded = "≈%d%% folded",
	},
	tokens = {
		paused = "warning",
		cutting = "warning",
		suggested = "text.secondary",
		cut = "text.muted",
		folded = "text.muted",
	},
}

return function(mote, opts, figures)
	if opts.line == false then return end

	-- The options now: a look can offer some, and the user's win.
	local function style()
		local given = restyle.options(mote, "mote.infinite-context", { line = DEFAULTS }, { line = opts.line }).line
		if given == false then return nil end
		return restyle.merge(DEFAULTS, given)
	end

	mote.extensions.export("line_items", function()
		local now, look = figures.peek(), style()
		local items = mote.json.array()
		if not now or now.unavailable or not look then return items end
		local function add(id, name, ...)
			local word = look.words[name]
			if type(word) == "table" then word = (...) == 1 and word.one or word.many end
			if not word then return end
			items[#items + 1] = { id = id, text = word:format(...), token = look.tokens[name] }
		end
		-- What needs attention comes first.
		if now.reminder == "paused" then add("reminder", "paused") end
		if now.cut_now then
			add("cuts", "cutting", now.cut_now)
		elseif now.cut_messages > 0 then
			add("cuts", "cut", now.cut_messages)
		end
		if now.reminder == "suggested" then add("reminder", "suggested") end
		if now.folds > 0 then add("folded", "folded", math.floor(now.coverage * 100)) end
		return items
	end)
	mote.on("infinite-context.changed", function() mote.emit("line.changed", {}) end)
	-- A resumed session has figures before its first request.
	mote.ui.after("figures", 0, function() figures.get() end)
end
