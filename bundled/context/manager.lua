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
-- VM, new session) the latest valid bundled summary for the active owner
-- is located first and only history after its covered_through is read. A
-- bundled summary appended by manual compaction is adopted on the next
-- warm fetch. Malformed or foreign summaries are ignored without
-- dropping history. Call groups (an assistant tool request together with
-- its outcomes) are never split by a summary cutoff. Private extension
-- entries (including other summaries) are excluded from model input;
-- workflow feedback is rendered as an instruction instead. Feedback
-- inside the recent window stays verbatim (rendered); older feedback is
-- rendered into the summary input rather than pinning the cutoff forever.
--
-- Automatic compaction triggers near the budget limit (configured
-- `compact_at`, default 85% of the remaining tokens, net of guidance),
-- not only after it is exceeded. Budget accounting asks the host to
-- estimate the exact structured messages that will be emitted; tool
-- call-group boundaries come from the host's history boundary service.
-- Errors from `latest`, `boundaries` and `record_extension` propagate
-- to the host; only model-request failure falls back (automatic path
-- surfaces the overflow through the Rust budget check). An automatic
-- summary is persisted only when its whitespace-free reply yields a
-- selected set that still fits the remaining budget.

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

---@class BundledContextManagerOptions
---@field compact_at number?
---@field keep_recent number?
---@field manual_keep_recent number?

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

---@type BundledContextManagerOptions
local config = {
	compact_at = 0.85,
	keep_recent = 0.50,
	manual_keep_recent = 0.40,
}

---@type BundledContextManagerState
local state = {
	session_id = nil,
	through = 0,
	covered = 0,
	summary_text = nil,
	records = {}, -- cache of records with pos > covered, ascending
}

---@param opts table?
---@param name string
---@param default number
---@return number
local function ratio_option(opts, name, default)
	local value = opts[name]
	if value == nil then
		return default
	end
	if type(value) ~= "number" or value ~= value or value == math.huge or value == -math.huge then
		error(string.format("context manager option %s must be a finite number", name))
	end
	if value <= 0 or value > 1 then
		error(string.format("context manager option %s must be in (0, 1]", name))
	end
	return value
end

---@param opts BundledContextManagerOptions?
---@return BundledContextManagerOptions
local function validate_options(opts)
	if opts == nil then
		return { compact_at = 0.85, keep_recent = 0.50, manual_keep_recent = 0.40 }
	end
	if type(opts) ~= "table" then
		error("context manager options must be a table")
	end
	for key in pairs(opts) do
		if key ~= "compact_at" and key ~= "keep_recent" and key ~= "manual_keep_recent" then
			error("unknown context manager option: " .. tostring(key))
		end
	end
	return {
		compact_at = ratio_option(opts, "compact_at", 0.85),
		keep_recent = ratio_option(opts, "keep_recent", 0.50),
		manual_keep_recent = ratio_option(opts, "manual_keep_recent", 0.40),
	}
end

---@param message MoteMessageData
---@return number
local function message_cost(message)
	return mote.tokens.estimate_message(message)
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

-- True for an extension entry that never reaches the model. A command the
-- user ran is the exception: it is conversation.
---@param record BundledContextRecord
---@return boolean
local function is_private(record)
	local entry = record.entry
	return is_extension(record) and not (entry.owner == "mote.shell" and entry.entry_kind == "command")
end

---@param record BundledContextRecord
---@return string
local function feedback_text(record)
	local payload = record.entry.payload
	local text = ""
	if type(payload) == "table" then
		if type(payload.text) == "string" then
			text = payload.text
		elseif type(payload.feedback) == "string" then
			text = payload.feedback
		elseif type(payload.message) == "string" then
			text = payload.message
		end
	elseif type(payload) == "string" then
		text = payload
	end
	return "Workflow feedback: " .. text
end

---@param covered number
---@param text string
---@return string
local function summary_text(covered, text)
	return string.format("Summary of earlier conversation (through %d):\n%s", covered, text)
end

---@param record BundledContextRecord
---@return number
local function record_cost(record)
	local entry = record.entry
	if entry == nil then
		return 0
	end
	if entry.kind == "extension" and (is_private(record) or is_feedback(record)) then
		-- Excluded extension entries never reach the model, so they cost 0.
		if not is_feedback(record) then
			return 0
		end
		return message_cost({ kind = "instruction", text = feedback_text(record) })
	end
	return message_cost({ kind = "conversation", entry = entry })
end

-- The bundled manager's own summary carried by a record, if any. A
-- summary is adopted only when it is well-formed for the active owner,
-- has integer coverage strictly before its own record and within the
-- bound, and carries a nonempty summary.
---@param owner string
---@param record BundledContextRecord|nil
---@param through number?
---@return number? covered_through
---@return string? summary
local function own_summary(owner, record, through)
	if record == nil then
		return nil
	end
	local entry = record.entry
	if entry == nil or entry.kind ~= "extension" then
		return nil
	end
	if entry.owner ~= owner or entry.entry_kind ~= SUMMARY_KIND then
		return nil
	end
	local pos = record.pos
	if type(pos) ~= "number" or pos ~= math.floor(pos) or pos <= 0 then
		return nil
	end
	if through ~= nil and pos > through then
		return nil
	end
	local payload = entry.payload
	if type(payload) ~= "table" then
		return nil
	end
	local covered = payload.covered_through
	local text = payload.summary
	if type(covered) ~= "number" or covered ~= math.floor(covered) or covered <= 0 then
		return nil
	end
	if through ~= nil and covered > through then
		return nil
	end
	if covered >= pos then
		return nil
	end
	if type(text) ~= "string" or not text:find("%S") then
		return nil
	end
	return covered, text
end

---@param ctx BundledContextManagerContext
local function reset_for_session(ctx)
	state.session_id = ctx.session_id
	state.through = 0
	state.covered = 0
	state.summary_text = nil
	state.records = {}
	-- Cold start: reuse the latest valid summary for this manager's
	-- owner instead of rereading the whole history. The view is bound at
	-- ctx.through, so `latest` can never see past a fork boundary.
	-- Errors propagate.
	if mote.history ~= nil and mote.history.latest ~= nil then
		local owner = ctx.owner or OWNER
		local latest = mote.history.latest(owner, "covered_through")
		if latest ~= nil then
			local covered, text = own_summary(owner, latest, ctx.through)
			if covered ~= nil then
				state.covered = covered
				state.through = covered
				state.summary_text = text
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
		local owner = ctx.owner or OWNER
		---@type BundledContextRecord[]
		local records = mote.history.read(from, ctx.through)
		for _, record in ipairs(records or {}) do
			local covered, text = own_summary(owner, record, ctx.through)
			if covered ~= nil then
				-- Adopt a bundled summary appended since the last fetch
				-- (manual compaction): prune covered records and never
				-- emit the summary entry itself. Malformed summaries are
				-- ignored and leave prior history intact.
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

-- The host returns one boundary bool per record: true when no tool call
-- made at or before that record remains open after it. A cutoff before
-- records[index] is safe exactly when the boundary after records[index-1]
-- is true.
---@param records BundledContextRecord[]
---@return boolean[]
local function history_boundaries(records)
	if #records == 0 then
		return {}
	end
	return mote.history.boundaries(records)
end

---@param bounds boolean[]
---@param index number
---@return boolean
local function safe_before(bounds, index)
	if index <= 1 then
		return true
	end
	return bounds[index - 1] == true
end

-- Choose the first index to keep verbatim: accumulate from the newest
-- record until the recent budget is met, then walk back to a safe
-- call-group boundary. Feedback does not pull the boundary back: older
-- feedback is rendered into the summary input instead.
---@param records BundledContextRecord[]
---@param recent_budget number
---@param bounds boolean[]
---@return number
local function choose_recent_start(records, recent_budget, bounds)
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
	while start > 1 and not safe_before(bounds, start) do
		start = start - 1
	end
	return start
end

-- Manual compaction on a short history (everything fits the recent
-- budget): keep only the newest record(s), walked back to a safe
-- call-group boundary, so there is always something to summarize.
---@param records BundledContextRecord[]
---@param bounds boolean[]
---@return number
local function manual_fallback_start(records, bounds)
	if #records < 2 then
		return 1
	end
	local start = #records
	while start > 1 and not safe_before(bounds, start) do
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
		elseif not is_private(record) then
			input[#input + 1] = { kind = "conversation", entry = record.entry }
		end
		-- Other extension entries (incl. summaries) are private: skip.
	end
	local ok, reply = pcall(function()
		return mote.model.request({ input = input })
	end)
	if not ok or reply == nil or type(reply.text) ~= "string" or not reply.text:find("%S") then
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
			text = summary_text(covered, text),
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
		elseif not is_private(record) then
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
		guidance_cost = message_cost({ kind = "instruction", text = guidance })
	end

	local used = guidance_cost
	if state.summary_text ~= nil then
		used = used
			+ message_cost({
				kind = "instruction",
				text = summary_text(state.covered, state.summary_text),
			})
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

	-- Trigger near the limit (configured ratio, default 85%), net of
	-- guidance, so the next tool outcomes still fit; uncompacted
	-- fallback lets Rust surface the overflow if compaction cannot help.
	local trigger = math.floor(remaining * config.compact_at)
	if used <= trigger then
		return emit_uncompacted()
	end

	local effective = math.max(1, remaining - guidance_cost)
	local recent_budget = math.max(1, math.floor(effective * config.keep_recent))
	local bounds = history_boundaries(state.records)
	local start = choose_recent_start(state.records, recent_budget, bounds)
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
	local compacted_cost = guidance_cost
		+ message_cost({ kind = "instruction", text = summary_text(cutoff, text) })
	for i = start, #state.records do
		compacted_cost = compacted_cost + record_cost(state.records[i])
	end
	if compacted_cost > remaining then
		return emit_uncompacted()
	end

	-- The host stamps this entry with the manager owner. Errors
	-- propagate; adoption happens only after a successful append. The
	-- returned position is beyond ctx.through, so this step's selection
	-- (built from the cache) never resolves to the summary itself.
	mote.history.record_extension(SUMMARY_KIND, { covered_through = cutoff, summary = text })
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
		guidance_cost = message_cost({ kind = "instruction", text = ctx.guidance })
	end
	local effective = math.max(1, remaining - guidance_cost)
	local recent_budget = math.max(1, math.floor(effective * config.manual_keep_recent))
	local bounds = history_boundaries(state.records)
	local start = choose_recent_start(state.records, recent_budget, bounds)
	if start <= 1 then
		start = manual_fallback_start(state.records, bounds)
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
	---@param opts BundledContextManagerOptions?
	setup = function(opts)
		config = validate_options(opts)
		---@type MoteContextSpec
		local spec = {
			select = select_items,
			compact = compact,
		}
		mote.context.register(spec)
	end,
}
