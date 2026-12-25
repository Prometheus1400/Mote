local search = require("bundled.memory.search")
local presentation = require("bundled.memory.presentation")
local M = {}

function M.setup(mote, opts, blocks)
	opts = opts or {}
	local function status()
		return blocks.status({})
	end

	local function find_block(id, roots)
		local found
		local function visit(block)
			if block.id == id then
				found = block
				return
			end
			for _, child in ipairs(block.children or {}) do
				if type(child) == "table" then visit(child) end
			end
		end
		for _, block in ipairs(roots or {}) do visit(block) end
		return found
	end

	local function recall(args)
		args = args or {}
		local data, err = blocks.load()
		if not data then return "Memory unavailable: " .. tostring(err) end
		local selected = find_block(args.block_id, data.blocks)
		if not selected then return "Unknown block_id" end

		local first = tonumber(args.first) or selected.first
		local last = tonumber(args.last) or selected.last
		if first < selected.first or last > selected.last or first > last then
			return "Recall range must be within the selected block"
		end

		local spans = {}
		local function add_span(start_pos, end_pos)
			if start_pos <= end_pos then
				spans[#spans + 1] = { first = start_pos, last = end_pos }
			end
		end
		if args.full == true then
			add_span(first, last)
		else
			local children = {}
			for _, child in ipairs(selected.children or {}) do
				if type(child) == "table" then children[#children + 1] = child end
			end
			table.sort(children, function(a, b) return a.first < b.first end)
			local cursor = first
			for _, child in ipairs(children) do
				if child.last >= first and child.first <= last then
					add_span(cursor, math.min(last, child.first - 1))
					spans[#spans + 1] = { summary = child }
					cursor = math.max(cursor, child.last + 1)
				end
			end
			add_span(cursor, last)
		end

		local segments, total_items = {}, 0
		for _, span in ipairs(spans) do
			local count = span.summary and 1 or span.last - span.first + 1
			segments[#segments + 1] = { span = span, count = count }
			total_items = total_items + count
		end
		local page_size = math.max(1, math.min(25, tonumber(args.page_size) or 10))
		local offset = math.max(0, math.floor(tonumber(args.offset) or 0))
		local byte_cap = math.max(512, math.min(16000, tonumber(opts.recall_max_bytes) or 12000))
		local s, status_err = status()
		if not s then return "Memory unavailable: " .. tostring(status_err) end
		local token_cap = tonumber(s.available_tokens)
		if token_cap and token_cap > 0 then token_cap = math.max(1, token_cap - 64) else token_cap = nil end

		local header_reserve = 96
		local output, bytes, tokens, emitted = {}, 0, 0, 0
		local skip, page_stopped = offset, false
		for _, segment in ipairs(segments) do
			if skip >= segment.count then
				skip = skip - segment.count
			else
				local span = segment.span
				local local_start = skip
				skip = 0
				while local_start < segment.count and emitted < page_size do
					local row, cost
					if span.summary then
						local child = span.summary
						row = string.format("summary %s [%d–%d] %s — %s", child.id, child.first, child.last, child.topic, child.summary)
						cost = mote.tokens.estimate_message({ kind = "instruction", text = row })
					else
						local pos = span.first + local_start
						local records = mote.history.read(pos, pos) or {}
						local record = records[1]
						if record and record.entry and record.entry.kind ~= "extension" then
							row = presentation.record(mote, record, false)
							cost = mote.tokens.estimate_message({ kind = "conversation", entry = record.entry })
						else
							row = "position " .. tostring(pos) .. ": [not public conversation evidence]"
							cost = 1
						end
					end
					if #row > byte_cap or bytes + #row + 1 + header_reserve > byte_cap
						or (token_cap and tokens + (cost or 0) > token_cap) then
						if emitted == 0 then
							return "Evidence item exceeds the recall output budget; request a narrower range. For a large tool result, search_context can return a bounded matching excerpt."
						end
						page_stopped = true
						break
					end
					output[#output + 1] = row
					bytes = bytes + #row + 1
					tokens = tokens + (cost or 0)
					emitted = emitted + 1
					local_start = local_start + 1
				end
				if page_stopped or emitted >= page_size then break end
			end
			if page_stopped or emitted >= page_size then break end
		end

		local out = { string.format("Evidence page offset=%d; items=%d; total_items=%d", offset, emitted, total_items) }
		for _, row in ipairs(output) do out[#out + 1] = row end
		if offset + emitted < total_items then
			out[#out + 1] = string.format("MORE: continue with offset=%d", offset + emitted)
		end
		return table.concat(out, "\n")
	end

	local function inspect()
		local s, err = status()
		if not s then return "Memory status unavailable: " .. tostring(err) end
		local out = { presentation.blocks(mote, s.blocks or {}) }
		out[#out + 1] = string.format(
			"Budget: available=%s tokens; protected=%s; foldable=%s; estimated savings=%s",
			tostring(s.available_tokens or "unknown"), tostring(s.protected_tokens or "unknown"),
			tostring(s.foldable_tokens or "unknown"), tostring(s.estimated_savings or "unknown"))
		out[#out + 1] = "Eligible ranges:"
		local eligible = s.eligible or {}
		for index = 1, math.min(#eligible, 80) do
			local range = eligible[index]
			out[#out + 1] = string.format("%s–%s", tostring(range.first), tostring(range.last))
		end
		if #eligible == 0 then
			out[#out + 1] = "(none)"
		elseif #eligible > 80 then
			out[#out + 1] = string.format("INCOMPLETE: showing 80 of %d eligible ranges.", #eligible)
		end
		local usage = s.provider_usage
		if usage then
			out[#out + 1] = string.format("Provider usage: input_tokens=%s; cached_tokens=%s",
				tostring(usage.input_tokens or "unknown"), tostring(usage.cached_tokens or "unknown"))
		else
			out[#out + 1] = "Provider usage: unavailable"
		end
		return table.concat(out, "\n")
	end

	local function object(properties, required)
		return { type = "object", properties = properties, required = required or mote.json.array() }
	end
	local compression_schema = object({
		ranges = { type = "array", items = { type = "object", properties = {
			first = { type = "integer" }, last = { type = "integer" },
			topic = { type = "string" }, summary = { type = "string" },
			block_id = { type = "string" },
		}, required = { "first", "last", "topic", "summary" } } },
	}, { "ranges" })

	mote.register_tool({
		name = "compress",
		description = "Summarize completed history ranges into reversible memory blocks.",
		schema = compression_schema,
		execute = function(call)
			local ok, result, err = pcall(blocks.compress, call.args or {})
			if not ok then return "Compression failed: " .. tostring(result) end
			if not result then return "Compression failed: " .. tostring(err or "rejected") end
			return presentation.receipt(mote, result)
		end,
	})
	mote.register_tool({
		name = "decompress",
		description = "Recall exact evidence in bounded pages. Default includes immediate child summaries; full returns original parent evidence once.",
		schema = object({
			block_id = { type = "string" }, full = { type = "boolean" }, first = { type = "integer" },
			last = { type = "integer" }, offset = { type = "integer" }, page_size = { type = "integer" },
		}, { "block_id" }),
		execute = function(call) return recall(call.args or {}) end,
	})
	mote.register_tool({
		name = "search_context",
		description = "Search nested summaries and folded originals with bounded reads and excerpts.",
		schema = object({ query = { type = "string" }, limit = { type = "integer" }, first = { type = "integer" } }, { "query" }),
		execute = function(call)
			local s, err = status()
			if not s then return "Search unavailable: " .. tostring(err) end
			local args = call.args or {}
			return search.run(mote, args.query, args.limit, s.blocks, args.first)
		end,
	})
	mote.register_tool({
		name = "acp_status",
		description = "Inspect blocks, eligible ranges, and estimated memory budget.",
		schema = object({}, mote.json.array()),
		execute = function() return inspect() end,
	})
	mote.register_command("memory", function(ctx)
		local id, first, last, offset = (ctx.args or ""):match("^recall%s+(%S+)%s*(%d*)%s*(%d*)%s*(%d*)")
		if id then
			return recall({ block_id = id, first = tonumber(first), last = tonumber(last), offset = tonumber(offset) })
		end
		return inspect()
	end, { description = "Inspect reversible memory; /memory recall <id> [first] [last] [offset]." })
	return true
end

return M
