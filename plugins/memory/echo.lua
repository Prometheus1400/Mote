-- Models sometimes copy the `<mem ...>` tags that projection.lua puts on
-- request messages. This filter removes copies from streamed reply text.
--
-- A tag counts only with its `tokens=` attribute, so ordinary markup is left
-- alone. Within a copied tag, a wrong name, a missing or misspelled close and
-- a reply that ends early are all accepted.
local MAX_OPEN, MAX_REF, MAX_CLOSE = 256, 24, 16
local KINDS = { user = true, assistant = true, tool = true, block = true }

-- Does `s`, which starts at "<", begin an opening tag?
-- Returns its last byte, "partial" when more text is needed, or nil.
-- The second result is true once `tokens=` makes a partial tag certain.
local function opening(s)
	local name, rest = s:match("^<(%a*)(.*)$")
	if rest == "" then return #name <= 8 and "partial" or nil end
	if name == "" or #name > 8 then return nil end
	local gap, attrs = rest:match("^(%s+)(.*)$")
	if not gap then return nil end
	if #attrs < 6 then return ("tokens"):sub(1, #attrs) == attrs and "partial" or nil end
	if not attrs:find("^tokens%s*=") then return attrs:find("^tokens%s*$") and #s <= MAX_OPEN and "partial" or nil end
	local stop = s:find("[<>]", 2)
	if not stop then
		if #s > MAX_OPEN then return nil end
		return "partial", name == "mem"
	end
	if s:sub(stop, stop) == "<" then return nil end
	if name ~= "mem" then
		-- Another tag name needs the whole shape to match.
		local kind = s:sub(1, stop):match("type%s*=%s*[\"']?(%a+)")
		if not KINDS[kind or ""] then return nil end
	end
	return stop
end

-- Length of the reference and close that follow an opening tag, or "partial".
local function closing(s)
	local ref = s:match("^%s*[bs]?%d+%s*")
	if not ref then
		if #s <= MAX_REF and s:find("^%s*[bs]?$") then return "partial" end
		-- An empty pair, or an opening tag on its own.
		ref = ""
	end
	local rest = s:sub(#ref + 1)
	if rest == "" then return #s <= MAX_REF and "partial" or #ref end
	local _, stop = rest:find("^</%s*%a*%s*>")
	if not stop then
		_, stop = rest:find("^<%s*mem%s*>")
	end
	if stop then return #ref + stop end
	if #rest <= MAX_CLOSE and (rest:find("^</?%s*%a*%s*$")) then return "partial" end
	return #ref
end

return function()
	-- `eat`: a tag was just removed. The space after it goes too when the text
	-- before it already ends in space, and its line break when it began a line.
	local held, eat, dropped, last = "", false, false, "\n"

	local function run(final)
		local out = {}
		local function emit(text)
			if text ~= "" then
				out[#out + 1], last = text, text:sub(-1)
			end
		end
		while held ~= "" do
			if eat then
				if last:find("%s") then
					held = held:gsub("^[ \t]+", "")
					if held == "" then break end
				end
				if last == "\n" and held:sub(1, 1) == "\n" then held = held:sub(2) end
				eat = false
			end
			local at = held:find("<", 1, true)
			if not at then
				emit(held)
				held = ""
				break
			end
			emit(held:sub(1, at - 1))
			held = held:sub(at)
			local low = held:lower()
			local stop, certain = opening(low)
			if type(stop) == "number" then
				local tail = 0
				if low:sub(stop - 1, stop - 1) ~= "/" then tail = closing(low:sub(stop + 1)) end
				if tail == "partial" then
					if not final then break end
					tail = #held - stop
				end
				held, eat, dropped = held:sub(stop + tail + 1), true, true
			elseif stop == "partial" then
				if not final then break end
				if not certain then emit(held) end
				held = ""
			elseif dropped and low:find("^</mem%s*>") then
				held, eat = held:sub(low:find(">", 1, true) + 1), true
			elseif
				dropped
				and not final
				and #low <= MAX_CLOSE
				and (("</mem"):sub(1, #low) == low or low:find("^</mem%s*$"))
			then
				break
			else
				emit("<")
				held = held:sub(2)
			end
		end
		return table.concat(out)
	end

	return {
		push = function(delta)
			held = held .. delta
			return run(false)
		end,
		flush = function() return run(true) end,
	}
end
