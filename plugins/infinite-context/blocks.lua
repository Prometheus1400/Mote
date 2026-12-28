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
			if record.entry and record.entry.kind == "user" and not record.shell then active = record.pos end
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
	local function boundary_ok(records, first, last, blocks, edges)
		local segments = {}
		for _, block in ipairs(blocks) do
			if block.first >= first and block.last <= last then
				segments[#segments + 1] = { first = block.first, last = block.last }
			end
		end
		for _, record in ipairs(records) do
			if record.pos >= first and record.pos <= last then
				segments[#segments + 1] = { first = record.pos, last = record.pos }
			end
		end
		table.sort(segments, function(a, b) return a.first < b.first end)
		local next_pos = first
		for _, segment in ipairs(segments) do
			if segment.first ~= next_pos then return false end
			next_pos = segment.last + 1
		end
		return next_pos == last + 1 and edges[first - 1] == true and edges[last] == true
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
		local bound = mote.history.bound()
		local active, protected = active_and_recent(v.records)
		local requested, ids = {}, {}
		local all_ids = {}
		walk(current.blocks, function(block) all_ids[block.id] = block end, {})
		local index_by_pos = {}
		for index, record in ipairs(v.records) do
			index_by_pos[record.pos] = index
		end
		-- A call-only reply shows no tag, so a range that starts at its first
		-- result means the whole group.
		local function group_start(first)
			local index = index_by_pos[first]
			local before = index and index > 1 and v.records[index - 1]
			local entry, opener = index and v.records[index].entry, before and before.entry
			if
				entry
				and entry.kind == "tool"
				and before.pos == first - 1
				and v.edges[before.pos] ~= true
				and opener
				and opener.kind == "assistant"
				and (opener.reply.text or "") == ""
			then
				return before.pos
			end
			return first
		end
		for _, range in ipairs(args.ranges) do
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
				return nil,
					string.format(
						"summary too short (%d characters, minimum %d); keep the range's key information",
						length,
						min_summary_chars
					)
			end
			if length > max_summary_chars or #range.summary > MAX_SUMMARY_BYTES then
				return nil, string.format("summary too long (%d characters, maximum %d)", length, max_summary_chars)
			end
			if range.block_id ~= nil and (type(range.block_id) ~= "string" or not all_ids[range.block_id]) then
				return nil, "unknown block_id"
			end
			local id = range.block_id
			if id == nil then
				local n = 1
				repeat
					id = "b" .. tostring(n)
					n = n + 1
				until not all_ids[id] and not ids[id]
			end
			if ids[id] then return nil, "duplicate block id" end
			ids[id] = true
			requested[#requested + 1] = {
				id = id,
				first = group_start(range.first),
				last = range.last,
				topic = range.topic,
				summary = range.summary,
				children = {},
			}
		end
		table.sort(requested, function(a, b) return a.first < b.first end)
		for i = 2, #requested do
			if requested[i].first <= requested[i - 1].last then return nil, "ranges overlap" end
		end
		local root = current.blocks
		local candidates, revision_costs = {}, {}
		local existing_by_id = all_ids
		for _, request in ipairs(requested) do
			local revision = existing_by_id[request.id]
			if revision and (revision.first ~= request.first or revision.last ~= request.last) then
				return nil, "block revision must retain its exact range"
			end
			if revision then revision_costs[request.id] = summary_cost(revision) end
			local children = {}
			-- Extract only blocks contained by the candidate; partial overlap rejects atomically.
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
			if new_root == nil then return nil, "range partially overlaps an existing block" end
			request.children = children
			candidates[#candidates + 1] = request
			root = new_root
		end
		-- The minimum covers the whole call, and only when it folds originals.
		local total_chars, originals_only = 0, true
		for _, candidate in ipairs(candidates) do
			if #candidate.children > 0 or revision_costs[candidate.id] then originals_only = false end
			for _, record in ipairs(v.records) do
				if record.pos >= candidate.first and record.pos <= candidate.last then
					total_chars = total_chars + record_chars(record)
				end
			end
		end
		local fold_metrics = {}
		local function block_depth(block)
			local child_depth = 0
			for _, child in ipairs(block.children or {}) do
				child_depth = math.max(child_depth, block_depth(child))
			end
			return child_depth + 1
		end
		for i, candidate in ipairs(candidates) do
			if active and candidate.first <= active and active <= candidate.last then
				return nil, "range contains the active user request"
			end
			for pos in pairs(protected) do
				if pos >= candidate.first and pos <= candidate.last then
					return nil, "range touches protected recent work"
				end
			end
			if not boundary_ok(v.records, candidate.first, candidate.last, current.blocks, v.edges) then
				return nil, "range crosses an unknown or incomplete call-group boundary"
			end
			for j = 1, i - 1 do
				if candidate.first <= candidates[j].last and candidates[j].first <= candidate.last then
					return nil, "ranges overlap"
				end
			end
			-- A stable range can include folded children; source records are only uncovered records.
			local source_cost, found = revision_costs[candidate.id] or 0, revision_costs[candidate.id] ~= nil
			for _, record in ipairs(v.records) do
				if record.pos >= candidate.first and record.pos <= candidate.last then
					source_cost = source_cost + token_cost(record)
					found = true
				end
			end
			for _, child in ipairs(candidate.children) do
				source_cost = source_cost + summary_cost(child)
				found = true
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
		local after = projected_cost(root, retained_after)
		if after >= before then return nil, "batch does not produce net token savings" end
		local payload = { version = 1, blocks = root }
		local ok_save, save_result = pcall(mote.history.record_extension, KIND, payload)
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
	local function status()
		local v, err = view()
		if v == nil then return nil, err end
		local _, protected = active_and_recent(v.records)
		local protected_tokens, foldable_tokens, eligible, savings = 0, 0, {}, 0
		local placeholder_cost = mote.tokens.estimate_message(
			summary_message({ id = "estimate", summary = "Concise facts, decisions, evidence and open tasks." })
		)
		local run
		local function finish_run()
			if not run then return end
			if v.edges[run.last] == true then
				local estimate = math.max(0, run.cost - placeholder_cost)
				if estimate > 0 then
					run.estimated_savings = estimate
					run.cost = nil
					savings = savings + estimate
					eligible[#eligible + 1] = run
				end
			end
			run = nil
		end
		for _, record in ipairs(v.records) do
			local cost = token_cost(record)
			if protected[record.pos] then
				protected_tokens = protected_tokens + cost
				finish_run()
			else
				if record.entry and record.entry.kind ~= "extension" then foldable_tokens = foldable_tokens + cost end
				if not run then
					run = { first = record.pos, last = record.pos, cost = cost }
				else
					run.last, run.cost = record.pos, run.cost + cost
				end
				if v.edges[record.pos] == true then finish_run() end
			end
		end
		local usage
		for i = #v.records, 1, -1 do
			local entry = v.records[i].entry
			local provider = entry and entry.kind == "assistant" and entry.reply and entry.reply.usage
			if type(provider) == "table" then
				local input, cached = provider.input_tokens, provider.cached_tokens
				usage = {}
				if type(input) == "number" and input == input and input >= 0 and input < math.huge then
					usage.input_tokens = input
				end
				if type(cached) == "number" and cached == cached and cached >= 0 and cached < math.huge then
					usage.cached_tokens = cached
				end
				if usage.input_tokens == nil and usage.cached_tokens == nil then usage = nil end
				break
			end
		end
		return {
			blocks = clone_all(v.blocks),
			eligible = eligible,
			available_tokens = budget,
			protected_tokens = protected_tokens,
			foldable_tokens = foldable_tokens,
			estimated_savings = savings,
			provider_usage = usage,
		}
	end
	local function candidates(v)
		v = v or view()
		if not v then return { spans = {}, protected = {}, pending = { 0, 0, 0 }, counts = { 0, 0, 0 } } end
		local active, protected_set = active_and_recent(v.records)
		-- Match compress's closed-call-group boundary rule: any protected member
		-- protects the complete group, and unknown edges protect the remaining run.
		local groups, group, group_protected = {}, {}, {}
		for _, record in ipairs(v.records) do
			group[#group + 1] = record
			if v.edges[record.pos] == true then
				groups[#groups + 1], group = group, {}
			end
		end
		if #group > 0 then groups[#groups + 1] = group end
		for _, members in ipairs(groups) do
			local intersects = false
			for _, record in ipairs(members) do
				if protected_set[record.pos] then
					intersects = true
					break
				end
			end
			if intersects then
				for _, record in ipairs(members) do
					if not protected_set[record.pos] then group_protected[record.pos] = true end
					protected_set[record.pos] = true
				end
			end
		end
		local protected, by_pos = {}, {}
		for _, record in ipairs(v.records) do
			by_pos[record.pos] = record
		end
		for pos in pairs(protected_set) do
			local record = by_pos[pos]
			protected[#protected + 1] = {
				first = pos,
				last = pos,
				tokens = record and token_cost(record) or 0,
				reason = pos == active and "active" or group_protected[pos] and "group" or "recent",
			}
		end
		table.sort(protected, function(a, b) return a.first < b.first end)
		local spans, pending, counts = {}, { 0, 0, 0 }, { 0, 0, 0 }
		local function blocked(first, last)
			for pos in pairs(protected_set) do
				if pos >= first and pos <= last then return true end
			end
		end
		local function add(tier, first, last, tokens, chars, ids, count)
			spans[#spans + 1] =
				{ first = first, last = last, tier = tier, tokens = tokens, chars = chars or 0, ids = ids or {} }
			pending[tier] = pending[tier] + tokens
			if tier > 1 then counts[tier] = counts[tier] + (count or 0) end
		end
		-- T1 recommendations use closed contiguous original-record runs. Existing manual
		-- compress calls are validated independently and retain their smaller-range behavior.
		local run
		local function flush()
			if not run then return end
			if
				run.chars >= min_range_chars
				and run.tokens >= 200
				and v.edges[run.last] == true
				and v.edges[run.first - 1] == true
			then
				add(1, run.first, run.last, run.tokens, run.chars)
			end
			run = nil
		end
		for _, record in ipairs(v.records) do
			local entry = record.entry or {}
			local tokens = token_cost(record)
			if protected_set[record.pos] or entry.kind == "extension" then
				flush()
			else
				if run and record.pos ~= run.last + 1 then flush() end
				if not run then run = { first = record.pos, last = record.pos, tokens = 0, chars = 0 } end
				run.last, run.tokens = record.pos, run.tokens + tokens
				run.chars = run.chars + record_chars(record)
			end
		end
		flush()
		local function depth(block)
			local max = 0
			for _, child in ipairs(block.children or {}) do
				max = math.max(max, depth(child))
			end
			return max + 1
		end
		local active_blocks = {}
		-- Only top-level blocks are projected. Children are retained archive, not
		-- active source candidates; depth is used solely to choose the next tier.
		for _, block in ipairs(v.blocks or {}) do
			local d = depth(block)
			if d == 1 or d == 2 then active_blocks[#active_blocks + 1] = { block = block, depth = d } end
		end
		table.sort(active_blocks, function(a, b) return a.block.first < b.block.first end)
		local function metadata_only_gap(first, last)
			for pos = first + 1, last - 1 do
				local record = by_pos[pos]
				if not record or not record.entry or record.entry.kind ~= "extension" then return false end
			end
			return true
		end
		local function groups(target_depth, tier)
			local group = {}
			local function finish()
				if #group >= 2 then
					local first, last, tokens, ids = group[1].block.first, group[#group].block.last, 0, {}
					for _, item in ipairs(group) do
						local b = item.block
						local msg = summary_message(b)
						tokens = tokens + summary_cost(b)
						ids[#ids + 1] = b.id
					end
					if not blocked(first, last) and boundary_ok(v.records, first, last, v.blocks, v.edges) then
						add(tier, first, last, tokens, 0, ids, #group)
					end
				end
				group = {}
			end
			for _, item in ipairs(active_blocks) do
				local b = item.block
				if
					item.depth ~= target_depth
					or (#group > 0 and not metadata_only_gap(group[#group].block.last, b.first))
				then
					finish()
				end
				if item.depth == target_depth and not blocked(b.first, b.last) then
					group[#group + 1] = item
				else
					finish()
				end
			end
			finish()
		end
		groups(1, 2)
		groups(2, 3)
		table.sort(spans, function(a, b)
			if a.first == b.first then return a.tier < b.tier end
			return a.first < b.first
		end)
		return { spans = spans, protected = protected, pending = pending, counts = counts }
	end
	return {
		token_cost = token_cost,
		active_and_recent = active_and_recent,
		compress = compress,
		status = status,
		load = load,
		view = view,
		set_budget = set_budget,
		summary_message = summary_message,
		candidates = candidates,
	}
end
