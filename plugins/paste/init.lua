-- mote.paste: a large paste shows as `[Pasted text #1, 312 lines]` in the
-- composer. See README.md for the options and types.lua for the types.

local restyle = require("bundled.look")

local OWNER = "mote.paste"

local DEFAULTS = {
	lines = 10,
	chars = 1000,
	label = "Pasted text",
	words = { lines = "lines", chars = "characters" },
	format = nil,
	keep_chip = false,
	render = nil,
}

return {
	setup = function(given)
		given = type(given) == "table" and given or {}

		-- Below 0, so that a plugin that knows what was pasted is asked first.
		mote.ui.register_paste(function(paste)
			local options = restyle.options(mote, OWNER, DEFAULTS, given)
			if paste.lines <= options.lines and paste.chars <= options.chars then return nil end
			local size = paste.lines > 1 and paste.lines .. " " .. options.words.lines
				or paste.chars .. " " .. options.words.chars
			local chip = {
				label = options.label,
				detail = size,
				format = options.format,
				keep_chip = options.keep_chip,
			}
			if not options.render then return chip end
			return options.render({ text = paste.text, lines = paste.lines, chars = paste.chars }, chip) or false
		end, { priority = -1 })
	end,
}
