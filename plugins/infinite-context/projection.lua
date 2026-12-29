-- Pure projection of a bounded infinite-context view into host request items.
--
-- Records stay history references: the host adds the tag and reads the text.
-- Only the few messages whose content changes are sent as new messages.
local M = {}

local FEEDBACK_KIND = "workflow.feedback"
local COMPRESS = "infinite_context_compress"
local CLIPPED_SUMMARY = 200
local KEEP_HEAD, KEEP_TAIL, MIN_SHORTEN_TOKENS = 2000, 2000, 1000

-- Accepted records never change, so their size and tag are computed once.
-- Entries disappear with their record when it is folded.
local memo = setmetatable({}, { __mode = "k" })

local function copy_table(source)
	local result = {}
	for key, value in pairs(source) do
		result[key] = value
	end
	return result
end

local function is_continuation(byte) return byte ~= nil and byte >= 0x80 and byte < 0xC0 end
local function head(text, bytes)
	if #text <= bytes then return text end
	while bytes > 0 and is_continuation(text:byte(bytes + 1)) do
		bytes = bytes - 1
	end
	return text:sub(1, bytes)
end
local function tail(text, bytes)
	if #text <= bytes then return text end
	local from = #text - bytes + 1
	while is_continuation(text:byte(from)) do
		from = from + 1
	end
	return text:sub(from)
end

local function size_label(tokens)
	if tokens < 1000 then return tostring(tokens) end
	return string.format("%.1fK", tokens / 1000)
end

local function text_of(entry)
	if entry.kind == "user" then return entry.text end
	if entry.kind == "assistant" and entry.reply then return entry.reply.text end
	if entry.kind == "tool" and entry.outcome then return entry.outcome.content end
end

local function with_text(entry, text)
	local out = copy_table(entry)
	if entry.kind == "user" then
		out.text = text
	elseif entry.kind == "assistant" then
		out.reply = copy_table(entry.reply)
		out.reply.text = text
	else
		out.outcome = copy_table(entry.outcome)
		out.outcome.content = text
	end
	return out
end

local function feedback_message(entry)
	if entry.entry_kind ~= FEEDBACK_KIND then return nil end
	local payload = entry.payload
	local text = type(payload) == "string" and payload
		or type(payload) == "table" and (payload.text or payload.feedback or payload.message)
		or ""
	return { kind = "instruction", text = "Workflow feedback: " .. tostring(text) }
end

local function calls_of(record)
	local entry = record.entry
	return entry and entry.kind == "assistant" and entry.reply and entry.reply.calls or {}
end

-- Size and tag of one record. Empty text gets no tag: a tag alone would turn
-- a call-only reply into a text reply.
local function measure(mote, blocks, record, names)
	local known = memo[record]
	if known then return known end
	local entry = record.entry
	known = { tokens = blocks.token_cost(record), extra = 0 }
	local text = text_of(entry)
	if type(text) == "string" and text ~= "" then
		local kind = entry.kind
		if kind == "tool" then
			local name = names[entry.outcome.id]
			if name then kind = "tool:" .. name:gsub("[^%w_%.%-]", "_") end
		end
		known.prefix =
			string.format('<mem tokens="%s" type="%s">%d</mem>\n', size_label(known.tokens), kind, record.pos)
		known.extra = mote.tokens.estimate(known.prefix)
	end
	memo[record] = known
	return known
end

-- An accepted fold's summary already stands in the block, so the call that
-- wrote it keeps only the start.
local function clipped_calls(mote, records, index)
	local record = records[index]
	local wanted = false
	for _, call in ipairs(calls_of(record)) do
		wanted = wanted or call.name == COMPRESS
	end
	if not wanted then return nil end
	local known = memo[record]
	if known.calls ~= nil then return known.calls or nil end
	local outcomes, calls, changed = {}, mote.json.array(), false
	for i = index + 1, #records do
		local entry = records[i].entry
		if not entry or entry.kind == "assistant" or entry.kind == "user" then break end
		if entry.kind == "tool" and entry.outcome then
			outcomes[entry.outcome.id] = tostring(entry.outcome.content or "")
		end
	end
	for _, call in ipairs(calls_of(record)) do
		local next_call, outcome = call, outcomes[call.id]
		if call.name == COMPRESS and outcome == nil then return nil end
		if call.name == COMPRESS and outcome:find("^Compressed blocks:") and type(call.args) == "string" then
			local ok, args = pcall(mote.json.decode, call.args)
			if ok and type(args) == "table" and type(args.ranges) == "table" then
				local shortened = false
				for _, range in ipairs(args.ranges) do
					if
						type(range) == "table"
						and type(range.summary) == "string"
						and #range.summary > CLIPPED_SUMMARY
					then
						range.summary, shortened = head(range.summary, CLIPPED_SUMMARY) .. "…", true
					end
				end
				if shortened then
					next_call = copy_table(call)
					next_call.args, changed = mote.json.encode(args), true
				end
			end
		end
		calls[#calls + 1] = next_call
	end
	known.calls = changed and calls or false
	return known.calls or nil
end

local function shortened(mote, record)
	local known = memo[record]
	if known.short == nil then
		local text = text_of(record.entry)
		local marker = string.format("\n\n...[truncated for context space; original ~%d tokens]...\n\n", known.tokens)
		known.short = false
		if type(text) == "string" and #text > KEEP_HEAD + KEEP_TAIL + #marker then
			local entry = with_text(record.entry, head(text, KEEP_HEAD) .. marker .. tail(text, KEEP_TAIL))
			known.short =
				{ entry = entry, tokens = mote.tokens.estimate_message({ kind = "conversation", entry = entry }) }
		end
	end
	return known.short or nil
end

local function block_depth(block)
	local max = 0
	for _, child in ipairs(block.children or {}) do
		max = math.max(max, block_depth(child))
	end
	return max + 1
end

-- Visit records and blocks in history order.
local function each(view, on_record, on_block)
	local records, blocks = view.records or {}, view.blocks or {}
	local i, j = 1, 1
	while i <= #records or j <= #blocks do
		local record, block = records[i], blocks[j]
		if block and (not record or block.first <= record.pos) then
			on_block(block)
			j = j + 1
		else
			on_record(record, i)
			i = i + 1
		end
	end
end

-- The request-only content of a record, or nil when history is used as is.
local function changed_entry(mote, view, record, index, clips)
	local short = clips and clips[record.pos] and shortened(mote, record)
	if short then return short.entry, short.tokens end
	local calls = clipped_calls(mote, view.records, index)
	if not calls then return nil end
	local entry = copy_table(record.entry)
	entry.reply = copy_table(entry.reply)
	entry.reply.calls = calls
	return entry, mote.tokens.estimate_message({ kind = "conversation", entry = entry })
end

local function walk(mote, blocks, view, clips, on_record, on_block, on_message)
	local names = {}
	each(view, function(record, index)
		local entry = record.entry
		if not entry then return end
		if entry.kind == "extension" then
			local message = feedback_message(entry)
			if message then on_message(record, message) end
			return
		end
		for _, call in ipairs(calls_of(record)) do
			names[call.id] = call.name
		end
		local known = measure(mote, blocks, record, names)
		local entry_now, tokens = changed_entry(mote, view, record, index, clips)
		on_record(record, known, entry_now, tokens or known.tokens)
	end, on_block)
end

function M.block_message(mote, blocks, block)
	local message, depth = blocks.summary_message(block), block_depth(block)
	local tag = string.format(
		'<mem tokens="%s" type="block" range="%d-%d" depth="%d">%s</mem>\n',
		size_label(mote.tokens.estimate_message(message)),
		block.first,
		block.last,
		depth,
		block.id
	)
	message.entry.text = tag .. message.entry.text
	return message, depth
end

-- Returns the request items, one reference row per visible message, and the
-- estimated cost. `clips` is a set of positions to show shortened.
function M.build(mote, blocks, view, guidance, clips)
	local items, refs, total = {}, {}, 0
	local function add_message(message)
		items[#items + 1] = { kind = "new", message = message }
		local tokens = mote.tokens.estimate_message(message)
		total = total + tokens
		return tokens
	end
	if guidance and guidance ~= "" then add_message({ kind = "instruction", text = guidance }) end
	walk(mote, blocks, view, clips, function(record, known, entry, tokens)
		if entry then
			if known.prefix then entry = with_text(entry, known.prefix .. text_of(entry)) end
			items[#items + 1] = { kind = "new", message = { kind = "conversation", entry = entry } }
		else
			items[#items + 1] = { kind = "history", first = record.pos, last = record.pos, prefix = known.prefix }
		end
		total = total + tokens + known.extra
		refs[#refs + 1] =
			{ pos = record.pos, kind = record.entry.kind, tokens = tokens + known.extra, tagged = known.prefix ~= nil }
	end, function(block)
		local message, depth = M.block_message(mote, blocks, block)
		local tokens = add_message(message)
		refs[#refs + 1] = {
			pos = block.last,
			first = block.first,
			last = block.last,
			depth = depth,
			kind = "block",
			tokens = tokens,
			tagged = true,
			block_id = block.id,
		}
	end, function(record, message)
		local tokens = add_message(message)
		refs[#refs + 1] = { pos = record.pos, kind = "extension", tokens = tokens, tagged = false }
	end)
	return items, refs, total
end

-- The same content as plain untagged messages, for a summarizing model.
function M.messages(mote, blocks, view, clips)
	local out, total = {}, 0
	local function add(message, tokens)
		out[#out + 1] = message
		total = total + (tokens or mote.tokens.estimate_message(message))
	end
	walk(
		mote,
		blocks,
		view,
		clips,
		function(record, _, entry, tokens) add({ kind = "conversation", entry = entry or record.entry }, tokens) end,
		function(block) add(blocks.summary_message(block)) end,
		function(_, message) add(message) end
	)
	return out, total
end

-- Add positions to `clips` until about `needed` tokens are saved: the largest
-- tool results first, then the largest messages. `keep` holds positions that
-- must stay whole. Returns the tokens saved.
function M.shorten(mote, blocks, view, clips, needed, keep)
	local tools, texts, names = {}, {}, {}
	for _, record in ipairs(view.records or {}) do
		local entry = record.entry
		if entry and entry.kind ~= "extension" then
			for _, call in ipairs(calls_of(record)) do
				names[call.id] = call.name
			end
			local known = measure(mote, blocks, record, names)
			if known.tokens >= MIN_SHORTEN_TOKENS and not clips[record.pos] and not (keep and keep[record.pos]) then
				local list = entry.kind == "tool" and tools or texts
				list[#list + 1] = record
			end
		end
	end
	local saved = 0
	for _, list in ipairs({ tools, texts }) do
		table.sort(list, function(a, b)
			if memo[a].tokens == memo[b].tokens then return a.pos < b.pos end
			return memo[a].tokens > memo[b].tokens
		end)
		for _, record in ipairs(list) do
			if saved >= needed then return saved end
			local short = shortened(mote, record)
			if short and short.tokens < memo[record].tokens then
				clips[record.pos] = true
				saved = saved + memo[record].tokens - short.tokens
			end
		end
	end
	return saved
end

M.size_label = size_label
return M
