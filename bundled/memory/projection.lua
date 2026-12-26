-- Pure projection of a bounded memory view into host request items.
local function copy_table(source)
	local result = {}
	for key, value in pairs(source) do result[key] = value end
	return result
end

local function compact_args(mote, items, records)
	local successful = {}
	for _, record in ipairs(records) do
		local outcome = record.entry and record.entry.kind == "tool" and record.entry.outcome
		if outcome and outcome.id and type(outcome.content) == "string" and outcome.content:match("^Compressed blocks:") then
			successful[outcome.id] = true
		end
	end
	for index, item in ipairs(items) do
		local entry = item.message and item.message.entry
		if item.kind == "new" and entry and entry.kind == "assistant" and entry.reply and entry.reply.calls then
			local calls, changed = mote.json.array(), false
			for _, call in ipairs(entry.reply.calls) do
				local next_call = call
				if call.name == "compress" and successful[call.id] and type(call.args) == "string" then
					local ok, args = pcall(mote.json.decode, call.args)
					if ok and type(args) == "table" and type(args.ranges) == "table" then
						for _, range in ipairs(args.ranges) do range.summary = nil end
						local encoded, value = pcall(mote.json.encode, args)
						if encoded then
							local replacement = copy_table(call)
							replacement.args, next_call, changed = value, replacement, true
						end
					end
				end
				calls[#calls + 1] = next_call
			end
			if changed then
				local reply, projected_entry = copy_table(entry.reply), copy_table(entry)
				reply.calls, projected_entry.reply = calls, reply
				items[index] = { kind = item.kind, message = { kind = "conversation", entry = projected_entry } }
			end
		end
	end
end

local FEEDBACK_KIND = "workflow.feedback"
local function message_for(record)
	local entry = record.entry
	if not entry then return nil end
	if entry.kind == "extension" then
		if entry.entry_kind ~= FEEDBACK_KIND then return nil end
		local payload = entry.payload
		local text = type(payload) == "string" and payload
			or type(payload) == "table" and (payload.text or payload.feedback or payload.message) or ""
		return { kind = "instruction", text = "Workflow feedback: " .. tostring(text) }
	end
	return { kind = "conversation", entry = entry }
end

local function safe_text(record)
	local entry = record.entry or {}
	if entry.kind == "user" then return entry.text end
	if entry.kind == "assistant" and entry.reply then return entry.reply.text end
	if entry.kind == "tool" and entry.outcome then return entry.outcome.content end
end

local function block_depth(block)
	local max = 0
	for _, child in ipairs(block.children or {}) do max = math.max(max, block_depth(child)) end
	return max + 1
end

local function kind(record)
	local entry = record.entry or {}
	if entry.kind == "tool" then return "tool" end
	return entry.kind or "unknown"
end

local function cost(mote, items)
	local total = 0
	for _, item in ipairs(items) do
		if item.message then total = total + mote.tokens.estimate_message(item.message) end
	end
	return total
end

local function build(mote, blocks, view, guidance)
	local items, refs = {}, {}
	if guidance and guidance ~= "" then
		items[#items + 1] = { kind = "new", message = { kind = "instruction", text = guidance } }
	end
	local records, summaries = view.records or {}, view.blocks or {}
	local i, j = 1, 1
	while i <= #records or j <= #summaries do
		local record, block = records[i], summaries[j]
		if block and (not record or block.first <= record.pos) then
			local msg = blocks.summary_message(block)
			local depth = block_depth(block)
			local entry = copy_table(msg.entry)
			local reply = copy_table(entry.reply)
			reply.text = string.format("[block=%s first=%d last=%d depth=%d] %s", block.id,
				block.first, block.last, depth, reply.text)
			entry.reply, msg.entry = reply, entry
			items[#items + 1] = { kind = "new", message = msg }
			refs[#refs + 1] = { pos = block.last, first = block.first, last = block.last, depth = depth,
				kind = "block", tokens = mote.tokens.estimate_message(msg), tagged = true, block_id = block.id }
			j = j + 1
		elseif record then
			local msg = message_for(record)
			if msg then
				local tokens, text = mote.tokens.estimate_message(msg), safe_text(record)
				local tagged = type(text) == "string" and record.entry.kind ~= "tool"
				if tagged then
					local entry = copy_table(record.entry)
					local label = string.format("[pos=%d kind=%s tokens≈%d] ", record.pos, kind(record), tokens)
					if entry.kind == "user" then entry.text = label .. text
					elseif entry.kind == "assistant" then
						local reply = copy_table(entry.reply); reply.text = label .. text; entry.reply = reply
					end
					msg = { kind = "conversation", entry = entry }
				end
				items[#items + 1] = { kind = "new", message = msg }
				refs[#refs + 1] = { pos = record.pos, kind = kind(record), tokens = tokens, tagged = tagged }
			end
			i = i + 1
		else break end
	end
	compact_args(mote, items, records)
	return items, refs, cost(mote, items)
end
return { build = build, cost = cost }
