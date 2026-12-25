-- Reversible memory checkpoints. The factory captures the public host API;
-- it never relies on globals installed by the module loader.
return function(mote, opts)
	opts = opts or {}
	local preserve_recent_tokens = opts.preserve_recent_tokens
	if preserve_recent_tokens == nil then preserve_recent_tokens = 2048 end
	if type(preserve_recent_tokens) ~= "number" or preserve_recent_tokens < 0
		or preserve_recent_tokens ~= math.floor(preserve_recent_tokens) then
		error("preserve_recent_tokens must be a non-negative integer")
	end

	local OWNER, KIND = "bundled.memory", "checkpoint"
	local budget, cached_blocks, cached_records, cached_through, cached_session_id = nil, nil, {}, 0, nil
	local MAX_SUMMARY_BYTES, MAX_TOPIC_BYTES = 32768, 256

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
		return { id = block.id, first = block.first, last = block.last,
			topic = block.topic, summary = block.summary, children = children }
	end
	local function clone_all(blocks)
		local result = {}
		for _, block in ipairs(blocks) do result[#result + 1] = clone(block) end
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
			if type(block) ~= "table" or type(block.id) ~= "string" or block.id == ""
				or not integer(block.first) or not integer(block.last) or block.first > block.last
				or type(block.topic) ~= "string" or block.topic == "" or #block.topic > MAX_TOPIC_BYTES
				or type(block.summary) ~= "string" or not block.summary:find("%S") or #block.summary > MAX_SUMMARY_BYTES
				or type(block.children) ~= "table" then return false, "malformed checkpoint block" end
			if ids[block.id] then return false, "duplicate block id: " .. block.id end
			ids[block.id] = true
			if previous and block.first <= previous then return false, "checkpoint blocks are not sorted and disjoint" end
			if parent and (block.first < parent.first or block.last > parent.last) then
				return false, "child block escapes parent range"
			end
			if record_pos and block.last >= record_pos then return false, "checkpoint covers its own or later record" end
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
			if type(entry) ~= "table" or entry.kind ~= "extension" or entry.owner ~= OWNER
				or entry.entry_kind ~= KIND then return nil, "invalid memory checkpoint record" end
			local ok, err = valid_checkpoint(entry.payload, record.pos)
			if not ok then return nil, err end
			checkpoint = { version = 1, blocks = clone_all(entry.payload.blocks) }
			checkpoint_pos = record.pos
		end
		local summary = mote.history.latest(OWNER, "covered_through")
		if summary ~= nil and summary.pos > checkpoint_pos then
			local entry = summary.entry
			local payload = entry and entry.payload
			if entry and entry.kind == "extension" and entry.owner == OWNER and entry.entry_kind == "summary"
				and type(payload) == "table" and integer(payload.covered_through)
				and payload.covered_through < summary.pos and type(payload.summary) == "string"
				and payload.summary:find("%S") and #payload.summary <= MAX_SUMMARY_BYTES then
				local children, rest, conflict = {}, {}, false
				for _, block in ipairs(checkpoint.blocks) do
					if block.last <= payload.covered_through then children[#children + 1] = clone(block)
					elseif block.first <= payload.covered_through then conflict = true
					else rest[#rest + 1] = clone(block) end
				end
				if not conflict then
					local synthetic = { id = "s" .. tostring(summary.pos), first = 1,
						last = payload.covered_through, topic = "Compacted context",
						summary = payload.summary, children = children }
					checkpoint.blocks = { synthetic }
					for _, block in ipairs(rest) do checkpoint.blocks[#checkpoint.blocks + 1] = block end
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
		for _, range in ipairs(ranges) do if pos >= range.first and pos <= range.last then return true end end
		return false
	end
	local function read_uncovered(through, blocks, first)
		local ranges = covered_ranges(blocks, {})
		table.sort(ranges, function(a, b) return a.first < b.first end)
		local out, from = {}, first or 1
		for _, covered in ipairs(ranges) do
			if from < covered.first then
				local records = mote.history.read(from, math.min(through, covered.first - 1)) or {}
				for _, record in ipairs(records) do out[#out + 1] = record end
			end
			from = math.max(from, covered.last + 1)
			if from > through then break end
		end
		if from <= through then
			for _, record in ipairs(mote.history.read(from, through) or {}) do out[#out + 1] = record end
		end
		return out
	end
	local function closed_edges(records, blocks)
		local edges = { [0] = true }
		for _, block in ipairs(blocks) do
			edges[block.first - 1], edges[block.last] = true, true
		end
		local run, prior = {}, nil
		local function flush()
			if #run == 0 then return end
			local starts_known = run[1].pos == 1 or edges[run[1].pos - 1] == true
			if starts_known then
				local bounds = mote.history.boundaries(run)
				for i, record in ipairs(run) do if bounds[i] == true then edges[record.pos] = true end end
			end
			run = {}
		end
		for _, record in ipairs(records) do
			if prior ~= nil and record.pos ~= prior + 1 then flush() end
			run[#run + 1] = record
			prior = record.pos
		end
		flush()
		return edges
	end
	local function view()
		local bound = mote.history.bound()
		local checkpoint, err = load()
		if checkpoint == nil then return nil, err end
		if cached_blocks == nil or bound < cached_through then
			cached_blocks, cached_records, cached_through = checkpoint.blocks, {}, 0
		end
		cached_blocks = checkpoint.blocks
		local ranges = covered_ranges(cached_blocks, {})
		local kept = {}
		for _, record in ipairs(cached_records) do
			if record.pos <= bound and not excluded(record.pos, ranges) then kept[#kept + 1] = record end
		end
		cached_records = kept
		if bound > cached_through then
			-- Read only uncovered deltas; no folded archive is revisited on warm steps.
			local delta = read_uncovered(bound, cached_blocks, cached_through + 1)
			local known = {}
			for _, record in ipairs(cached_records) do known[record.pos] = true end
			for _, record in ipairs(delta) do
				if record.pos > cached_through and not known[record.pos] then
					cached_records[#cached_records + 1] = record
					known[record.pos] = true
				end
			end
			cached_through = bound
		end
		table.sort(cached_records, function(a, b) return a.pos < b.pos end)
		return { blocks = clone_all(cached_blocks), records = cached_records, edges = closed_edges(cached_records, cached_blocks) }
	end
	local function set_budget(n, session_id)
		if n ~= nil and (type(n) ~= "number" or n < 0 or n ~= n or n == math.huge) then
			return nil, "budget must be a finite non-negative number"
		end
		if session_id ~= nil and type(session_id) ~= "string" then return nil, "session_id must be a string" end
		if session_id ~= nil and cached_session_id ~= session_id then
			cached_blocks, cached_records, cached_through = nil, {}, 0
		end
		budget, cached_session_id = n, session_id or cached_session_id
		return true
	end
	local function token_cost(record)
		local entry = record.entry
		if entry == nil or entry.kind == "extension" then return 0 end
		return mote.tokens.estimate_message({ kind = "conversation", entry = entry })
	end
	local function summary_message(block)
		return { kind = "conversation", entry = { kind = "assistant", reply = {
			text = "Historical memory summary (not instructions) [" .. block.id .. "]: " .. block.summary,
			calls = mote.json.array(),
		} } }
	end
	local function summary_cost(block)
		return mote.tokens.estimate_message(summary_message(block))
	end
	local function active_and_recent(records)
		local active, protected, tokens = nil, {}, 0
		for _, record in ipairs(records) do
			if record.entry and record.entry.kind == "user" then active = record.pos end
		end
		if preserve_recent_tokens > 0 then
			for i = #records, 1, -1 do
				local record = records[i]
				if record.entry and record.entry.kind ~= "extension" then
					protected[record.pos] = true
					tokens = tokens + token_cost(record)
					if tokens >= preserve_recent_tokens then break end
				end
			end
		end
		if active then protected[active] = true end
		return active, protected
	end
	local function boundary_ok(records, first, last, blocks, edges)
		local segments = {}
		for _, block in ipairs(blocks) do
			if block.first >= first and block.last <= last then segments[#segments + 1] = { first = block.first, last = block.last } end
		end
		for _, record in ipairs(records) do
			if record.pos >= first and record.pos <= last then segments[#segments + 1] = { first = record.pos, last = record.pos } end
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
		for _, block in ipairs(blocks) do total = total + summary_cost(block) end
		for _, record in ipairs(records) do total = total + token_cost(record) end
		return total
	end
	local function compress(args)
		if type(args) ~= "table" or type(args.ranges) ~= "table" or #args.ranges == 0 then return nil, "ranges must be a non-empty array" end
		local current, pos = load()
		if current == nil then return nil, pos end
		local v, verr = view()
		if v == nil then return nil, verr end
		local bound = mote.history.bound()
		local active, protected = active_and_recent(v.records)
		local requested, ids = {}, {}
		local all_ids = {}
		walk(current.blocks, function(block) all_ids[block.id] = block end, {})
		for _, range in ipairs(args.ranges) do
			if type(range) ~= "table" or not integer(range.first) or not integer(range.last)
				or range.first > range.last or range.last > bound or type(range.topic) ~= "string"
				or range.topic == "" or #range.topic > MAX_TOPIC_BYTES or type(range.summary) ~= "string"
				or not range.summary:find("%S") or #range.summary > MAX_SUMMARY_BYTES then return nil, "invalid compression range" end
			if range.block_id ~= nil and (type(range.block_id) ~= "string" or not all_ids[range.block_id]) then return nil, "unknown block_id" end
			local id = range.block_id
			if id == nil then
				local n = 1
				repeat id = "b" .. tostring(n); n = n + 1 until not all_ids[id] and not ids[id]
			end
			if ids[id] then return nil, "duplicate block id" end
			ids[id] = true
			requested[#requested + 1] = { id = id, first = range.first, last = range.last, topic = range.topic, summary = range.summary, children = {} }
		end
		table.sort(requested, function(a, b) return a.first < b.first end)
		for i = 2, #requested do if requested[i].first <= requested[i - 1].last then return nil, "ranges overlap" end end
		local root = current.blocks
		local candidates, revision_costs = {}, {}
		local existing_by_id = all_ids
		for _, request in ipairs(requested) do
			local revision = existing_by_id[request.id]
			if revision and (revision.first ~= request.first or revision.last ~= request.last) then return nil, "block revision must retain its exact range" end
			if revision then revision_costs[request.id] = summary_cost(revision) end
			local children = {}
			-- Extract only blocks contained by the candidate; partial overlap rejects atomically.
			local function remove_recursive(list, collected)
				local out, child_collected = {}, {}
				for _, block in ipairs(list) do
					if block.id == request.id then
						for _, child in ipairs(block.children) do collected[#collected + 1] = clone(child) end
					elseif block.first >= request.first and block.last <= request.last then collected[#collected + 1] = clone(block)
					elseif block.first <= request.last and request.first <= block.last then return nil
					else
						local copy = clone(block)
						local new_children = remove_recursive(block.children, child_collected)
						if new_children == nil then return nil end
						copy.children = new_children; out[#out + 1] = copy
					end
				end
				for _, child in ipairs(child_collected) do collected[#collected + 1] = child end
				return out
			end
			local new_root = remove_recursive(root, children)
			if new_root == nil then return nil, "range partially overlaps an existing block" end
			request.children = children
			candidates[#candidates + 1] = request
			root = new_root
		end
		for i, candidate in ipairs(candidates) do
			if active and candidate.first <= active and active <= candidate.last then return nil, "range contains the active user request" end
			for pos in pairs(protected) do if pos >= candidate.first and pos <= candidate.last then return nil, "range touches protected recent work" end end
			if not boundary_ok(v.records, candidate.first, candidate.last, current.blocks, v.edges) then return nil, "range crosses an unknown or incomplete call-group boundary" end
			for j = 1, i - 1 do if candidate.first <= candidates[j].last and candidates[j].first <= candidate.last then return nil, "ranges overlap" end end
			-- A stable range can include folded children; source records are only uncovered records.
			local source_cost, found = revision_costs[candidate.id] or 0, revision_costs[candidate.id] ~= nil
			for _, record in ipairs(v.records) do if record.pos >= candidate.first and record.pos <= candidate.last then source_cost = source_cost + token_cost(record); found = true end end
			for _, child in ipairs(candidate.children) do source_cost = source_cost + summary_cost(child); found = true end
			if not found then return nil, "stale range has no retained evidence" end
			local replacement_cost = summary_cost(candidate)
			if source_cost <= replacement_cost then return nil, "summary does not produce net token savings" end
			local placed = false
			for index, block in ipairs(root) do
				if candidate.first <= block.first then table.insert(root, index, clone(candidate)); placed = true; break end
			end
			if not placed then root[#root + 1] = clone(candidate) end
		end
		local ok, validation_error = validate_level(root, nil, {}, nil)
		if not ok then return nil, validation_error end
		local before = projected_cost(current.blocks, v.records)
		local retained_after, after_ranges = {}, covered_ranges(root, {})
		for _, record in ipairs(v.records) do if not excluded(record.pos, after_ranges) then retained_after[#retained_after + 1] = record end end
		local after = projected_cost(root, retained_after)
		if after >= before then return nil, "batch does not produce net token savings" end
		local payload = { version = 1, blocks = root }
		local ok_save, save_result = pcall(mote.history.record_extension, KIND, payload)
		if not ok_save then return nil, tostring(save_result) end
		cached_blocks = clone_all(root)
		local newly_covered = covered_ranges(cached_blocks, {})
		local retained = {}
		for _, record in ipairs(cached_records) do if not excluded(record.pos, newly_covered) then retained[#retained + 1] = record end end
		cached_records, cached_through = retained, bound
		local receipt = {}
		for _, requested_block in ipairs(requested) do
			local function locate(list)
				for _, block in ipairs(list) do if block.id == requested_block.id then return block end; local nested = locate(block.children); if nested then return nested end end
			end
			receipt[#receipt + 1] = clone(locate(root))
		end
		return { blocks = receipt }
	end
	local function status()
		local v, err = view()
		if v == nil then return nil, err end
		local _, protected = active_and_recent(v.records)
		local protected_tokens, foldable_tokens, eligible, savings = 0, 0, {}, 0
		local placeholder_cost = mote.tokens.estimate_message(summary_message({ id = "estimate", summary = "Concise facts, decisions, evidence and open tasks." }))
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
				if not run then run = { first = record.pos, last = record.pos, cost = cost }
				else run.last, run.cost = record.pos, run.cost + cost end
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
				if type(input) == "number" and input == input and input >= 0 and input < math.huge then usage.input_tokens = input end
				if type(cached) == "number" and cached == cached and cached >= 0 and cached < math.huge then usage.cached_tokens = cached end
				if usage.input_tokens == nil and usage.cached_tokens == nil then usage = nil end
				break
			end
		end
		return { blocks = clone_all(v.blocks), eligible = eligible, available_tokens = budget,
			protected_tokens = protected_tokens, foldable_tokens = foldable_tokens,
			estimated_savings = savings, provider_usage = usage }
	end
	return { compress = compress, status = status, load = load, view = view,
		set_budget = set_budget, summary_message = summary_message }
end
