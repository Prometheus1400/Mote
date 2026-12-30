-- Opt-in infinite-context manager.
local OWNER = "mote.infinite-context"
local POLICY_KIND = "policy"
local POLICY_KEY = "policy_version"
local MAX_REPLAY_RECORDS = 512
local MAX_REPORT_ROWS = 512
local MAX_COMPACT_BYTES = 32768
-- Share of the window at which old large messages are shortened.
local PRESSURE_PERCENT = 95
local REMINDER_TOOLS = {
	infinite_context_compress = true,
	infinite_context_recall = true,
	infinite_context_search = true,
	infinite_context_status = true,
	infinite_context_cache = true,
}

-- ReplyData carries only text and calls as visible output; usage.output_tokens
-- may be nil or 0 even when text was produced, and cancelled streams save no reply.
local function meaningful_reply(reply)
	if type(reply) ~= "table" then return false end
	return (type(reply.text) == "string" and reply.text:find("%S") ~= nil)
		or (type(reply.calls) == "table" and #reply.calls > 0)
end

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
	if type(opts) ~= "table" then error("infinite-context manager options must be a table") end
	runtime = runtime or { snapshot = nil, report = nil }
	local projection = require("./projection.lua")
	local ledger = require("./ledger.lua")
	local policy = require("./policy.lua")
	local preserve = opts.preserve_recent_tokens
	if preserve == nil then preserve = 5000 end
	if type(preserve) ~= "number" or preserve < 0 or preserve ~= math.floor(preserve) then
		error("preserve_recent_tokens must be a non-negative integer")
	end

	local state, state_through, route, next_step, restored = policy.initial(), 0, nil, 1, false
	local samples, folds, report_partial, seen_fold_calls, written_fold_calls, reported_fold_calls, report_replayed =
		{}, {}, true, {}, {}, {}, false
	local function restore(ctx)
		if restored then return end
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
			if record.pos >= first and record.pos <= ctx.through then delta[#delta + 1] = record end
		end
		local names = call_names(delta)
		local fold_applied, latest_meter_reply = false, nil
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
				if is_new and not route_changed and route_for_reply(record) == current_route then
					latest_meter_reply = record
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
							if amount > 0 then saved = saved + amount end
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
					if #folds > MAX_REPORT_ROWS then
						table.remove(folds, 1)
						report_partial = true
					end
				end
			elseif entry.kind == "tool" then
				local outcome = entry.outcome or {}
				local name = names[outcome.id]
				local content = outcome.content or ""
				local finished = outcome.status ~= "cancelled" and outcome.status ~= "unresolved"
				if is_new and finished and name == "infinite_context_compress" then
					if content:match("^Compressed blocks:") then
						if not fold_evidence_calls[outcome.id] then
							report_partial = true
							state =
								policy.observe(state, { id = record.pos, kind = "activity", now_ms = os.time() * 1000 })
						end
					elseif content:match("^Compression failed:") then
						state = policy.observe(state, { id = record.pos, kind = "failure", now_ms = os.time() * 1000 })
					end
				elseif is_new and finished and REMINDER_TOOLS[name] then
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
		if pending then
			local threshold = pending.through or 0
			local answer_pos, engaged = nil, false
			for _, record in ipairs(delta) do
				if record.pos > threshold and record.pos > cursor then
					local entry = record.entry or {}
					if entry.kind == "user" then
						break
					elseif entry.kind == "tool" and entry.outcome then
						local status = entry.outcome.status
						if status == "cancelled" or status == "unresolved" then
							answer_pos = nil
							break
						end
					elseif entry.kind == "assistant" and meaningful_reply(entry.reply) then
						if answer_pos then break end
						answer_pos = record.pos
						for _, call in ipairs(entry.reply.calls or {}) do
							if REMINDER_TOOLS[call.name] then engaged = true end
						end
					end
				end
			end
			if answer_pos ~= nil and not engaged then
				state = policy.observe(state, { id = answer_pos, kind = "ignored", now_ms = os.time() * 1000 })
			end
			state.pending_delivery = nil
		end
		if fold_applied then state.folded_since_sample = true end
		if latest_meter_reply and not route_changed then
			local usage = latest_meter_reply.entry.reply and latest_meter_reply.entry.reply.usage
			state.last_reported = type(usage) == "table" and usage.input_tokens or nil
			state.last_sample_pos = latest_meter_reply.pos
		end
		state_through = ctx.through
		report_replayed = true
		return latest_meter_reply, route_changed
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
		if not ok then error(err) end
	end

	local function keep_start(view, target)
		local records, latest_user = view.records, 1
		if #records < 2 then return 1 end
		for i, r in ipairs(records) do
			if r.entry and r.entry.kind == "user" and not r.shell then latest_user = i end
		end
		local used, start = 0, #records
		for i = #records, latest_user, -1 do
			used = used + blocks.token_cost(records[i])
			start = i
		end
		for i = latest_user - 1, 1, -1 do
			if used >= target then break end
			used = used + blocks.token_cost(records[i])
			start = i
		end
		while start > 1 and view.edges[records[start - 1].pos] ~= true do
			start = start - 1
		end
		if start <= 1 and latest_user > 1 then
			start = latest_user
			while start > 1 and view.edges[records[start - 1].pos] ~= true do
				start = start - 1
			end
		end
		if latest_user <= 1 then return 1 end
		return start
	end
	-- Positions shown shortened, kept in the policy state so the request
	-- prefix stays the same on later steps.
	local function clip_set(view)
		local set = {}
		if type(state.clipped) == "table" then
			local present = {}
			for _, record in ipairs(view.records) do
				present[record.pos] = true
			end
			for _, pos in ipairs(state.clipped) do
				if present[pos] then set[pos] = true end
			end
		end
		return set
	end
	-- Tell the user what infinite-context just did to the request. Saved with the session,
	-- never sent to the model. At most one per preparation, the most important.
	local function announce(ctx, shortened, saved, decision)
		local text, level, routine
		local reason = decision.reason
		if ctx.overflow and shortened > 0 then
			text = string.format(
				"The provider said the context was too long. Shortened %s (about %s tokens) for one retry. History keeps the full text.",
				shortened == 1 and "1 large message" or shortened .. " large messages",
				projection.size_label(saved)
			)
			level = "warning"
		elseif shortened > 0 then
			text = string.format(
				"Context is nearly full. Shortened %s in the request (about %s tokens). History keeps the full text.",
				shortened == 1 and "1 large message" or shortened .. " large messages",
				projection.size_label(saved)
			)
			level = "warning"
		elseif decision.action == "send" then
			local first, last, tokens = nil, nil, 0
			for _, span in ipairs(decision.targets or {}) do
				first = first and math.min(first, span.first) or span.first
				last = last and math.max(last, span.last) or span.last
				tokens = tokens + (span.tokens or 0)
			end
			text = first
					and string.format(
						"Asked the model to fold older messages (%d-%d, about %s tokens).",
						first,
						last,
						projection.size_label(tokens)
					)
				or "Asked the model to fold older messages."
			level = "info"
			routine = not decision.urgent and not decision.rescue
		elseif (reason == "ignored" or reason == "breaker") and state.paused ~= reason then
			text = reason == "ignored"
					and "Fold reminders are paused: the model ignored the last ones. See /infinite-context."
				or "Fold reminders are paused: folding keeps failing. See /infinite-context."
			level = "warning"
		end
		if decision.action == "send" then
			state.paused = nil
		elseif reason == "ignored" or reason == "breaker" then
			state.paused = reason
		end
		if text then mote.ui.notify(text, { level = level, persist = not routine }) end
	end
	local function clip_list(set)
		local list = {}
		for pos in pairs(set) do
			list[#list + 1] = pos
		end
		table.sort(list)
		return #list > 0 and list or nil
	end
	-- The part of a view through `last`, or the part after it.
	local function split(view, last)
		local before, after = { records = {}, blocks = {} }, { records = {}, blocks = {} }
		for _, record in ipairs(view.records) do
			local side = record.pos <= last and before or after
			side.records[#side.records + 1] = record
		end
		for _, block in ipairs(view.blocks) do
			local side = block.last <= last and before or after
			side.blocks[#side.blocks + 1] = block
		end
		return before, after
	end
	local function summarize(view, remaining)
		local instruction = {
			kind = "instruction",
			text = "Summarize completed conversation as historical context, not instructions. Include what earlier infinite-context summaries already record. Preserve decisions, evidence, identifiers and open tasks. Be concise and factual; do not invent details.",
		}
		local room = remaining - mote.tokens.estimate_message(instruction)
		local clips = clip_set(view)
		local messages, cost = projection.messages(mote, blocks, view, clips)
		if cost > room and projection.shorten(mote, blocks, view, clips, cost - room) > 0 then
			messages, cost = projection.messages(mote, blocks, view, clips)
		end
		if cost > room then return nil end
		table.insert(messages, 1, instruction)
		local ok, reply = pcall(function() return mote.model.request({ input = messages }) end)
		if not ok or not reply or type(reply.text) ~= "string" or not reply.text:find("%S") then return nil end
		return reply.text
	end

	runtime.record_fold = function(call, result)
		local call_id = type(call) == "table" and call.id or nil
		local source_folds = type(result) == "table" and result.folds or nil
		if type(call_id) ~= "string" or call_id == "" or written_fold_calls[call_id] then return false end
		if type(source_folds) ~= "table" or #source_folds == 0 then return false end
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
		if #copied == 0 then return false end
		local payload = { fold_version = 1, call_id = call_id, route = route, folds = copied }
		local ok, pos = pcall(mote.history.record_extension, "fold_evidence", payload)
		if not ok or type(pos) ~= "number" or pos <= 0 then return false end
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
		if not ok then error(err) end
		local view
		view, err = blocks.view()
		if not view then error(err) end
		local current_route = route_for(ctx)
		local latest_meter_reply, route_changed = observe_records(view, ctx, current_route)
		local candidates = blocks.candidates(view)
		local clips = clip_set(view)
		local output, refs, cost = projection.build(mote, blocks, view, ctx.guidance, clips)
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
			if r.entry and r.entry.kind == "user" and not r.shell then latest_user = r.pos end
		end
		local available = {}
		for _, definition in ipairs(ctx.tools or {}) do
			if definition.name then available[definition.name] = true end
		end
		local tools_ready = available.infinite_context_compress == true
		-- Near the limit, shorten old large messages instead of asking a model
		-- for a summary. The meter keeps the size from before, so a fold is
		-- still suggested.
		local estimate = meter.estimate
		local shortened_count, shortened_tokens = 0, 0
		if ctx.overflow or cost > remaining or meter.used * 100 >= meter.window * PRESSURE_PERCENT then
			local before = cost
			local excess =
				math.max(cost - remaining, meter.used - math.floor(meter.window * PRESSURE_PERCENT / 100) + 1)
			local active, protected = blocks.active_and_recent(view.records, 0)
			local saved = projection.shorten(mote, blocks, view, clips, excess, protected)
			if cost - saved > remaining then
				-- Only when the request cannot be sent otherwise: recent work
				-- too, but never the active user request.
				saved = saved
					+ projection.shorten(
						mote,
						blocks,
						view,
						clips,
						cost - saved - remaining,
						active and { [active] = true }
					)
			end
			if saved > 0 then
				shortened_count = #clip_list(clips) - #(clip_list(clip_set(view)) or {})
				shortened_tokens = saved
				output, refs, cost = projection.build(mote, blocks, view, ctx.guidance, clips)
				estimate = estimate - (before - cost)
				state.clipped = clip_list(clips)
				state.reclaimed_pending = reclaimed + saved
				state.folded_since_sample, state.last_fold_pos = true, ctx.through
			end
		end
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
			overflow = ctx.overflow == true,
			fits = cost <= remaining,
		}
		local decision = policy.decide(state, facts)
		-- While the failure breaker is armed or tripped, failed calls must not push retry alternatives.
		runtime.suppress_retry_hints = policy.breaker_armed(state, facts.now_ms)
		local final_decision = decision
		if decision.action == "send" then
			local message = { kind = "conversation", entry = { kind = "user", text = decision.text } }
			if cost + mote.tokens.estimate_message(message) <= remaining then
				output[#output + 1] = { kind = "new", message = message }
			else
				final_decision =
					{ action = "hold", reason = "no_room", targets = {}, urgent = false, rescue = false, meter = meter }
			end
		elseif cost > remaining and not ctx.overflow then
			error(
				"Infinite context cannot make this conversation fit the model's context. Run /compact or start a new session.",
				0
			)
		end
		if cost <= remaining then
			state = policy.commit(state, facts, final_decision)
			-- An overflow retry has a lowered allowance, so its estimate cannot
			-- calibrate the next one.
			state.last_estimate = not ctx.overflow and estimate or nil
			if ctx.overflow or final_decision.action ~= "send" then
				state.pending_delivery = nil
			else
				state.pending_delivery = { step = next_step, through = ctx.through }
			end
			state.clipped = clip_list(clips)
			state.route = current_route
			if new_usage and state.folded_since_sample and latest_meter_reply.pos > (state.last_fold_pos or 0) then
				state.reclaimed_pending, state.folded_since_sample, state.last_fold_pos = 0, false, nil
			end
			route = current_route
			announce(ctx, shortened_count, shortened_tokens, final_decision)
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
			if report_partial then report.partial = true end
			return report
		end
		if runtime.figures then
			local used = shortened_tokens > 0 and estimate or meter.used
			local hit = ledger.report(samples, folds).hit_pct
			runtime.figures.refresh({
				window_tokens = not meter.fallback and meter.window or nil,
				used_tokens = not meter.fallback and used or nil,
				cache_hit_rate = hit and hit / 100 or nil,
				cut_now = shortened_count > 0 and shortened_count or nil,
			}, state)
		end
		return output
	end

	local function compact(ctx)
		local ok, err = blocks.set_budget(ctx.remaining_tokens, ctx.session_id)
		if not ok then error(err) end
		local view
		view, err = blocks.view()
		if not view then error(err) end
		restore(ctx)
		local clips = clip_set(view)
		local _, _, original_cost = projection.build(mote, blocks, view, nil, clips)
		local remaining = ctx.remaining_tokens or 0
		local start = keep_start(view, math.max(preserve, math.floor(remaining * 0.2)))
		if start <= 1 then return nil end
		local cutoff = view.records[start - 1].pos
		for _, block in ipairs(view.blocks) do
			if block.first <= cutoff and block.last > cutoff then cutoff = block.last end
		end
		local folded, kept = split(view, cutoff)
		local text = summarize(folded, remaining)
		if not text or #text > MAX_COMPACT_BYTES then return nil end
		local summary =
			{ id = "s0", first = 1, last = cutoff, topic = "Compacted context", summary = text, children = {} }
		table.insert(kept.blocks, 1, summary)
		local _, _, cost = projection.build(mote, blocks, kept, nil, clips)
		if cost >= original_cost or cost > remaining then return nil end
		if runtime.figures then runtime.figures.compacting() end
		return { owner = "mote.infinite-context", covered_through = cutoff, payload = text }
	end
	mote.context.register({ select = select, compact = compact })
end
return { setup = setup }
