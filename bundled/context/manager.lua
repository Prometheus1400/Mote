-- Bundled context manager (owner: bundled.context).
--
-- Policy: keep recent history verbatim, summarize older history into a
-- namespaced extension entry (kind "summary", owner stamped by the host),
-- and return ordered request-only messages for Rust to resolve. The
-- manager emits explicit messages built from its incremental cache rather
-- than history references, so warm steps never re-read the whole range
-- from the store (neither here nor during Rust resolution). Rust never
-- appends the request-only items, and it stamps/forges-checks the summary
-- owner on the manual-compact path.
--
-- Reads are incremental while this VM lives (warm): only positions after
-- the highest already-read position are fetched. On a cold start (fresh
-- VM, new session) the latest bundled summary is located first and only
-- history after its covered_through is read. A bundled summary appended
-- by manual compaction is adopted on the next warm fetch. Call groups (an
-- assistant tool request together with its outcomes) are never split by
-- a summary cutoff. Private extension entries (including other summaries)
-- are excluded from model input; workflow feedback is rendered as an
-- instruction instead. Feedback inside the recent window stays verbatim
-- (rendered); older feedback is rendered into the summary input rather
-- than pinning the cutoff forever.
--
-- Automatic compaction triggers near the budget limit (85% of the
-- remaining tokens, net of guidance), not only after it is exceeded.
-- Errors from `latest` and `record_extension` propagate to the host;
-- only model-request failure falls back (automatic path surfaces the
-- overflow through the Rust budget check).

---@class BundledToolCall
---@field id string?
---@field name string?
---@field args string?

---@class BundledAssistantReply
---@field text string?
---@field calls BundledToolCall[]?

---@class BundledToolOutcome
---@field id string?
---@field status string?
---@field content string?

---@class BundledContextEntry
---@field kind string?
---@field text string?
---@field reply BundledAssistantReply?
---@field outcome BundledToolOutcome?
---@field owner string?
---@field entry_kind string?
---@field payload any

---@class BundledContextRecord
---@field pos number
---@field entry BundledContextEntry?

---@class BundledContextManagerState
---@field session_id string?
---@field through number
---@field covered number
---@field summary_text string?
---@field records BundledContextRecord[]

---@class BundledContextManagerContext
---@field session_id string
---@field through number
---@field remaining_tokens number?
---@field guidance string?
---@field owner string?

---@class BundledContextItem
---@field kind string
---@field message table?

---@class BundledCompactDraft
---@field owner string?
---@field covered_through number
---@field payload string

---@class BundledModelReply
---@field text string?

local OWNER = "bundled.context"
local SUMMARY_KIND = "summary"
local FEEDBACK_KIND = "workflow.feedback"

---@type BundledContextManagerState
local state = {
	session_id = nil,
	through = 0,
	covered = 0,
	summary_text = nil,
	records = {}, -- cache of records with pos > covered, ascending
}

---@param text string
---@return number
local function estimate_text(text)
	if mote.estimate ~= nil then
		return mote.estimate(text)
	end
	return math.max(1, math.ceil(#text / 4))
end

---@param entry BundledContextEntry?
---@return string
local function entry_text(entry)
	if entry == nil then
		return ""
	end
	local kind = entry.kind
	if kind == "user" then
		return entry.text or ""
	end
	if kind == "assistant" then
		local reply = entry.reply or {}
		local parts = { reply.text or "" }
		for _, call in ipairs(reply.calls or {}) do
			parts[#parts + 1] = call.id or ""
			parts[#parts + 1] = call.name or ""
			parts[#parts + 1] = call.args or ""
		end
		return table.concat(parts, "\n")
	end
	if kind == "tool" then
		local outcome = entry.outcome or {}
		return table.concat({ outcome.id or "", outcome.status or "", outcome.content or "" }, "\n")
	end
	if kind == "extension" then
		local payload = entry.payload
		if type(payload) == "table" then
			if type(payload.summary) == "string" then
				return payload.summary
			end
			if type(payload.text) == "string" then
				return payload.text
			end
		end
		return ""
	end
	return ""
end

---@param record BundledContextRecord
---@return boolean
local function is_feedback(record)
	local entry = record.entry
	return entry ~= nil and entry.kind == "extension" and entry.entry_kind == FEEDBACK_KIND
end

---@param record BundledContextRecord
---@return boolean
local function is_extension(record)
	local entry = record.entry
	return entry ~= nil and entry.kind == "extension"
end

---@param record BundledContextRecord
---@return string
local function feedback_text(record)
	local payload = record.entry.payload
	local text = ""
	if type(payload) == "table" then
		text = payload.text or payload.feedback or payload.message or ""
	elseif type(payload) == "string" then
		text = payload
	end
	if text == "" then
		text = entry_text(record.entry)
	end
	return "Workflow feedback: " .. text
end

---@param record BundledContextRecord
---@return number
local function record_cost(record)
	-- Excluded extension entries never reach the model, so they cost 0.
	if is_extension(record) and not is_feedback(record) then
		return 0
	end
	return estimate_text(entry_text(record.entry)) + 1
end

-- The bundled manager's own summary carried by a record, if any.
---@param record BundledContextRecord
---@return number? covered_through
---@return string? summary
local function own_summary(record)
	local entry = record.entry
	if entry == nil or entry.kind ~= "extension" then
		return nil
	end
	if entry.owner ~= OWNER or entry.entry_kind ~= SUMMARY_KIND then
		return nil
	end
	local payload = entry.payload
	if type(payload) == "table" and type(payload.covered_through) == "number" and type(payload.summary) == "string" then
		return payload.covered_through, payload.summary
	end
	return nil
end

---@param ctx BundledContextManagerContext
local function reset_for_session(ctx)
	state.session_id = ctx.session_id
	state.through = 0
	state.covered = 0
	state.summary_text = nil
	state.records = {}
	-- Cold start: reuse the latest bundled summary instead of rereading
	-- the whole history. The view is bound at ctx.through, so `latest`
	-- can never see past a fork boundary. Errors propagate.
	if mote.history ~= nil and mote.history.latest ~= nil then
		local latest = mote.history.latest(ctx.owner or OWNER, "covered_through")
		if latest ~= nil and latest.entry ~= nil then
			local entry = latest.entry
			---@cast entry MoteExtensionEntry
			local payload = entry.payload
			if type(payload) == "table" and type(payload.covered_through) == "number" then
				state.covered = payload.covered_through
				state.through = payload.covered_through
				if type(payload.summary) == "string" then
					state.summary_text = payload.summary
				end
			end
		end
	end
end

---@param ctx BundledContextManagerContext
local function fetch(ctx)
	-- A lower bound than already fetched means this session's history
	-- was rewound/forked: cached records past ctx.through (or from the
	-- old branch) must never leak into this step. Reset and re-read
	-- cold against the new bound.
	if state.session_id ~= ctx.session_id or ctx.through < state.through then
		reset_for_session(ctx)
	end
	local from = state.through + 1
	if from <= ctx.through then
		---@type BundledContextRecord[]
		local records = mote.history.read(from, ctx.through)
		for _, record in ipairs(records or {}) do
			local covered, text = own_summary(record)
			if covered ~= nil then
				-- Adopt a bundled summary appended since the last fetch
				-- (manual compaction): prune covered records and never
				-- emit the summary entry itself.
				if covered > state.covered then
					state.covered = covered
					state.summary_text = text
					---@type BundledContextRecord[]
					local kept = {}
					for _, kept_record in ipairs(state.records) do
						if kept_record.pos > covered then
							kept[#kept + 1] = kept_record
						end
					end
					state.records = kept
				end
			elseif record.pos > state.covered then
				state.records[#state.records + 1] = record
			end
		end
		state.through = ctx.through
	end
end

-- A boundary before records[index] is safe when every tool call made by
-- earlier cached records already has its outcome earlier too.
---@param records BundledContextRecord[]
---@param index number
---@return boolean
local function safe_before(records, index)
	---@type table<string, boolean>
	local open = {}
	for j = 1, index - 1 do
		local entry = records[j].entry
		if entry ~= nil and entry.kind == "assistant" then
			for _, call in ipairs((entry.reply or {}).calls or {}) do
				open[call.id] = true
			end
		elseif entry ~= nil and entry.kind == "tool" then
			local outcome = entry.outcome or {}
			if outcome.id ~= nil then
				open[outcome.id] = nil
			end
		end
	end
	for _ in pairs(open) do
		return false
	end
	return true
end

-- Choose the first index to keep verbatim: accumulate from the newest
-- record until the recent budget is met, then walk back to a safe
-- call-group boundary. Feedback does not pull the boundary back: older
-- feedback is rendered into the summary input instead.
---@param records BundledContextRecord[]
---@param recent_budget number
---@return number
local function choose_recent_start(records, recent_budget)
	if #records == 0 then
		return 1
	end
	local start = #records
	local used = 0
	for i = #records, 1, -1 do
		used = used + record_cost(records[i])
		start = i
		if used >= recent_budget then
			break
		end
	end
	while start > 1 and not safe_before(records, start) do
		start = start - 1
	end
	return start
end

-- Manual compaction on a short history (everything fits the recent
-- budget): keep only the newest record(s), walked back to a safe
-- call-group boundary, so there is always something to summarize.
---@param records BundledContextRecord[]
---@return number
local function manual_fallback_start(records)
	if #records < 2 then
		return 1
	end
	local start = #records
	while start > 1 and not safe_before(records, start) do
		start = start - 1
	end
	return start
end

---@param ctx BundledContextManagerContext
---@param records BundledContextRecord[]
---@return string?
local function summarize(ctx, records)
	---@type BundledContextItem[]
	local input = {
		{
			kind = "instruction",
			text = "Summarize the earlier conversation for a coding agent resuming work. "
				.. "Preserve decisions, file changes, tool results, identifiers and open tasks. "
				.. "Be concise and factual; do not invent details.",
		},
	}
	if state.summary_text ~= nil then
		-- Re-compaction folds the prior summary into the new one.
		input[#input + 1] = {
			kind = "instruction",
			text = string.format("Previous summary (through %d):\n%s", state.covered, state.summary_text),
		}
	end
	for _, record in ipairs(records) do
		if is_feedback(record) then
			input[#input + 1] = { kind = "instruction", text = feedback_text(record) }
		elseif not is_extension(record) then
			input[#input + 1] = { kind = "conversation", entry = record.entry }
		end
		-- Other extension entries (incl. summaries) are private: skip.
	end
	local ok, reply = pcall(function()
		return mote.model.request({ input = input })
	end)
	if not ok or reply == nil or type(reply.text) ~= "string" or reply.text == "" then
		return nil
	end
	return reply.text
end

---@param covered number
---@param text string
---@return BundledContextItem
local function summary_message(covered, text)
	return {
		kind = "new",
		message = {
			kind = "instruction",
			text = string.format("Summary of earlier conversation (through %d):\n%s", covered, text),
		},
	}
end

-- Emit cached records as explicit new messages (no history references,
-- so Rust resolution performs no store reads): feedback is rendered as
-- an instruction, other extension entries are excluded.
---@param items BundledContextItem[]
---@param records BundledContextRecord[]
local function emit_records(items, records)
	for _, record in ipairs(records) do
		if is_feedback(record) then
			items[#items + 1] = { kind = "new", message = { kind = "instruction", text = feedback_text(record) } }
		elseif not is_extension(record) then
			items[#items + 1] = { kind = "new", message = { kind = "conversation", entry = record.entry } }
		end
	end
end

---@param ctx BundledContextManagerContext
---@return BundledContextItem[]
local function select_items(ctx)
	fetch(ctx)
	local guidance = ctx.guidance or ""
	local remaining = ctx.remaining_tokens or 0
	local guidance_cost = 0
	if guidance ~= "" then
		guidance_cost = estimate_text(guidance)
	end

	local used = guidance_cost
	if state.summary_text ~= nil then
		used = used + estimate_text(state.summary_text)
	end
	for _, record in ipairs(state.records) do
		used = used + record_cost(record)
	end

	---@type BundledContextItem[]
	local items = {}
	if guidance ~= "" then
		items[#items + 1] = { kind = "new", message = { kind = "instruction", text = guidance } }
	end
	local function emit_uncompacted()
		if state.summary_text ~= nil then
			items[#items + 1] = summary_message(state.covered, state.summary_text)
		end
		emit_records(items, state.records)
		return items
	end

	-- Trigger near the limit (85%), net of guidance, so the next tool
	-- outcomes still fit; uncompacted fallback lets Rust surface the
	-- overflow if compaction cannot help.
	local trigger = math.floor(remaining * 0.85)
	if used <= trigger then
		return emit_uncompacted()
	end

	local effective = math.max(1, remaining - guidance_cost)
	local recent_budget = math.max(1, math.floor(effective * 0.5))
	local start = choose_recent_start(state.records, recent_budget)
	if start <= 1 then
		return emit_uncompacted()
	end

	local cutoff = state.records[start - 1].pos
	---@type BundledContextRecord[]
	local older = {}
	for i = 1, start - 1 do
		older[#older + 1] = state.records[i]
	end
	local text = summarize(ctx, older)
	if text == nil then
		return emit_uncompacted()
	end

	-- The host stamps this entry with the manager owner. Errors
	-- propagate; adoption happens only after a successful append. The
	-- returned position is beyond ctx.through, so this step's selection
	-- (built from the cache) never resolves to the summary itself.
	mote.record_extension(SUMMARY_KIND, { covered_through = cutoff, summary = text })
	state.covered = cutoff
	state.summary_text = text
	---@type BundledContextRecord[]
	local kept = {}
	for i = start, #state.records do
		kept[#kept + 1] = state.records[i]
	end
	state.records = kept

	items[#items + 1] = summary_message(cutoff, text)
	emit_records(items, kept)
	return items
end

---@param ctx BundledContextManagerContext
---@return BundledCompactDraft?
local function compact(ctx)
	fetch(ctx)
	local remaining = ctx.remaining_tokens or 0
	local guidance_cost = 0
	if ctx.guidance ~= nil and ctx.guidance ~= "" then
		guidance_cost = estimate_text(ctx.guidance)
	end
	local effective = math.max(1, remaining - guidance_cost)
	local recent_budget = math.max(1, math.floor(effective * 0.4))
	local start = choose_recent_start(state.records, recent_budget)
	if start <= 1 then
		start = manual_fallback_start(state.records)
	end
	if start <= 1 then
		return nil
	end
	local cutoff = state.records[start - 1].pos
	if cutoff <= state.covered then
		return nil
	end
	---@type BundledContextRecord[]
	local older = {}
	for i = 1, start - 1 do
		older[#older + 1] = state.records[i]
	end
	local text = summarize(ctx, older)
	if text == nil then
		return nil
	end
	-- Rust stamps its own (selected manager) owner on this draft and
	-- records payload as {covered_through=..., summary=text}; any owner
	-- supplied here is informational only. The summary is adopted into
	-- state on the next fetch, once the appended entry is visible.
	return { owner = ctx.owner or OWNER, covered_through = cutoff, payload = text }
end

return {
	---@param _opts table?
	setup = function(_opts)
		---@type MoteContextSpec
		local spec = {
			select = select_items,
			compact = compact,
		}
		mote.register_context(spec)
	end,
}
