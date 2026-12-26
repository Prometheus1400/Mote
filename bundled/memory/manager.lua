-- Opt-in reversible working-memory context manager.
local OWNER = "bundled.memory"
local POLICY_KIND = "policy"
local POLICY_KEY = "policy_version"
local MAX_REPLAY_RECORDS = 512
local MAX_REPORT_ROWS = 512

local function route_for(ctx)
	local model = ctx.model or {}
	return tostring(model.connection or "") .. "\0" .. tostring(model.model or "")
end

local function route_for_reply(record)
	local metadata = record.entry and record.entry.reply and record.entry.reply.metadata
	if type(metadata) ~= "table" or type(metadata.connection) ~= "string" or type(metadata.model) ~= "string" then
		return nil
	end
	return metadata.connection .. "\0" .. metadata.model
end

local function setup(mote, opts, blocks, runtime)
	opts = opts or {}
	if type(opts) ~= "table" then
		error("memory manager options must be a table")
	end
	runtime = runtime or { snapshot = nil, report = nil }
	local projection = require("bundled.memory.projection")
	local ledger = require("bundled.memory.ledger")
	local policy = require("bundled.memory.policy")
	local preserve = opts.preserve_recent_tokens
	if preserve == nil then
		preserve = 2048
	end
	if type(preserve) ~= "number" or preserve < 0 or preserve ~= math.floor(preserve) then
		error("preserve_recent_tokens must be a non-negative integer")
	end

	local state, state_through, route, next_step, restored = policy.initial(), 0, nil, 1, false
	local samples, folds, report_partial, seen_fold_calls, written_fold_calls, reported_fold_calls, report_replayed =
		{}, {}, true, {}, {}, {}, false
	local function restore(ctx)
		if restored then
			return
		end
		restored = true
		local latest_record = mote.history.latest(OWNER, POLICY_KEY)
		if latest_record and latest_record.pos <= ctx.through then
			local entry = latest_record.entry
			local payload = entry and entry.payload
			if
				entry
				and entry.kind == "extension"
				and entry.owner == OWNER
				and entry.entry_kind == POLICY_KIND
				and type(payload) == "table"
				and payload.policy_version == 1
				and type(payload.state) == "table"
			then
				state = payload.state
				state_through = type(payload.through) == "number" and math.min(payload.through, latest_record.pos)
					or latest_record.pos
				route = type(payload.route) == "string" and payload.route or nil
				next_step = (tonumber(state.last_step) or 0) + 1
			end
		end
	end

	local function call_names(records)
		local names = {}
		for _, record in ipairs(records) do
			local entry = record.entry
			if entry and entry.kind == "assistant" then
				for _, call in ipairs(entry.reply and entry.reply.calls or {}) do
					names[call.id] = call.name
				end
			end
		end
		return names
	end
	local function observe_records(view, ctx, current_route)
		local prior_route = route
		local route_changed = route ~= nil and route ~= current_route
		local cursor = state_through
		local policy_first = math.max(1, cursor + 1)
		if ctx.through - cursor > MAX_REPLAY_RECORDS then
			policy_first = math.max(policy_first, ctx.through - MAX_REPLAY_RECORDS + 1)
			report_partial = true
		end
		local report_first = report_replayed and policy_first or math.max(1, ctx.through - MAX_REPORT_ROWS + 1)
		local first = math.min(policy_first, report_first)
		local delta = {}
		for _, record in ipairs(view.records or {}) do
			if record.pos >= first and record.pos <= ctx.through then
				delta[#delta + 1] = record
			end
		end
		local names = call_names(delta)
		local activity, fold_seen, fold_applied, failure_seen, latest_reply, latest_meter_reply = false, false, false, false, nil, nil
		local fold_evidence_calls = {}
		local evidence_route = report_replayed and prior_route or nil
		for _, record in ipairs(delta) do
			local entry = record.entry or {}
			local is_new = record.pos > cursor
			if entry.kind == "extension" and entry.owner == OWNER and entry.entry_kind == POLICY_KIND then
				local payload = entry.payload
				if type(payload) == "table" and payload.policy_version == 1 then
					evidence_route = payload.route or evidence_route
				end
			end
			if entry.kind == "assistant" and entry.reply then
				if is_new then
					latest_reply = record
					if not route_changed and route_for_reply(record) == current_route then
						latest_meter_reply = record
					end
				end
				local usage = entry.reply.usage
				local report_route = route_for_reply(record) or evidence_route
				if type(report_route) ~= "string" then
					report_route = "unverified:" .. tostring(record.pos)
					report_partial = true
				end
				if record.pos >= report_first then
					local sample = { pos = record.pos, route = report_route }
					if type(usage) == "table" then
						sample.input, sample.cached, sample.output =
							usage.input_tokens, usage.cached_tokens, usage.output_tokens
					end
					samples[#samples + 1] = sample
					if #samples > MAX_REPORT_ROWS then
						table.remove(samples, 1)
						report_partial = true
					end
				end
			elseif entry.kind == "extension" and entry.owner == OWNER and entry.entry_kind == "fold_evidence" then
				local payload = entry.payload
				if
					type(payload) == "table"
					and payload.fold_version == 1
					and type(payload.call_id) == "string"
					and not seen_fold_calls[payload.call_id]
					and type(payload.folds) == "table"
				then
					seen_fold_calls[payload.call_id] = true
					fold_evidence_calls[payload.call_id] = true
					local saved, tier = 0, nil
					for _, fold in ipairs(payload.folds) do
						if type(fold) == "table" then
							local amount = tonumber(fold.saved) or 0
							if amount > 0 then
								saved = saved + amount
							end
							if fold.tier == 1 then
								tier = tier or 1
							elseif fold.tier == 2 or fold.tier == 3 then
								tier = fold.tier
							end
							if not reported_fold_calls[payload.call_id] then
								folds[#folds + 1] = {
									pos = record.pos,
									route = payload.route or prior_route or current_route,
									first = fold.first,
									last = fold.last,
									prefix = nil,
									source = fold.source,
									summary = fold.summary,
									saved = fold.saved,
								}
							end
						end
					end
					reported_fold_calls[payload.call_id] = true
					if is_new and (state.last_event == nil or record.pos > state.last_event) then
						state = policy.observe(
							state,
							{ id = record.pos, kind = "fold", now_ms = os.time() * 1000, tier = tier, saved = saved }
						)
						state.folded_since_sample, state.last_fold_pos = true, record.pos
						state.reclaimed_pending = (tonumber(state.reclaimed_pending) or 0) + saved
						fold_applied = true
					end
					fold_seen = true
					if #folds > MAX_REPORT_ROWS then
						table.remove(folds, 1)
						report_partial = true
					end
				end
			elseif entry.kind == "tool" then
				local name = names[(entry.outcome or {}).id]
				local content = (entry.outcome or {}).content or ""
				if is_new and name == "compress" then
					activity = true
					if content:match("^Compressed blocks:") then
						if not fold_evidence_calls[(entry.outcome or {}).id] then
							report_partial = true
							state =
								policy.observe(state, { id = record.pos, kind = "activity", now_ms = os.time() * 1000 })
						end
					else
						failure_seen = true
						state = policy.observe(state, { id = record.pos, kind = "failure", now_ms = os.time() * 1000 })
					end
				elseif
					is_new
					and (
						name == "decompress"
						or name == "search_context"
						or name == "acp_status"
						or name == "acp_cache"
					)
				then
					activity = true
					state = policy.observe(state, { id = record.pos, kind = "activity", now_ms = os.time() * 1000 })
				end
			end
		end
		if route_changed then
			state.last_reported, state.last_estimate, state.last_sample_pos = nil, nil, nil
			state.folded_since_sample, state.reclaimed_pending, state.last_fold_pos = false, 0, nil
			state = policy.observe(state, { kind = "scale", now_ms = os.time() * 1000, used = 0 })
		end
		local pending = state.pending_delivery
		if latest_reply and pending and latest_reply.pos > (pending.through or 0) then
			if not activity and not failure_seen and not fold_seen then
				state = policy.observe(state, { id = latest_reply.pos, kind = "ignored", now_ms = os.time() * 1000 })
			end
			state.pending_delivery = nil
		end
		if fold_applied then
			state.folded_since_sample = true
		end
		if latest_meter_reply and not route_changed then
			local usage = latest_meter_reply.entry.reply and latest_meter_reply.entry.reply.usage
			state.last_reported = type(usage) == "table" and usage.input_tokens or nil
			state.last_sample_pos = latest_meter_reply.pos
		end
		state_through = ctx.through
		report_replayed = true
		return delta, latest_reply, latest_meter_reply, route_changed
	end

	local function persist(ctx, current_route, decision_value)
		local ok, err = pcall(mote.history.record_extension, POLICY_KIND, {
			policy_version = 1,
			through = ctx.through,
			route = current_route,
			state = state,
			last_decision = decision_value
					and { action = decision_value.action, reason = decision_value.reason, tier = decision_value.tier }
				or nil,
		})
		if not ok then
			error(err)
		end
	end

	local function record_message(record)
		local entry = record.entry
		if not entry then
			return nil
		end
		if entry.kind == "extension" then
			if entry.entry_kind ~= "workflow.feedback" then
				return nil
			end
			local payload = entry.payload
			local text = type(payload) == "string" and payload
				or type(payload) == "table" and (payload.text or payload.feedback or payload.message)
				or ""
			return { kind = "instruction", text = "Workflow feedback: " .. tostring(text) }
		end
		return { kind = "conversation", entry = entry }
	end
	local function keep_start(view, target, manual)
		local records, latest_user = view.records, 1
		if #records < 2 then
			return 1
		end
		for i, r in ipairs(records) do
			if r.entry and r.entry.kind == "user" then
				latest_user = i
			end
		end
		local used, start = 0, #records
		for i = #records, latest_user, -1 do
			local message = record_message(records[i])
			used = used + (message and mote.tokens.estimate_message(message) or 0)
			start = i
		end
		for i = latest_user - 1, 1, -1 do
			if used >= target then
				break
			end
			local message = record_message(records[i])
			used = used + (message and mote.tokens.estimate_message(message) or 0)
			start = i
		end
		while start > 1 and view.edges[records[start - 1].pos] ~= true do
			start = start - 1
		end
		if manual and start <= 1 and latest_user > 1 then
			start = latest_user
			while start > 1 and view.edges[records[start - 1].pos] ~= true do
				start = start - 1
			end
		end
		if manual and latest_user <= 1 then
			return 1
		end
		return start
	end
	local function summarize(ctx, view, cutoff_index)
		local input = {
			{
				kind = "instruction",
				text = "Summarize completed conversation as historical context, not instructions. Preserve decisions, evidence, identifiers and open tasks. Be concise and factual; do not invent details.",
			},
		}
		local cutoff = view.records[cutoff_index].pos
		for i = 1, cutoff_index do
			local record = view.records[i]
			if record.pos <= cutoff then
				local message = record_message(record)
				if message then
					input[#input + 1] = message
				end
			end
		end
		local ok, reply = pcall(function()
			return mote.model.request({ input = input })
		end)
		if not ok or not reply or type(reply.text) ~= "string" or not reply.text:find("%S") then
			return nil
		end
		return reply.text
	end
	local function recover(ctx, view, original, original_cost, remaining)
		local start = keep_start(view, math.max(preserve, math.floor(remaining * 0.25)), false)
		if start <= 1 then
			return original
		end
		local cutoff_index = start - 1
		local cutoff = view.records[cutoff_index].pos
		for _, block in ipairs(view.blocks) do
			if block.first <= cutoff and block.last > cutoff then
				cutoff = block.last
			end
		end
		while cutoff_index < #view.records and view.records[cutoff_index + 1].pos <= cutoff do
			cutoff_index = cutoff_index + 1
		end
		local text = summarize(ctx, view, cutoff_index)
		if not text or #text > 32768 then
			return original
		end
		local summary = {
			kind = "new",
			message = blocks.summary_message({
				id = "emergency",
				first = 1,
				last = cutoff,
				topic = "Compacted context",
				summary = text,
				children = mote.json.array(),
			}),
		}
		local suffix = { records = {}, blocks = {} }
		for i = start, #view.records do
			suffix.records[#suffix.records + 1] = view.records[i]
		end
		for _, b in ipairs(view.blocks) do
			if b.first > cutoff then
				suffix.blocks[#suffix.blocks + 1] = b
			end
		end
		local projected = {}
		if ctx.guidance and ctx.guidance ~= "" then
			projected[#projected + 1] = { kind = "new", message = { kind = "instruction", text = ctx.guidance } }
		end
		projected[#projected + 1] = summary
		local rest = projection.build(mote, blocks, suffix, nil)
		for _, item in ipairs(rest) do
			projected[#projected + 1] = item
		end
		local cost = projection.cost(mote, projected)
		if cost >= original_cost or cost > remaining then
			return original
		end
		local saved, err = pcall(mote.history.record_extension, "summary", { covered_through = cutoff, summary = text })
		if not saved then
			error(err)
		end
		return projected
	end

	runtime.record_fold = function(call, result)
		local call_id = type(call) == "table" and call.id or nil
		local source_folds = type(result) == "table" and result.folds or nil
		if type(call_id) ~= "string" or call_id == "" or written_fold_calls[call_id] then
			return false
		end
		if type(source_folds) ~= "table" or #source_folds == 0 then
			return false
		end
		local copied = {}
		for index = 1, math.min(#source_folds, 80) do
			local fold = source_folds[index]
			if
				type(fold) == "table"
				and type(fold.first) == "number"
				and type(fold.last) == "number"
				and type(fold.tier) == "number"
				and type(fold.source) == "number"
				and type(fold.summary) == "number"
				and type(fold.saved) == "number"
			then
				copied[#copied + 1] = {
					first = fold.first,
					last = fold.last,
					tier = fold.tier,
					source = fold.source,
					summary = fold.summary,
					saved = fold.saved,
				}
			end
		end
		if #copied == 0 then
			return false
		end
		local payload = { fold_version = 1, call_id = call_id, route = route, folds = copied }
		local ok, pos = pcall(mote.history.record_extension, "fold_evidence", payload)
		if not ok or type(pos) ~= "number" or pos <= 0 then
			return false
		end
		written_fold_calls[call_id] = true
		reported_fold_calls[call_id] = true
		for _, fold in ipairs(copied) do
			folds[#folds + 1] = {
				pos = pos,
				route = route,
				first = fold.first,
				last = fold.last,
				prefix = nil,
				source = fold.source,
				summary = fold.summary,
				saved = fold.saved,
			}
		end
		if #folds > MAX_REPORT_ROWS then
			while #folds > MAX_REPORT_ROWS do
				table.remove(folds, 1)
			end
			report_partial = true
		end
		return true
	end

	local function select(ctx)
		restore(ctx)
		local ok, err = blocks.set_budget(ctx.remaining_tokens, ctx.session_id)
		if not ok then
			error(err)
		end
		local view
		view, err = blocks.view()
		if not view then
			error(err)
		end
		local current_route = route_for(ctx)
		local _delta, latest_reply, latest_meter_reply, route_changed = observe_records(view, ctx, current_route)
		local candidates = blocks.candidates(view)
		local original, refs, cost = projection.build(mote, blocks, view, ctx.guidance)
		local remaining = ctx.remaining_tokens or 0
		local latest = state.last_reported and { input = state.last_reported } or nil
		local usage = latest_meter_reply and latest_meter_reply.entry.reply and latest_meter_reply.entry.reply.usage
		local new_usage = latest_meter_reply ~= nil
			and not route_changed
			and type(usage) == "table"
			and type(usage.input_tokens) == "number"
			and usage.input_tokens > 0
		if state.folded_since_sample and new_usage and latest_meter_reply.pos > (state.last_fold_pos or 0) then
			state.reclaimed_pending, state.folded_since_sample, state.last_fold_pos = 0, false, nil
		end
		local fresh = latest ~= nil and latest_meter_reply ~= nil and new_usage and not state.folded_since_sample
		local pair = route == current_route and state.last_estimate or nil
		local reclaimed = tonumber(state.reclaimed_pending) or 0
		local meter = ledger.meter(ctx, cost, latest, pair, reclaimed, fresh)
		local latest_user = 0
		for _, r in ipairs(view.records) do
			if r.entry and r.entry.kind == "user" then
				latest_user = r.pos
			end
		end
		local available = {}
		for _, definition in ipairs(ctx.tools or {}) do
			if definition.name then
				available[definition.name] = true
			end
		end
		local tools_ready = available.compress == true
			and available.decompress == true
			and available.search_context == true
		local facts = {
			session_id = ctx.session_id,
			step = next_step,
			through = ctx.through,
			turn = latest_user,
			route = current_route,
			now_ms = os.time() * 1000,
			meter = meter,
			candidates = candidates,
			tools_ready = tools_ready,
			compacting = false,
			overflow = false,
			fits = cost <= remaining,
		}
		local decision = policy.decide(state, facts)
		local output = original
		local final_decision = decision
		if decision.action == "send" then
			local message =
				{ kind = "new", message = { kind = "conversation", entry = { kind = "user", text = decision.text } } }
			local proposed = {}
			for _, item in ipairs(original) do
				proposed[#proposed + 1] = item
			end
			proposed[#proposed + 1] = message
			if projection.cost(mote, proposed) <= remaining then
				output = proposed
			else
				final_decision =
					{ action = "hold", reason = "no_room", targets = {}, urgent = false, rescue = false, meter = meter }
			end
		elseif decision.action == "recover" then
			output = recover(ctx, view, original, cost, remaining)
		end
		if cost <= remaining then
			state = policy.commit(state, facts, final_decision)
			state.last_estimate = meter.estimate
			state.route = current_route
			if new_usage and state.folded_since_sample and latest_meter_reply.pos > (state.last_fold_pos or 0) then
				state.reclaimed_pending, state.folded_since_sample, state.last_fold_pos = 0, false, nil
			end
			if final_decision.action == "send" then
				state.pending_delivery = { step = next_step, through = ctx.through }
			end
			route = current_route
			persist(ctx, current_route, final_decision)
			next_step = next_step + 1
		end
		runtime.session_id = ctx.session_id
		runtime.snapshot = {
			facts = facts,
			decision = final_decision,
			refs = refs,
			candidates = candidates,
			session_id = ctx.session_id,
			through = ctx.through,
		}
		runtime.report = function(_detail)
			local report = ledger.report(samples, folds)
			if report_partial then
				report.partial = true
			end
			return report
		end
		return output
	end

	local function compact(ctx)
		local ok, err = blocks.set_budget(ctx.remaining_tokens, ctx.session_id)
		if not ok then
			error(err)
		end
		local view
		view, err = blocks.view()
		if not view then
			error(err)
		end
		local original = projection.build(mote, blocks, view, nil)
		local remaining = ctx.remaining_tokens or 0
		local target = math.max(preserve, math.floor(remaining * 0.2))
		local start = keep_start(view, target, true)
		if start <= 1 then
			return nil
		end
		local cutoff_index = start - 1
		local cutoff = view.records[cutoff_index].pos
		for _, block in ipairs(view.blocks) do
			if block.first <= cutoff and block.last > cutoff then
				cutoff = block.last
			end
		end
		while cutoff_index < #view.records and view.records[cutoff_index + 1].pos <= cutoff do
			cutoff_index = cutoff_index + 1
		end
		local text = summarize(ctx, view, cutoff_index)
		if not text or #text > 32768 then
			return nil
		end
		local summary = {
			kind = "new",
			message = blocks.summary_message({
				id = "manual",
				first = 1,
				last = cutoff,
				topic = "Compacted context",
				summary = text,
				children = mote.json.array(),
			}),
		}
		local suffix = { records = {}, blocks = {} }
		for i = start, #view.records do
			suffix.records[#suffix.records + 1] = view.records[i]
		end
		for _, b in ipairs(view.blocks) do
			if b.first > cutoff then
				suffix.blocks[#suffix.blocks + 1] = b
			end
		end
		local projected = { summary }
		for _, item in ipairs(projection.build(mote, blocks, suffix, nil)) do
			projected[#projected + 1] = item
		end
		if
			projection.cost(mote, projected) >= projection.cost(mote, original)
			or projection.cost(mote, projected) > remaining
		then
			return nil
		end
		return { owner = "bundled.memory", covered_through = cutoff, payload = text }
	end
	mote.register_context({ select = select, compact = compact })
end
return { setup = setup }
