local search = require("./search.lua")
local presentation = require("./presentation.lua")
local projection = require("./projection.lua")
local describe = require("./describe.lua")
local M = {}

function M.setup(mote, opts, blocks, runtime)
	opts, runtime = opts or {}, runtime or {}
	local function status()
		local value, err = blocks.status()
		if not value then return nil, err end
		local view, view_err = blocks.view()
		if not view then return nil, view_err end
		value.records = view.records or {}
		value.blocks = value.blocks or view.blocks or {}
		local _, refs = projection.build(mote, blocks, view, nil)
		value.refs = refs
		if blocks.candidates then value.candidates = blocks.candidates(view) end
		if runtime.figures then value.figures = runtime.figures.refresh() end
		return value
	end

	local function current_snapshot(current_session_id)
		local snapshot = runtime.snapshot
		if type(snapshot) ~= "table" then return nil end
		local bound = mote.history.bound()
		local snapshot_bound = snapshot.through or snapshot.bound or snapshot.facts and snapshot.facts.through
		local snapshot_session = snapshot.session_id or snapshot.facts and snapshot.facts.session_id
		local session_id = current_session_id or runtime.session_id
		if
			type(session_id) ~= "string"
			or snapshot_session ~= session_id
			or type(snapshot_bound) ~= "number"
			or snapshot_bound > bound
		then
			return nil
		end
		return snapshot
	end

	local function rejection_message(err, suppress_alternatives)
		local out = { "Compression failed: " .. tostring(err) }
		if suppress_alternatives then return out[1] end
		local ok, view = pcall(blocks.view)
		local candidates
		if ok and type(view) == "table" and type(blocks.candidates) == "function" then
			local candidates_ok, current = pcall(blocks.candidates, view)
			if candidates_ok and type(current) == "table" then candidates = current end
		end
		local spans = candidates and candidates.spans or {}
		if #spans == 0 then
			out[#out + 1] = "Current alternatives: none; inspect with infinite_context_status."
		else
			local count = math.min(3, #spans)
			for index = 1, count do
				local span = spans[index]
				out[#out + 1] = string.format(
					"Current alternative T%s %s–%s tokens≈%s",
					tostring(span.tier),
					tostring(span.first),
					tostring(span.last),
					tostring(span.tokens)
				)
			end
			if #spans > count then
				out[#out + 1] = string.format(
					"INCOMPLETE: %d more alternatives; inspect with infinite_context_status.",
					#spans - count
				)
			end
		end
		return table.concat(out, "\n")
	end

	local function cache(detail, first, limit)
		if type(runtime.report) ~= "function" then return "Cache report unavailable", false end
		local ok, report = pcall(runtime.report, detail)
		if not ok then return "Cache report unavailable: " .. tostring(report), false end
		return presentation.cache(report, detail, first, limit)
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
		for _, block in ipairs(roots or {}) do
			visit(block)
		end
		return found
	end

	local function recall(args)
		args = args or {}
		local data, err = blocks.load()
		if not data then return "Infinite context unavailable: " .. tostring(err), false end
		local selected = find_block(args.block_id, data.blocks)
		if not selected then return "Unknown block_id", false end

		local first = tonumber(args.first) or selected.first
		local last = tonumber(args.last) or selected.last
		if first < selected.first or last > selected.last or first > last then
			return "Recall range must be within the selected block", false
		end

		local spans = {}
		local function add_span(start_pos, end_pos)
			if start_pos <= end_pos then spans[#spans + 1] = { first = start_pos, last = end_pos } end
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
		if not s then return "Infinite context unavailable: " .. tostring(status_err), false end
		local token_cap = tonumber(s.available_tokens)
		if token_cap and token_cap > 0 then
			token_cap = math.max(1, token_cap - 64)
		else
			token_cap = nil
		end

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
						row = string.format(
							"summary %s [%d–%d] %s — %s",
							child.id,
							child.first,
							child.last,
							child.topic,
							child.summary
						)
						cost = mote.tokens.estimate_message({ kind = "instruction", text = row })
					else
						local pos = span.first + local_start
						local records = presentation.conversation(mote.history.read(pos, pos))
						local record = records[1]
						if record and record.entry and record.entry.kind ~= "extension" then
							row = presentation.record(mote, record, false)
							cost = mote.tokens.estimate_message({ kind = "conversation", entry = record.entry })
						else
							row = "position " .. tostring(pos) .. ": [not public conversation evidence]"
							cost = 1
						end
					end
					if
						#row > byte_cap
						or bytes + #row + 1 + header_reserve > byte_cap
						or (token_cap and tokens + (cost or 0) > token_cap)
					then
						if emitted == 0 then
							return "Evidence item exceeds the recall output budget; request a narrower range. For a large tool result, infinite_context_search can return a bounded matching excerpt.",
								false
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
		for _, row in ipairs(output) do
			out[#out + 1] = row
		end
		if offset + emitted < total_items then
			out[#out + 1] = string.format("MORE: continue with offset=%d", offset + emitted)
		end
		return table.concat(out, "\n")
	end

	local function inspect(args, session_id)
		local s, err = status()
		if not s then return "Infinite context status unavailable: " .. tostring(err), false end
		return presentation.status(current_snapshot(session_id), s, args or {})
	end

	-- What a tool returns. A text that says it did not work fails the call.
	local function outcome(call, text, worked)
		if worked == false then return { id = call.id, status = "failed", content = text } end
		return text
	end

	local function object(properties, required)
		return { type = "object", properties = properties, required = required or mote.json.array() }
	end
	local compression_schema = object({
		ranges = {
			type = "array",
			description = "Non-empty JSON array of range objects (native array, not a string); original-only folds default to 5,000 chars minimum.",
			items = {
				type = "object",
				properties = {
					first = {
						type = "integer",
						description = "Inclusive 1-based start position (integer from a tag, not a block ID).",
					},
					last = {
						type = "integer",
						description = "Inclusive end position (integer >= first). Both endpoints expand to include the whole tool exchange.",
					},
					topic = {
						type = "string",
						description = "Optional short label, max 256 bytes; omit for an automatic label.",
					},
					summary = {
						type = "string",
						description = "Faithful summary, default allowed 50-20,000 chars, must save tokens over source and child summaries.",
					},
				},
				required = { "first", "last", "summary" },
			},
		},
	}, { "ranges" })

	mote.tools.register({
		name = "infinite_context_compress",
		display = { label = "infinite-context", describe = describe.compress },
		description = [[Fold finished work into reversible blocks; originals stay in history. Batch related ranges in one call; span existing blocks from first to last to consolidate them. Keep active and protected recent work verbatim. Summaries keep exact identifiers, decisions, evidence and open objectives from child summaries too, without inventing detail. Valid ranges can fold even if others are rejected, so check the result before retrying. Nothing folded is a no-op, not a failure to retry. Example JSON arguments: {"ranges":[{"first":12,"last":28,"summary":"Increased retry backoff to 200ms; all 14 retry tests pass."}]}]],
		schema = compression_schema,
		handler = function(call)
			local ok, result, err, noop = pcall(blocks.compress, call.args or {})
			if not ok then return outcome(call, "Compression failed: " .. tostring(result), false) end
			if not result then
				if noop then return "Nothing folded: " .. tostring(err or "already folded") end
				return outcome(call, rejection_message(err or "rejected", runtime.suppress_retry_hints), false)
			end
			if type(runtime.record_fold) == "function" then pcall(runtime.record_fold, call, result) end
			if runtime.figures then runtime.figures.refresh() end
			return presentation.receipt(mote, result)
		end,
	})
	mote.tools.register({
		name = "infinite_context_recall",
		display = { label = "infinite-context", describe = describe.recall },
		description = [[Read a fold's evidence in bounded pages without removing it. Narrow first/last before paging; pass MORE's offset to continue. Byte budget is recall_max_bytes (default 12,000, clamped to 512-16,000) plus an available-token cap.]],
		schema = object({
			block_id = {
				type = "string",
				description = "Required block ID (e.g. b1) from a block tag, receipt or search.",
			},
			full = {
				type = "boolean",
				description = "Default false: child summaries + uncovered originals; true reads all originals in range.",
			},
			first = {
				type = "integer",
				description = "Inclusive start position inside the block; defaults to block first.",
			},
			last = {
				type = "integer",
				description = "Inclusive end position inside the block; defaults to block last.",
			},
			offset = {
				type = "integer",
				description = "0-based item offset into selected items, default 0; from MORE to continue.",
			},
			page_size = { type = "integer", description = "Max items per page, default 10, clamped to 1-25." },
		}, { "block_id" }),
		handler = function(call) return outcome(call, recall(call.args or {})) end,
	})
	mote.tools.register({
		name = "infinite_context_search",
		display = { label = "infinite-context", describe = describe.search },
		description = [[Find a case-insensitive literal substring in folded summaries and folded originals (not uncompressed text). Search first, then recall narrow positions. Scans stop at 2,000 records or 1,000,000 bytes; RESULT LIMIT or INCOMPLETE means matches may be missing.]],
		schema = object({
			query = { type = "string", description = "Required non-blank literal query (not a regular expression)." },
			limit = { type = "integer", description = "Max matches to return, default 5, clamped to 1-20." },
			first = {
				type = "integer",
				description = "Resume original scan at numeric position from INCOMPLETE's first=N; omit initially (skips summaries when set).",
			},
		}, { "query" }),
		handler = function(call)
			local s, err = status()
			if not s then return outcome(call, "Search unavailable: " .. tostring(err), false) end
			local args = call.args or {}
			return search.run(mote, args.query, args.limit, s.blocks, args.first)
		end,
	})
	mote.tools.register({
		name = "infinite_context_status",
		display = { label = "infinite-context", describe = describe.status },
		description = [[Inspect budget, folds, foldable ranges or messages and recent fold decisions. Listed sections share first/limit; follow MORE for the next page.]],
		schema = object({
			scope = {
				type = "string",
				enum = { "uncompressed", "compressed" },
				description = "uncompressed (default) or compressed.",
			},
			view = {
				type = "string",
				enum = { "ranges", "messages" },
				description = "ranges (default) or messages (uncompressed).",
			},
			first = {
				type = "integer",
				description = "1-based start row for listed sections, default 1 (values <1 become 1).",
			},
			limit = { type = "integer", description = "Max rows per listed section, default 20, clamped to 1-80." },
		}, mote.json.array()),
		handler = function(call)
			local context = call.context or call.ctx
			local session_id = call.session_id
			if session_id == nil and type(context) == "table" then session_id = context.session_id end
			return outcome(call, inspect(call.args or {}, session_id))
		end,
	})
	mote.tools.register({
		name = "infinite_context_cache",
		display = { label = "infinite-context", describe = describe.cache },
		description = [[Inspect prompt-cache and fold economics (relative token-cost assumptions, not dollars). Follow MORE with first to page full rows.]],
		schema = object({
			detail = {
				type = "string",
				enum = { "summary", "full" },
				description = "summary (default totals) or full (adds paged rows).",
			},
			first = {
				type = "integer",
				description = "1-based start row in full sections, default 1 (values <1 become 1).",
			},
			limit = { type = "integer", description = "Max rows per full section, default 80, clamped to 1-80." },
		}, mote.json.array()),
		handler = function(call)
			local args = call.args or {}
			local detail = args.detail == "full" and "full" or "summary"
			return outcome(call, cache(detail, args.first, args.limit))
		end,
	})
	local function answer(command, session_id)
		local detail, first, limit = command:match("^cache%s*(%S*)%s*(%d*)%s*(%d*)")
		if command:match("^cache") then
			return (cache(detail == "full" and "full" or "summary", tonumber(first), tonumber(limit)))
		end
		local id, first, last, offset = command:match("^recall%s+(%S+)%s*(%d*)%s*(%d*)%s*(%d*)")
		if id then
			return (
				recall({ block_id = id, first = tonumber(first), last = tonumber(last), offset = tonumber(offset) })
			)
		end
		local scope, view, page, limit = command:match("^status%s*(%S*)%s*(%S*)%s*(%d*)%s*(%d*)")
		if scope and scope ~= "" then
			return (
				inspect({ scope = scope, view = view, first = tonumber(page), limit = tonumber(limit) }, session_id)
			)
		end
		return (inspect({}, session_id))
	end
	mote.commands.register("infinite-context", function(ctx)
		if (ctx.args or "") == "" and runtime.inspect then return runtime.inspect(1) end
		mote.ui.notify(answer(ctx.args or "", ctx.session_id))
	end, {
		description = "Inspect infinite-context; /infinite-context status, cache [full], recall <id> [first] [last] [offset].",
	})
	return true
end

return M
