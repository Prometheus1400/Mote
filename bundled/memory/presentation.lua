local M = {}

local function clean(value)
	return tostring(value or ""):gsub("[%c]+", " ")
end

local function safe_prefix(text, limit)
	if #text <= limit then return text end
	local cut = limit
	while cut > 0 do
		local byte = text:byte(cut + 1)
		if not byte or byte < 0x80 or byte >= 0xC0 then break end
		cut = cut - 1
	end
	return text:sub(1, cut)
end

function M.blocks(mote, blocks)
	local out = { "Memory blocks:" }
	local bytes, count, cap, limit = #out[1], 0, 80, 10000
	local omitted = false
	local function add(block, depth)
		if count >= cap then omitted = true; return end
		local row = string.format("%s%s [%d–%d] %s — %s", string.rep("  ", depth), clean(block.id), block.first or 0, block.last or 0, clean(block.topic), clean(block.summary))
		if bytes + #row + 1 > limit then omitted = true; return end
		out[#out + 1] = row
		bytes, count = bytes + #row + 1, count + 1
		for _, child in ipairs(block.children or {}) do
			if type(child) == "table" then add(child, depth + 1) end
		end
	end
	for _, block in ipairs(blocks or {}) do
		add(block, 0)
		if omitted then break end
	end
	if count == 0 then out[#out + 1] = "(none)" end
	if omitted then out[#out + 1] = "INCOMPLETE: block listing capped; inspect a narrower set." end
	return table.concat(out, "\n")
end

function M.receipt(mote, result)
	local out = { "Compressed blocks:" }
	local bytes, omitted = #out[1], false
	for index, block in ipairs(result.blocks or {}) do
		if index > 80 then omitted = true; break end
		local row = string.format("%s [%s–%s] %s", clean(block.id), tostring(block.first), tostring(block.last), clean(block.topic))
		if bytes + #row + 1 > 10000 then omitted = true; break end
		out[#out + 1] = row
		bytes = bytes + #row + 1
	end
	if omitted then out[#out + 1] = "INCOMPLETE: receipt listing capped." end
	return table.concat(out, "\n")
end

function M.record(mote, record, limit)
	local entry = record.entry or {}
	local text = ""
	if entry.kind == "user" then
		text = entry.text or ""
	elseif entry.kind == "assistant" then
		local reply = entry.reply or {}
		local parts = { reply.text or "" }
		for _, call in ipairs(reply.calls or {}) do
			parts[#parts + 1] = "tool call " .. tostring(call.name) .. " args=" .. tostring(call.args)
		end
		text = table.concat(parts, "\n")
	elseif entry.kind == "tool" then
		text = (entry.outcome or {}).content or ""
	else
		return ""
	end
	if limit ~= false then text = safe_prefix(clean(text), limit or 1200) end
	return string.format("position %s (%s): %s", tostring(record.pos or "?"), tostring(entry.kind), text)
end

function M.excerpt(text, position, limit, query)
	text = clean(text)
	limit = math.max(32, math.min(1200, tonumber(limit) or 240))
	local start = 1
	if query then
		local at = text:lower():find(query:lower(), 1, true)
		if at then start = math.max(1, at - math.floor(limit / 3)) end
	end
	while start > 1 do
		local byte = text:byte(start)
		if not byte or byte < 0x80 or byte >= 0xC0 then break end
		start = start - 1
	end
	local snippet = safe_prefix(text:sub(start), limit)
	if start > 1 then snippet = "…" .. snippet end
	if start + limit - 1 < #text then snippet = snippet .. "…" end
	return string.format("position %s: %s", tostring(position), safe_prefix(snippet, limit + 6))
end

return M
