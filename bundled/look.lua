-- How a plugin lets looks and the user restyle it: `require("bundled.look")`
-- from any plugin. Modules have no `mote` of their own, so pass yours.
--
-- A look exports `ui.options`, a function that gets the full name of a plugin
-- and returns options for it. Whoever sets the side margins of Mote's rows
-- exports `ui.margin`, a function that returns a `MoteLookMargin`.

---@class MoteLookMargin
---@field margin? integer|{ left?: integer, right?: integer } blank columns at both sides, or at each
---@field priority? number above others, 0 by default. `mote.widgets` has 1, so that the user's own choice there wins over a look

local M = {}

---What was given over the defaults, one table level at a time. A list replaces
---the default list.
function M.merge(defaults, given)
	if type(defaults) ~= "table" or #defaults > 0 or type(given) ~= "table" then
		if given == nil then return defaults end
		return given
	end
	local out = {}
	for key, value in pairs(given) do
		out[key] = value
	end
	for key, value in pairs(defaults) do
		out[key] = M.merge(value, given[key])
	end
	return out
end

---The options of plugin `name` now: its defaults, what looks offer over them,
---and what the user gave over that. `failed` hears of a look that raises an
---error, and its options are left out. Without it, the error goes on.
---@generic T
---@param mote Mote
---@param name string
---@param defaults T
---@param given? table
---@param failed? fun(owner: string, err: any)
---@return T
function M.options(mote, name, defaults, given, failed)
	local out = defaults
	for _, look in ipairs(mote.extensions.providers("ui.options")) do
		local ok, offered = pcall(look.call, name)
		if ok then
			out = M.merge(out, offered)
		elseif failed then
			failed(look.owner, offered)
		else
			error(offered, 0)
		end
	end
	return M.merge(out, given)
end

---Blank columns left and right of a plugin's rows. Each side is the first one
---set of: the plugin's `own` option, the providers by priority, and one column
---on the left, in line with the text.
---@param mote Mote
---@param own? integer|{ left?: integer, right?: integer }
---@return integer left
---@return integer right
function M.margins(mote, own)
	local offers = {}
	for place, provider in ipairs(mote.extensions.providers("ui.margin")) do
		local offer = provider.call()
		if offer and offer.margin then
			offers[#offers + 1] = { margin = offer.margin, priority = offer.priority or 0, place = place }
		end
	end
	table.sort(offers, function(a, b)
		if a.priority ~= b.priority then return a.priority > b.priority end
		return a.place < b.place
	end)
	local function side(name, default)
		local function columns(margin)
			if type(margin) == "table" then return margin[name] end
			return margin
		end
		local found = columns(own)
		for _, offer in ipairs(offers) do
			found = found or columns(offer.margin)
		end
		return found or default
	end
	return side("left", 1), side("right", 0)
end

---What `draw` returns for a view, between those margins.
---@param mote Mote
---@param own? integer|{ left?: integer, right?: integer }
---@param ctx MoteViewContext
---@param draw fun(ctx: MoteViewContext): any
function M.in_margin(mote, own, ctx, draw)
	local left, right = M.margins(mote, own)
	local margin = (" "):rep(left)
	local inner = {}
	for key, value in pairs(ctx) do
		inner[key] = value
	end
	inner.width = math.max(ctx.width - left - right, 1)
	local function moved(line)
		if type(line) == "string" then return line ~= "" and margin .. line or line end
		local out = {}
		for key, value in pairs(line) do
			out[key] = value
		end
		if line.spans then
			out.spans = { { text = margin }, table.unpack(line.spans) }
		else
			out.text = margin .. (line.text or "")
		end
		return out
	end
	local drawn = draw(inner)
	if type(drawn) == "string" then return moved(drawn) end
	if type(drawn) ~= "table" then return drawn end
	if drawn.spans or drawn.text then return moved(drawn) end
	if not drawn.lines then return drawn end
	local out = {}
	for key, value in pairs(drawn) do
		out[key] = value
	end
	out.lines = {}
	for index, line in ipairs(drawn.lines) do
		out.lines[index] = moved(line)
	end
	return out
end

return M
