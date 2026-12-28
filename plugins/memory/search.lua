local presentation = require("./presentation.lua")
local M = {}

local function record_text(record)
	local entry = record.entry or {}
	if entry.kind == "user" then return entry.text or "" end
	if entry.kind == "assistant" then
		local reply = entry.reply or {}
		local parts = { reply.text or "" }
		for _, call in ipairs(reply.calls or {}) do
			parts[#parts + 1] = tostring(call.name or "")
			parts[#parts + 1] = tostring(call.args or "")
		end
		return table.concat(parts, " ")
	end
	if entry.kind == "tool" then return (entry.outcome or {}).content or "" end
	return ""
end

function M.run(mote, query, limit, blocks, first_position)
	if type(query) ~= "string" or query:match("^%s*$") then return "query must be non-empty" end
	limit = math.max(1, math.min(20, tonumber(limit) or 5))
	first_position = tonumber(first_position)
	local folded, summaries, incomplete = {}, {}, false
	local structure_cap, structure_seen = 2000, 0
	local function add_summary(block)
		structure_seen = structure_seen + 1
		if structure_seen > structure_cap then
			incomplete = true
			return
		end
		summaries[#summaries + 1] = block
		for _, child in ipairs(block.children or {}) do
			if type(child) == "table" then add_summary(child) end
		end
	end
	for _, block in ipairs(blocks or {}) do
		if #folded >= structure_cap then
			incomplete = true
			break
		end
		folded[#folded + 1] = block
		add_summary(block)
	end

	local found, reads, scanned_bytes = {}, 0, 0
	local read_cap, page_size, excerpt_limit, text_cap = 2000, 50, 240, 1000000
	local read_next, result_limited, oversized_record = nil, false, nil
	local function add(position, block_id, haystack, make_excerpt)
		if haystack:lower():find(query:lower(), 1, true) then
			found[#found + 1] = {
				position = position,
				block_id = block_id,
				excerpt = make_excerpt(),
			}
			return #found >= limit
		end
		return false
	end

	if first_position == nil then
		for _, block in ipairs(summaries) do
			local summary = tostring(block.summary or "")
			if #summary > text_cap then
				summary = summary:sub(1, text_cap)
				incomplete = true
			end
			local haystack = (block.topic or "") .. " " .. summary
			if
				add(
					block.first,
					block.id,
					haystack,
					function() return presentation.excerpt(summary, block.first, excerpt_limit, query) end
				)
			then
				result_limited = true
				break
			end
		end
	end

	if #found < limit then
		for _, block in ipairs(folded) do
			local first = math.max(block.first, first_position or block.first)
			while first <= block.last do
				if reads >= read_cap or scanned_bytes >= text_cap then
					incomplete, read_next = true, first
					break
				end
				local last = math.min(block.last, first + page_size - 1, first + read_cap - reads - 1)
				local records = presentation.conversation(mote.history.read(first, last))
				reads = reads + (last - first + 1)
				for _, record in ipairs(records) do
					local haystack = record_text(record)
					local remaining = text_cap - scanned_bytes
					if remaining <= 0 then
						incomplete, read_next = true, record.pos
						break
					end
					local oversized = #haystack > remaining
					if oversized and scanned_bytes > 0 then
						incomplete, read_next = true, record.pos
						break
					end
					if oversized then
						haystack = haystack:sub(1, remaining)
						incomplete, oversized_record = true, record.pos
					end
					scanned_bytes = scanned_bytes + #haystack
					if
						add(
							record.pos,
							block.id,
							haystack,
							function() return presentation.excerpt(haystack, record.pos, excerpt_limit, query) end
						)
					then
						result_limited = true
						break
					end
					if oversized then
						read_next = record.pos + 1
						break
					end
				end
				if #found >= limit then break end
				if read_next then break end
				first = last + 1
			end
			if #found >= limit or read_next then break end
		end
	end

	local out = { "Search results:" }
	for _, result in ipairs(found) do
		out[#out + 1] = string.format(
			"position %s, block %s\n%s",
			tostring(result.position),
			tostring(result.block_id or "?"),
			result.excerpt
		)
	end
	if #found == 0 then out[#out + 1] = "No matches." end
	if result_limited then out[#out + 1] = "RESULT LIMIT reached; results may be incomplete." end
	if incomplete then
		if read_next then
			out[#out + 1] = string.format(
				"INCOMPLETE: search cap reached; continue with first=%d (earlier summaries are skipped).",
				read_next
			)
			if oversized_record then
				out[#out + 1] = string.format(
					"OVERSIZED: position %d was only partially searched; continuation skips the remainder of that record.",
					oversized_record
				)
			end
		else
			out[#out + 1] = "INCOMPLETE: search cap reached; narrow the search or inspect fewer blocks."
		end
	end
	return table.concat(out, "\n")
end

return M
