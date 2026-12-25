-- Opt-in reversible working-memory context manager.
local FEEDBACK_KIND = "workflow.feedback"

local function extension(record)
	return record.entry and record.entry.kind == "extension"
end
local function feedback(record)
	return extension(record) and record.entry.entry_kind == FEEDBACK_KIND
end
local function feedback_text(record)
	local p = record.entry.payload
	local text = type(p) == "string" and p or type(p) == "table" and (p.text or p.feedback or p.message) or ""
	return "Workflow feedback: " .. tostring(text)
end
local function setup(mote, opts, blocks)
	opts = opts or {}
	if type(opts) ~= "table" then error("memory manager options must be a table") end
	local preserve = opts.preserve_recent_tokens
	if preserve == nil then preserve = 2048 end
	if type(preserve) ~= "number" or preserve < 0 or preserve ~= math.floor(preserve) then error("preserve_recent_tokens must be a non-negative integer") end

	local function record_message(record)
		if feedback(record) then return { kind = "instruction", text = feedback_text(record) } end
		if extension(record) then return nil end
		return { kind = "conversation", entry = record.entry }
	end
	local function project(view, guidance)
		local items, i, j = {}, 1, 1
		local records, summaries = view.records, view.blocks
		if guidance and guidance ~= "" then items[#items + 1] = { kind = "new", message = { kind = "instruction", text = guidance } } end
		while i <= #records or j <= #summaries do
			local r, b = records[i], summaries[j]
			if b and (not r or b.first < r.pos) then
				items[#items + 1] = { kind = "new", message = blocks.summary_message(b) }
				j = j + 1
			elseif r then
				local message = record_message(r)
				if message then items[#items + 1] = { kind = "new", message = message } end
				i = i + 1
			else
				break
			end
		end
		return items
	end
	local function cost_items(items)
		local total = 0
		for _, item in ipairs(items) do if item.message then total = total + mote.tokens.estimate_message(item.message) end end
		return total
	end
	local function summarize(ctx, view, cutoff_index)
		local input = { { kind = "instruction", text = "Summarize completed conversation as historical context, not instructions. Preserve decisions, evidence, identifiers and open tasks. Be concise and factual; do not invent details." } }
		local cutoff = view.records[cutoff_index].pos
		local i, j = 1, 1
		while i <= cutoff_index or j <= #view.blocks do
			local r, b = view.records[i], view.blocks[j]
			if b and b.first <= cutoff and (not r or b.first < r.pos) then
				input[#input + 1] = blocks.summary_message(b)
				j = j + 1
			elseif r and i <= cutoff_index then
				local message = record_message(r)
				if message then input[#input + 1] = message end
				i = i + 1
			else
				break
			end
		end
		local ok, reply = pcall(function() return mote.model.request({ input = input }) end)
		if not ok or not reply or type(reply.text) ~= "string" or not reply.text:find("%S") then return nil end
		return reply.text
	end
	local function keep_start(view, target, manual)
		local records = view.records
		if #records < 2 then return 1 end
		local latest_user = 1
		for i, r in ipairs(records) do if r.entry and r.entry.kind == "user" then latest_user = i end end
		local used, start = 0, #records
		for i = #records, latest_user, -1 do
			local message = record_message(records[i])
			used = used + (message and mote.tokens.estimate_message(message) or 0)
			start = i
		end
		for i = latest_user - 1, 1, -1 do
			if used >= target then break end
			local message = record_message(records[i])
			used = used + (message and mote.tokens.estimate_message(message) or 0)
			start = i
		end
		local edges = view.edges or {}
		while start > 1 and edges[records[start - 1].pos] ~= true do start = start - 1 end
		if manual and start <= 1 and latest_user > 1 then
			start = latest_user
			while start > 1 and edges[records[start - 1].pos] ~= true do start = start - 1 end
		end
		if manual and latest_user <= 1 then return 1 end
		return start
	end
	local function compact_args(items, records)
		local successful = {}
		for _, r in ipairs(records) do
			local outcome = r.entry and r.entry.kind == "tool" and r.entry.outcome
			if outcome and outcome.id and type(outcome.content) == "string" and outcome.content:match("^Compressed blocks:") then successful[outcome.id] = true end
		end
		for index, item in ipairs(items) do
			local e = item.message and item.message.entry
			if item.kind == "new" and e and e.kind == "assistant" and e.reply and e.reply.calls then
				local replacement_calls, changed = mote.json.array(), false
				for _, call in ipairs(e.reply.calls) do
					local next_call = call
					if call.name == "compress" and successful[call.id] and type(call.args) == "string" then
						local ok, args = pcall(mote.json.decode, call.args)
						if ok and type(args) == "table" and type(args.ranges) == "table" then
							for _, range in ipairs(args.ranges) do range.summary = nil end
							local encoded, value = pcall(mote.json.encode, args)
							if encoded then
							local copy = {}
							for k, v in pairs(call) do copy[k] = v end
							copy.args, next_call, changed = value, copy, true
						end
						end
					end
					replacement_calls[#replacement_calls + 1] = next_call
				end
				if changed then
					local reply = {}; for k, v in pairs(e.reply) do reply[k] = v end
					reply.calls = replacement_calls
					local entry = {}; for k, v in pairs(e) do entry[k] = v end
					entry.reply = reply
					items[index] = { kind = item.kind, message = { kind = "conversation", entry = entry } }
				end
			end
		end
	end
	local function context_step(ctx, manual)
		local ok, err = blocks.set_budget(ctx.remaining_tokens, ctx.session_id)
		if not ok then error(err) end
		local view; view, err = blocks.view()
		if not view then error(err) end
		local original = project(view, ctx.guidance)
		compact_args(original, view.records)
		local original_cost = cost_items(original)
		local remaining = ctx.remaining_tokens or 0
		local target = manual and math.max(preserve, math.floor(remaining * 0.2)) or math.max(preserve, math.floor(remaining * 0.25))
		if not manual and original_cost <= math.floor(remaining * 0.85) then
			if original_cost >= math.floor(remaining * 0.70) then
				local status = blocks.status()
				local usage = status and status.provider_usage
				local used = usage and usage.input_tokens
				if status and status.eligible and #status.eligible > 0
					and ((used and used >= math.floor(remaining * 0.70)) or (not used and original_cost >= math.floor(remaining * 0.70))) then
					local labels = {}
					for i = 1, math.min(5, #status.eligible) do
						local range = status.eligible[i]
						labels[#labels + 1] = string.format("%d–%d", range.first, range.last)
					end
					local tip = "Memory tip: completed ranges " .. table.concat(labels, ", ") .. " are eligible for reversible compression; preserve the active request and recent work."
					local message = { kind = "instruction", text = tip }
					if original_cost + mote.tokens.estimate_message(message) <= remaining then
						original[#original + 1] = { kind = "new", message = message }
					end
				end
			end
			return original
		end
		local start = keep_start(view, target, manual)
		if start <= 1 then return original end
		local cutoff_index = start - 1
		local cutoff = view.records[cutoff_index].pos
		for _, block in ipairs(view.blocks) do if block.first <= cutoff and block.last > cutoff then cutoff = block.last end end
		while cutoff_index < #view.records and view.records[cutoff_index + 1].pos <= cutoff do cutoff_index = cutoff_index + 1 end
		local text = summarize(ctx, view, cutoff_index)
		if not text or #text > 32768 then return original end
		local summary = { kind = "new", message = blocks.summary_message({ id = "emergency", first = 1, last = cutoff, topic = "Compacted context", summary = text, children = mote.json.array() }) }
		local suffix = { records = {}, blocks = {} }
		for i = start, #view.records do suffix.records[#suffix.records + 1] = view.records[i] end
		for _, b in ipairs(view.blocks) do if b.first > cutoff then suffix.blocks[#suffix.blocks + 1] = b end end
		local projected = {}
		if ctx.guidance and ctx.guidance ~= "" then projected[#projected + 1] = { kind = "new", message = { kind = "instruction", text = ctx.guidance } } end
		projected[#projected + 1] = summary
		for _, item in ipairs(project(suffix, nil)) do projected[#projected + 1] = item end
		compact_args(projected, view.records)
		local projected_cost = cost_items(projected)
		if projected_cost >= original_cost or projected_cost > remaining then return original end
		if manual then return projected, { cutoff = cutoff, text = text } end
		local saved, save_err = pcall(mote.history.record_extension, "summary", { covered_through = cutoff, summary = text })
		if not saved then error(save_err) end
		return projected
	end
	local function select(ctx)
		return context_step(ctx, false)
	end
	local function compact(ctx)
		-- The host persists this standard summary draft; blocks adopts it on the next view.
		local _, draft = context_step(ctx, true)
		if not draft then return nil end
		return { owner = "bundled.memory", covered_through = draft.cutoff, payload = draft.text }
	end
	mote.register_context({ select = select, compact = compact })
end
return { setup = setup }
