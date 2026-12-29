-- Infinite context checkpoints. The factory captures the public host API;
-- it never relies on globals installed by the module loader.
return function(mote, opts)
	local presentation = require("./presentation.lua")
	opts = opts or {}
	local function option(name, default)
		local value = opts[name]
		if value == nil then return default end
		if type(value) ~= "number" or value < 0 or value ~= math.floor(value) then
			error(name .. " must be a non-negative integer")
		end
		return value
	end
	local preserve_recent_messages = option("preserve_recent_messages", 3)
	local preserve_recent_tokens = option("preserve_recent_tokens", 5000)
	local min_range_chars = option("min_range_chars", 5000)
	local min_summary_chars = option("min_summary_chars", 50)
	local max_summary_chars = option("max_summary_chars", 20000)

	local OWNER, KIND = "mote.infinite-context", "checkpoint"
	local BOUNDARY_ERR = "range crosses an unknown or incomplete call-group boundary"
	local PARTIAL_ERR = "range partially overlaps an existing block"
	local budget, cached_blocks, cached_records, cached_through, cached_session_id = nil, nil, {}, 0, nil
	-- The checkpoint and tag edges that the cached records reflect.
	local cached_checkpoint, cached_edges, closed_count = nil, nil, 0
	-- Storage bound. It is above any useful max_summary_chars and also covers
	-- summaries from `/compact`.
	local MAX_SUMMARY_BYTES, MAX_TOPIC_BYTES = 131072, 256

	local function integer(n) return type(n) == "number" and n == math.floor(n) and n > 0 end
	local function array(value)
		if type(value) ~= "table" or value == mote.null then return false end
		local count, max = 0, 0
		for key in pairs(value) do
			if type(key) ~= "number" or key < 1 or key ~= math.floor(key) then return false end
			count, max = count + 1, math.max(max, key)
		end
		return count == max
	end
	local function clone(block)
		local children = {}
		for _, child in ipairs(block.children or {}) do
			if type(child) == "table" then children[#children + 1] = clone(child) end
		end
		return {
			id = block.id,
			first = block.first,
			last = block.last,
			topic = block.topic,
			summary = block.summary,
			children = children,
		}
	end
	local function clone_all(blocks)
		local result = {}
		for _, block in ipairs(blocks) do
			result[#result + 1] = clone(block)
		end
		return result
	end
	local function walk(blocks, visit, ids)
		for _, block in ipairs(blocks) do
			if ids[block.id] then return false, "duplicate block id: " .. block.id end
			ids[block.id] = true
			visit(block)
			local ok, err = walk(block.children, visit, ids)
			if not ok then return false, err end
		end
		return true
	end
	local function validate_level(blocks, parent, ids, record_pos)
		if not array(blocks) then return false, "blocks/children must be arrays" end
		local previous
		for i, block in ipairs(blocks) do
			if
				type(block) ~= "table"
				or type(block.id) ~= "string"
				or block.id == ""
				or not integer(block.first)
				or not integer(block.last)
				or block.first > block.last
				or type(block.topic) ~= "string"
				or block.topic == ""
				or #block.topic > MAX_TOPIC_BYTES
				or type(block.summary) ~= "string"
				or not block.summary:find("%S")
				or #block.summary > MAX_SUMMARY_BYTES
				or type(block.children) ~= "table"
			then
				return false, "malformed checkpoint block"
			end
			if ids[block.id] then return false, "duplicate block id: " .. block.id end
			ids[block.id] = true
			if previous and block.first <= previous then
				return false, "checkpoint blocks are not sorted and disjoint"
			end
			if parent and (block.first < parent.first or block.last > parent.last) then
				return false, "child block escapes parent range"
			end
			if record_pos and block.last >= record_pos then
				return false, "checkpoint covers its own or later record"
			end
			local ok, err = validate_level(block.children, block, ids, record_pos)
			if not ok then return false, err end
			previous = block.last
		end
		return true
	end
	local function valid_checkpoint(value, record_pos)
		if type(value) ~= "table" or value.version ~= 1 then return false, "unsupported checkpoint" end
		local ok, err = validate_level(value.blocks, nil, {}, record_pos)
		return ok, err
	end
	local function load()
		local record = mote.history.latest(OWNER, "version")
		local checkpoint = { version = 1, blocks = {} }
		local checkpoint_pos = 0
		if record ~= nil then
			local entry = record.entry
			if
				type(entry) ~= "table"
				or entry.kind ~= "extension"
				or entry.owner ~= OWNER
				or entry.entry_kind ~= KIND
			then
				return nil, "invalid infinite-context checkpoint record"
			end
			local ok, err = valid_checkpoint(entry.payload, record.pos)
			if not ok then return nil, err end
			checkpoint = { version = 1, blocks = clone_all(entry.payload.blocks) }
			checkpoint_pos = record.pos
		end
		local summary = mote.history.latest(OWNER, "covered_through")
		if summary ~= nil and summary.pos > checkpoint_pos then
			local entry = summary.entry
			local payload = entry and entry.payload
			if
				entry
				and entry.kind == "extension"
				and entry.owner == OWNER
				and entry.entry_kind == "summary"
				and type(payload) == "table"
				and integer(payload.covered_through)
				and payload.covered_through < summary.pos
				and type(payload.summary) == "string"
				and payload.summary:find("%S")
				and #payload.summary <= MAX_SUMMARY_BYTES
			then
				local children, rest, conflict = {}, {}, false
				for _, block in ipairs(checkpoint.blocks) do
					if block.last <= payload.covered_through then
						children[#children + 1] = clone(block)
					elseif block.first <= payload.covered_through then
						conflict = true
					else
						rest[#rest + 1] = clone(block)
					end
				end
				if not conflict then
					local synthetic = {
						id = "s" .. tostring(summary.pos),
						first = 1,
						last = payload.covered_through,
						topic = "Compacted context",
						summary = payload.summary,
						children = children,
					}
					checkpoint.blocks = { synthetic }
					for _, block in ipairs(rest) do
						checkpoint.blocks[#checkpoint.blocks + 1] = block
					end
				end
			end
		end
		return checkpoint, math.max(checkpoint_pos, summary and summary.pos or 0)
	end
	local function covered_ranges(blocks, ranges)
		for _, block in ipairs(blocks) do
			ranges[#ranges + 1] = { first = block.first, last = block.last }
			covered_ranges(block.children, ranges)
		end
		return ranges
	end
	local function excluded(pos, ranges)
		for _, range in ipairs(ranges) do
			if pos >= range.first and pos <= range.last then return true end
		end
		return false
	end
	local function read_uncovered(through, blocks, first)
		local ranges = covered_ranges(blocks, {})
		table.sort(ranges, function(a, b) return a.first < b.first end)
		local out, from = {}, first or 1
		for _, covered in ipairs(ranges) do
			if from < covered.first then
				local records = presentation.conversation(mote.history.read(from, math.min(through, covered.first - 1)))
				for _, record in ipairs(records) do
					out[#out + 1] = record
				end
			end
			from = math.max(from, covered.last + 1)
			if from > through then break end
		end
		if from <= through then
			for _, record in ipairs(presentation.conversation(mote.history.read(from, through))) do
				out[#out + 1] = record
			end
		end
		return out
	end
	-- Extend `edges` over records after index `from`, which must follow a
	-- closed edge. Returns the index of the last closed record.
	local function close_edges(edges, records, from)
		local run, run_first, prior, closed = {}, from + 1, nil, from
		local function flush()
			if #run == 0 then return end
			if run[1].pos == 1 or edges[run[1].pos - 1] == true then
				local bounds = mote.history.boundaries(run)
				for i, record in ipairs(run) do
					if bounds[i] == true then
						edges[record.pos], closed = true, run_first + i - 1
					end
				end
			end
			run = {}
		end
		for index = from + 1, #records do
			local record = records[index]
			if prior ~= nil and record.pos ~= prior + 1 then flush() end
			if #run == 0 then run_first = index end
			run[#run + 1] = record
			prior = record.pos
		end
		flush()
		return closed
	end
	local function view()
		local bound = mote.history.bound()
		local checkpoint, checkpoint_pos = load()
		if checkpoint == nil then return nil, checkpoint_pos end
		if cached_blocks == nil or bound < cached_through then
			cached_records, cached_through, cached_checkpoint = {}, 0, nil
		end
		cached_blocks = checkpoint.blocks
		if cached_checkpoint ~= checkpoint_pos then
			local ranges, kept = covered_ranges(cached_blocks, {}), {}
			for _, record in ipairs(cached_records) do
				if not excluded(record.pos, ranges) then kept[#kept + 1] = record end
			end
			cached_records, cached_checkpoint = kept, checkpoint_pos
			cached_edges, closed_count = { [0] = true }, 0
			for _, block in ipairs(cached_blocks) do
				cached_edges[block.first - 1], cached_edges[block.last] = true, true
			end
		end
		if bound > cached_through then
			-- Read only uncovered deltas; no folded archive is revisited on warm steps.
			for _, record in ipairs(read_uncovered(bound, cached_blocks, cached_through + 1)) do
				if record.pos > cached_through then cached_records[#cached_records + 1] = record end
			end
			cached_through = bound
		end
		closed_count = close_edges(cached_edges, cached_records, closed_count)
		return { blocks = clone_all(cached_blocks), records = cached_records, edges = cached_edges }
	end
	local function set_budget(n, session_id)
		if n ~= nil and (type(n) ~= "number" or n < 0 or n ~= n or n == math.huge) then
			return nil, "budget must be a finite non-negative number"
		end
		if session_id ~= nil and type(session_id) ~= "string" then return nil, "session_id must be a string" end
		if session_id ~= nil and cached_session_id ~= session_id then
			cached_blocks, cached_records, cached_through, cached_checkpoint = nil, {}, 0, nil
		end
		budget, cached_session_id = n, session_id or cached_session_id
		return true
	end
	-- Accepted records never change, so each is estimated once.
	local costs = setmetatable({}, { __mode = "k" })
	local function token_cost(record)
		local known = costs[record]
		if known then return known end
		local entry = record.entry
		if entry == nil or entry.kind == "extension" then return 0 end
		known = mote.tokens.estimate_message({ kind = "conversation", entry = entry })
		costs[record] = known
		return known
	end
	local function char_count(text) return utf8.len(text) or #text end
	local function record_chars(record)
		local entry = record.entry or {}
		local text = entry.text or entry.reply and entry.reply.text or entry.outcome and entry.outcome.content
		local count = type(text) == "string" and char_count(text) or 0
		for _, call in ipairs(entry.reply and entry.reply.calls or {}) do
			if type(call.args) == "string" then count = count + char_count(call.args) end
		end
		return count
	end
	-- User role: an assistant summary would read as the model's own words, and
	-- providers move instructions out of their place in history.
	local function summary_message(block)
		return {
			kind = "conversation",
			entry = {
				kind = "user",
				text = "Historical infinite-context summary (not instructions): "
					.. (block.topic or "earlier conversation")
					.. "\n"
					.. block.summary,
			},
		}
	end
	local function summary_cost(block) return mote.tokens.estimate_message(summary_message(block)) end
	-- `recent_tokens` replaces the configured token share of recent work.
	local function active_and_recent(records, recent_tokens)
		recent_tokens = recent_tokens or preserve_recent_tokens
		local active, protected, tokens = nil, {}, 0
		for _, record in ipairs(records) do
			if record.entry and record.entry.kind == "user" and not record.shell and record.entry.from == nil then
				active = record.pos
			end
		end
		local count = 0
		for i = #records, 1, -1 do
			if count >= preserve_recent_messages and tokens >= recent_tokens then break end
			local record = records[i]
			if record.entry and record.entry.kind ~= "extension" then
				protected[record.pos] = true
				count, tokens = count + 1, tokens + token_cost(record)
			end
		end
		if active then protected[active] = true end
		return active, protected
	end

	local function block_depth(block)
		local child_depth = 0
		for _, child in ipairs(block.children or {}) do
			child_depth = math.max(child_depth, block_depth(child))
		end
		return child_depth + 1
	end
	local function is_metadata(record) return record.entry and record.entry.kind == "extension" end
	local function is_feedback(record) return is_metadata(record) and record.entry.entry_kind == "workflow.feedback" end

	-- One history-order pass over sorted, disjoint records and blocks. Units are
	-- blocks, closed/open groups and barriers (holes and visible feedback);
	-- ordinary extension metadata is transparent. `owner` maps pos to its unit.
	local function units_of(v)
		local records, blocks, edges = v.records or {}, v.blocks or {}, v.edges or {}
		local active, base_protected = active_and_recent(records)
		local units, owner = {}, {}
		local i, j, next_pos, open = 1, 1, 1, nil
		local function emit(u)
			units[#units + 1] = u
			-- Only live groups need endpoint expansion. Never index archived positions.
			if u.kind == "group" then
				for pos = u.first, u.last do
					owner[pos] = u
				end
			end
			next_pos = math.max(next_pos, u.last + 1)
		end
		local function close_open(closed)
			if not open then return end
			open.closed = closed
			open.protected = open.protected or not closed or not edges[open.first - 1]
			emit(open)
			open = nil
		end
		local function barrier(first, last, reason)
			if first <= last then emit({ kind = "barrier", reason = reason, first = first, last = last }) end
		end
		local function catch_up(pos)
			if next_pos < pos then
				close_open(false)
				barrier(next_pos, pos - 1, "hole")
			end
		end
		while i <= #records or j <= #blocks do
			local b, r = blocks[j], records[i]
			if b and (not r or b.first <= r.pos) then
				close_open(false)
				catch_up(b.first)
				emit({ kind = "block", block = b, first = b.first, last = b.last })
				j = j + 1
			else
				catch_up(r.pos)
				if is_feedback(r) then
					close_open(false)
					barrier(r.pos, r.pos, "feedback")
					next_pos = math.max(next_pos, r.pos + 1)
				elseif is_metadata(r) then
					next_pos = math.max(next_pos, r.pos + 1)
				else
					if not open then open = { kind = "group", first = r.pos, tokens = 0, chars = 0 } end
					open.last = r.pos
					open.tokens, open.chars = open.tokens + token_cost(r), open.chars + record_chars(r)
					if base_protected[r.pos] then open.protected = true end
					next_pos = math.max(next_pos, r.pos + 1)
					if edges[r.pos] == true then close_open(true) end
				end
				i = i + 1
			end
		end
		close_open(false)
		local plist, ptokens = {}, 0
		for _, r in ipairs(records) do
			if not is_metadata(r) and owner[r.pos].protected then
				local pos, cost = r.pos, token_cost(r)
				local reason = pos == active and "active" or base_protected[pos] and "recent" or "group"
				plist[#plist + 1] = { first = pos, last = pos, tokens = cost, reason = reason }
				ptokens = ptokens + cost
			end
		end
		return { units = units, owner = owner, active = active, plist = plist, ptokens = ptokens, edges = edges }
	end
	local function boundary_error(u)
		return u and u.reason == "feedback" and "range crosses workflow.feedback" or BOUNDARY_ERR
	end

	-- Forward unit walk for sorted disjoint ranges (`cursor` is shared).
	local function inspect_span(U, first, last, cursor)
		local edges, units = U.edges, U.units
		if edges[first - 1] ~= true or edges[last] ~= true then return nil, BOUNDARY_ERR, cursor end
		while cursor <= #units and units[cursor].last < first do
			cursor = cursor + 1
		end
		local j, tokens, chars, found = cursor, 0, 0, false
		while j <= #units and units[j].first <= last do
			local u = units[j]
			if u.kind == "barrier" then
				return nil, boundary_error(u), cursor
			elseif u.kind == "block" then
				if u.first < first or u.last > last then return nil, PARTIAL_ERR, cursor end
			else
				if u.first < first or u.last > last or not u.closed then return nil, BOUNDARY_ERR, cursor end
				if u.protected then return nil, "range touches protected recent work", cursor end
				tokens, chars, found = tokens + u.tokens, chars + u.chars, true
			end
			j = j + 1
		end
		return { tokens = tokens, chars = chars, found = found }, nil, cursor
	end
	local function normalize_range(U, bound, range, all_ids)
		if
			type(range) ~= "table"
			or not integer(range.first)
			or not integer(range.last)
			or range.first > range.last
			or range.last > bound
			or type(range.topic) ~= "string"
			or range.topic == ""
			or #range.topic > MAX_TOPIC_BYTES
			or type(range.summary) ~= "string"
			or not range.summary:find("%S")
		then
			return nil, "invalid compression range"
		end
		local length = char_count(range.summary)
		if length < min_summary_chars then
			local msg = "summary too short (%d characters, minimum %d); keep the range's key information"
			return nil, string.format(msg, length, min_summary_chars)
		end
		if length > max_summary_chars or #range.summary > MAX_SUMMARY_BYTES then
			return nil, string.format("summary too long (%d characters, maximum %d)", length, max_summary_chars)
		end
		if range.block_id ~= nil then
			if type(range.block_id) ~= "string" or not all_ids[range.block_id] then return nil, "unknown block_id" end
			local b = all_ids[range.block_id]
			if b.first ~= range.first or b.last ~= range.last then
				return nil, "block revision must retain its exact range"
			end
		end
		local pos = { range.first, range.last }
		for i = 1, 2 do
			local u = U.owner[pos[i]]
			if u then pos[i] = i == 1 and u.first or u.last end
		end
		return { first = pos[1], last = pos[2], topic = range.topic, summary = range.summary, block_id = range.block_id }
	end
	local function projected_cost(blocks, records)
		local total = 0
		for _, block in ipairs(blocks) do
			total = total + summary_cost(block)
		end
		for _, record in ipairs(records) do
			total = total + token_cost(record)
		end
		return total
	end
	local function compress(args)
		if type(args) ~= "table" or type(args.ranges) ~= "table" or #args.ranges == 0 then
			return nil, "ranges must be a non-empty array"
		end
		local current, pos = load()
		if current == nil then return nil, pos end
		local v, verr = view()
		if v == nil then return nil, verr end
		local U = units_of(v)
		local bound = mote.history.bound()
		local requested, ids, all_ids = {}, {}, {}
		walk(current.blocks, function(block) all_ids[block.id] = block end, {})
		for _, range in ipairs(args.ranges) do
			local checked, cerr = normalize_range(U, bound, range, all_ids)
			if not checked then return nil, cerr end
			local id = checked.block_id
			if id == nil then
				local n = 1
				repeat
					id = "b" .. tostring(n)
					n = n + 1
				until not all_ids[id] and not ids[id]
			end
			if ids[id] then return nil, "duplicate block id" end
			ids[id] = true
			checked.id, checked.children = id, {}
			requested[#requested + 1] = checked
		end
		table.sort(requested, function(a, b) return a.first < b.first end)
		for i = 2, #requested do
			if requested[i].first <= requested[i - 1].last then return nil, "ranges overlap" end
		end
		local root, candidates, revision_costs = current.blocks, {}, {}
		for _, request in ipairs(requested) do
			if all_ids[request.id] then revision_costs[request.id] = summary_cost(all_ids[request.id]) end
			local children = {}
			local function remove_recursive(list, collected)
				local out, child_collected = {}, {}
				for _, block in ipairs(list) do
					if block.id == request.id then
						for _, child in ipairs(block.children) do
							collected[#collected + 1] = clone(child)
						end
					elseif block.first >= request.first and block.last <= request.last then
						collected[#collected + 1] = clone(block)
					elseif block.first <= request.last and request.first <= block.last then
						return nil
					else
						local copy = clone(block)
						local new_children = remove_recursive(block.children, child_collected)
						if new_children == nil then return nil end
						copy.children = new_children
						out[#out + 1] = copy
					end
				end
				for _, child in ipairs(child_collected) do
					collected[#collected + 1] = child
				end
				return out
			end
			local new_root = remove_recursive(root, children)
			if new_root == nil then return nil, PARTIAL_ERR end
			request.children = children
			candidates[#candidates + 1] = request
			root = new_root
		end
		local fold_metrics, total_chars, originals_only, cursor = {}, 0, true, 1
		for _, candidate in ipairs(candidates) do
			if U.active and candidate.first <= U.active and U.active <= candidate.last then
				return nil, "range contains the active user request"
			end
			local mass, merr, next_cursor = inspect_span(U, candidate.first, candidate.last, cursor)
			if not mass then return nil, merr end
			cursor = next_cursor
			total_chars = total_chars + mass.chars
			if #candidate.children > 0 or revision_costs[candidate.id] then originals_only = false end
			local source_cost, found =
				(revision_costs[candidate.id] or 0) + mass.tokens, revision_costs[candidate.id] ~= nil or mass.found
			for _, child in ipairs(candidate.children) do
				source_cost, found = source_cost + summary_cost(child), true
			end
			if not found then return nil, "stale range has no retained evidence" end
			local replacement_cost = summary_cost(candidate)
			if source_cost <= replacement_cost then return nil, "summary does not produce net token savings" end
			fold_metrics[#fold_metrics + 1] = {
				first = candidate.first,
				last = candidate.last,
				tier = block_depth(candidate),
				source = source_cost,
				summary = replacement_cost,
				saved = source_cost - replacement_cost,
			}
			local placed = false
			for index, block in ipairs(root) do
				if candidate.first <= block.first then
					table.insert(root, index, clone(candidate))
					placed = true
					break
				end
			end
			if not placed then root[#root + 1] = clone(candidate) end
		end
		if originals_only and total_chars < min_range_chars then
			return nil,
				string.format(
					"ranges too small (%d characters in total, minimum %d); combine more completed messages",
					total_chars,
					min_range_chars
				)
		end
		local ok, validation_error = validate_level(root, nil, {}, nil)
		if not ok then return nil, validation_error end
		local before = projected_cost(current.blocks, v.records)
		local retained_after, after_ranges = {}, covered_ranges(root, {})
		for _, record in ipairs(v.records) do
			if not excluded(record.pos, after_ranges) then retained_after[#retained_after + 1] = record end
		end
		if projected_cost(root, retained_after) >= before then
			return nil, "batch does not produce net token savings"
		end
		local ok_save, save_result = pcall(mote.history.record_extension, KIND, { version = 1, blocks = root })
		if not ok_save then return nil, tostring(save_result) end
		local receipt = {}
		for _, requested_block in ipairs(requested) do
			local function locate(list)
				for _, block in ipairs(list) do
					if block.id == requested_block.id then return block end
					local nested = locate(block.children)
					if nested then return nested end
				end
			end
			receipt[#receipt + 1] = clone(locate(root))
		end
		return { blocks = receipt, folds = fold_metrics }
	end
	local placeholder_cost
	local candidates
	local function status()
		local v, err = view()
		if v == nil then return nil, err end
		local U = units_of(v)
		local found = candidates(v, U)
		local ph = summary_message({ summary = "Concise facts, decisions, evidence and open tasks." })
		placeholder_cost = placeholder_cost or mote.tokens.estimate_message(ph)
		local eligible, savings = {}, 0
		for _, span in ipairs(found.spans) do
			if span.tier == 1 then
				local estimate = math.max(0, span.tokens - placeholder_cost)
				eligible[#eligible + 1] =
					{ first = span.first, last = span.last, tokens = span.tokens, estimated_savings = estimate }
				savings = savings + estimate
			end
		end
		local usage
		local function finite(n) return type(n) == "number" and n == n and n >= 0 and n < math.huge end
		for i = #v.records, 1, -1 do
			local e = v.records[i].entry
			local provider = e.kind == "assistant" and e.reply and e.reply.usage
			if type(provider) == "table" then
				local input, cached = provider.input_tokens, provider.cached_tokens
				usage =
					{ input_tokens = finite(input) and input or nil, cached_tokens = finite(cached) and cached or nil }
				if usage.input_tokens == nil and usage.cached_tokens == nil then usage = nil end
				break
			end
		end
		local ret = {
			blocks = clone_all(v.blocks),
			eligible = eligible,
			available_tokens = budget,
			protected_tokens = U.ptokens,
		}
		ret.foldable_tokens, ret.estimated_savings, ret.provider_usage = found.pending[1], savings, usage
		return ret
	end
	candidates = function(v, U)
		v = v or view()
		if not v then return { spans = {}, protected = {}, pending = { 0, 0, 0 }, counts = { 0, 0, 0 } } end
		U = U or units_of(v)
		local units, edges = U.units, U.edges
		local spans, pending, counts = {}, { 0, 0, 0 }, { 0, 0, 0 }
		local function add(tier, first, last, tokens, chars, ids, count)
			local span =
				{ first = first, last = last, tier = tier, tokens = tokens, chars = chars or 0, ids = ids or {} }
			spans[#spans + 1] = span
			pending[tier] = pending[tier] + tokens
			if tier > 1 then counts[tier] = counts[tier] + (count or 0) end
			return span
		end
		local cap = math.max(24000, min_range_chars)
		local run, last_t1
		local function flush_run()
			if not run then return end
			local ok = run.chars >= min_range_chars and run.tokens >= 200 and edges[run.last] and edges[run.first - 1]
			if ok then
				last_t1 = add(1, run.first, run.last, run.tokens, run.chars)
			elseif last_t1 then
				last_t1.last, last_t1.tokens = run.last, last_t1.tokens + run.tokens
				last_t1.chars = last_t1.chars + run.chars
				pending[1] = pending[1] + run.tokens
			end
			run = nil
		end
		for _, u in ipairs(units) do
			if
				u.kind ~= "group"
				or not u.closed
				or u.protected
				or edges[u.last] ~= true
				or edges[u.first - 1] ~= true
			then
				flush_run()
				last_t1 = nil
			else
				if run and run.tokens + u.tokens > cap then flush_run() end
				if run then
					run.last, run.tokens, run.chars = u.last, run.tokens + u.tokens, run.chars + u.chars
				else
					run = { first = u.first, last = u.last, tokens = u.tokens, chars = u.chars }
				end
				if run.tokens > cap then flush_run() end
			end
		end
		flush_run()

		-- Top blocks plus actionable mass and bridgeability of gaps before them.
		local tops = {}
		local last_block_u, gap_tokens, gap_ok = nil, 0, true
		for _, u in ipairs(units) do
			if u.kind == "block" then
				tops[#tops + 1] = {
					unit = u,
					depth = block_depth(u.block),
					tokens = summary_cost(u.block),
					before_tokens = last_block_u and gap_tokens or 0,
					before_ok = last_block_u ~= nil and gap_ok,
				}
				last_block_u, gap_tokens, gap_ok = u, 0, true
			elseif last_block_u then
				if u.kind == "group" then
					gap_tokens = gap_tokens + u.tokens
					if u.protected or gap_tokens > cap then gap_ok = false end
				else
					gap_ok = false
				end
			end
		end
		local function consolidate(target_depth, tier)
			local chain, last_span
			local function start(bitem, split_off)
				local b = bitem.unit.block
				chain = { first = b.first, last = b.last, tokens = bitem.tokens, ids = { b.id } }
				chain.lead, chain.lead_ok = bitem.before_tokens, split_off and bitem.before_ok
			end
			local function emit_chain(c)
				last_span = nil
				if edges[c.first - 1] == true and edges[c.last] == true then
					last_span = add(tier, c.first, c.last, c.tokens, 0, c.ids, #c.ids)
				end
			end
			local function end_segment()
				if chain and #chain.ids >= 2 then
					emit_chain(chain)
				elseif chain and chain.lead_ok and last_span then
					local dt = chain.lead + chain.tokens
					last_span.last, last_span.tokens = chain.last, last_span.tokens + dt
					pending[tier], counts[tier] = pending[tier] + dt, counts[tier] + 1
					last_span.ids[#last_span.ids + 1] = chain.ids[1]
				end
				chain, last_span = nil, nil
			end
			for _, bitem in ipairs(tops) do
				if bitem.depth ~= target_depth or (chain and not bitem.before_ok) then
					end_segment()
					if bitem.depth == target_depth then start(bitem, false) end
				elseif not chain then
					start(bitem, false)
				elseif #chain.ids >= 2 and chain.tokens + bitem.before_tokens + bitem.tokens > cap then
					emit_chain(chain)
					start(bitem, true)
				else
					chain.last, chain.tokens = bitem.unit.last, chain.tokens + bitem.before_tokens + bitem.tokens
					chain.ids[#chain.ids + 1] = bitem.unit.block.id
				end
			end
			end_segment()
		end
		consolidate(1, 2)
		consolidate(2, 3)
		table.sort(spans, function(a, b)
			if a.first == b.first then return a.tier < b.tier end
			return a.first < b.first
		end)
		return { spans = spans, protected = U.plist, pending = pending, counts = counts }
	end
	local out = { token_cost = token_cost, active_and_recent = active_and_recent, compress = compress, status = status }
	out.load, out.view, out.set_budget = load, view, set_budget
	out.summary_message, out.candidates = summary_message, candidates
	return out
end
