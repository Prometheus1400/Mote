-- mote-minimal: a compact Mote look, with tool calls folded to one-line summaries
-- and runs of reads, edits or commands grouped under explored/edited/ran.
-- Expanding the transcript (ctrl+o) brings back native detail. Copy this file
-- to make a look of your own; see ../../README.md.

local MARKS = {
	running = { glyph = "·", token = "tool.running" },
	success = { glyph = "•", token = "tool.success" },
	error = { glyph = "×", token = "tool.error" },
	interrupted = { glyph = "×", token = "text.muted" },
	unresolved = { glyph = "·", token = "text.muted" },
}

-- One line of plain text: no JSON null sentinels, control characters or runs
-- of whitespace.
local function clean(text)
	if text == nil or type(text) == "table" then return "" end
	local value = tostring(text):gsub("[%c]+", " "):gsub("%s+", " ")
	return (value:match("^%s*(.-)%s*$"))
end

local function span(text, token, attributes)
	if text == "" then return {} end
	return { { text = text, token = token, attributes = attributes } }
end

local function concat(...)
	local out = {}
	for _, list in ipairs({ ... }) do
		for _, item in ipairs(list) do
			out[#out + 1] = item
		end
	end
	return out
end

-- The last non-blank row of the output: where a test runner, compiler or
-- server puts its result line.
local function output_summary(call)
	if type(call.output_tail) == "table" then
		for index = #call.output_tail, 1, -1 do
			local row = clean(call.output_tail[index])
			if row ~= "" then return row end
		end
	end
	for row in tostring(type(call.output) == "string" and call.output or ""):gmatch("[^\n]+") do
		local text = clean(row)
		if text ~= "" then return text end
	end
	return ""
end

-- One extra fact only where it says more than the mark: `+a -r` on an edit,
-- or the error on a failure. Everything else folds to label and subject.
local function fold_detail(call)
	if call.status == "error" then
		local text = output_summary(call)
		local exit = clean(call.exit)
		if text == "" then text = (exit ~= "" and exit ~= "exit 0") and exit or clean(call.summary) end
		return text, "tool.error"
	end
	if call.status == "interrupted" then return (call.kind == "edit" and "not applied" or "cancelled"), "text.muted" end
	if call.status == "success" and call.kind == "edit" then
		return ("+%d -%d"):format(tonumber(call.added) or 0, tonumber(call.removed) or 0), "text.muted"
	end
	-- What a tool that describes its calls says beside the subject.
	if clean(call.verb) ~= "" then return clean(call.arguments), "text.muted" end
	return "", "text.muted"
end

return function(mote)
	mote.ui.register_composer({
		prompt = "›",
		border = false,
		padding = { top = 1, right = 1, bottom = 1, left = 1 },
		menu_selected = "›",
		tokens = { prompt = "text.muted" },
	})
	mote.ui.register_picker({ markers = { selected = "›" } })

	local function width(spans) return mote.ui.spans_width(spans) end

	-- Fit one line to `cols`: a short detail (`+a -r`) survives and the command
	-- clips; a long error splits the row with the command and uses all of it.
	local function fit_row(head, detail, cols)
		local all = concat(head, detail)
		if width(all) <= cols then return all end
		local detail_width = width(detail)
		if detail_width > 0 and detail_width <= math.floor(cols / 3) then
			return concat(mote.ui.truncate_spans(head, cols - detail_width, true), detail)
		end
		local detail_budget = math.min(detail_width, math.floor(cols / 2))
		return concat(
			mote.ui.truncate_spans(head, cols - detail_budget, true),
			mote.ui.truncate_spans(detail, detail_budget, true)
		)
	end

	local function fold_call(call, cols)
		local mark = MARKS[call.status] or MARKS.unresolved
		local verb = clean(call.verb)
		local label
		if verb ~= "" then
			label = verb:sub(1, 1):lower() .. verb:sub(2)
		else
			label = call.kind == "shell" and "$" or clean(call.label)
		end
		local argument = clean(call.argument)
		local detail, detail_token = fold_detail(call)
		local head = concat(
			span(" "),
			span(mark.glyph, mark.token),
			span(" "),
			span(label, "text.muted"),
			span(argument ~= "" and (" " .. argument) or "", "text.primary")
		)
		local detail_spans = span(detail, detail_token)
		if detail_spans[1] then detail_spans[1].text = "  " .. detail_spans[1].text end
		return fit_row(head, detail_spans, cols)
	end

	-- Runs of consecutive calls fold together: reads under `explored`, edits and
	-- writes under `edited`, shell commands under `ran`. A run of one draws plain.
	local function category(call)
		if call.kind == "read" then return "explored" end
		if call.kind == "edit" or call.kind == "write" then return "edited" end
		if call.kind == "shell" then return "ran" end
		return nil
	end

	local function group_mark(run)
		local states = {}
		for _, call in ipairs(run) do
			states[call.status] = true
		end
		if states.error then return MARKS.error end
		if states.running then return MARKS.running end
		if states.interrupted then return MARKS.interrupted end
		if states.unresolved then return MARKS.unresolved end
		return MARKS.success
	end

	local function fold_group(name, run, cols)
		local mark = group_mark(run)
		local noun = name == "ran" and "commands" or "files"
		local head = concat(
			span(" "),
			span(mark.glyph, mark.token),
			span(" "),
			span(name, "text.muted"),
			span((" %d %s"):format(#run, noun), "text.muted")
		)
		local detail, token = "", "text.primary"
		if name == "explored" then
			local paths = {}
			for _, call in ipairs(run) do
				paths[#paths + 1] = clean(call.argument)
			end
			detail = table.concat(paths, ", ")
		elseif name == "edited" then
			local added, removed = 0, 0
			for _, call in ipairs(run) do
				added = added + (tonumber(call.added) or 0)
				removed = removed + (tonumber(call.removed) or 0)
			end
			detail, token = ("+%d -%d"):format(added, removed), "text.muted"
		else
			local failed = nil
			for _, call in ipairs(run) do
				if call.status == "error" and not failed then failed = call end
			end
			if failed then
				local err = fold_detail(failed)
				local arg = clean(failed.argument)
				detail = arg ~= "" and (arg .. ": " .. err) or err
				token = "tool.error"
			else
				detail = clean(run[1].argument)
			end
		end
		local detail_spans = span(detail, token)
		if detail_spans[1] then detail_spans[1].text = "  " .. detail_spans[1].text end
		return fit_row(head, detail_spans, cols)
	end

	return {
		margin = { left = 1 },
		activity = {
			working = {
				frames = { "·" },
				parts = { "attempt", "elapsed" },
				hint = "to interrupt",
				tokens = { icon = "text.muted" },
			},
			summary = { parts = { "status", "elapsed", "cache" } },
		},
		line = {
			-- What plugins add comes last, so a narrow terminal cuts it first.
			lines = { { left = { "model", "effort", "thinking", "context", "*" } } },
			items = {
				model = { token = "text.muted" },
				effort = { token = "text.muted" },
				context = { min_width = 48 },
			},
		},
		dashboard = {
			rows = { "title", "hints", "*" },
			mark = "",
			version = false,
			frame = false,
			tokens = { title = "text.primary", command = "text.primary" },
		},
		stash = { line = { tokens = { label = "text.muted" } } },
		ask = {
			widget = {
				mark = "· ",
				marker = "› ",
				frame = { top = "", bottom = "", background = false },
				icons = { answered = "•" },
				tokens = { mark = "text.muted", marker = "text.muted" },
			},
		},
		-- No heading: the messages and hint line up with the tool and working labels.
		queue = { header = false, indent = "" },
		dock = { icons = { running = "·" }, tokens = { icons = { running = "text.muted" } } },
		todo = { widget = { heading = "", rail = { row = "", last = "" } } },
		subagents = {
			widget = {
				frames = { "·" },
				heading = "",
				rail = { row = "", last = "" },
				parts = { "name", "title", "activity" },
				tokens = { mark = "text.muted" },
			},
		},
		tools = {
			notices = {
				info = { mark = "· ", token = "text.muted", text = "text.muted" },
				warning = { mark = "• ", token = "warning", text = "warning" },
				error = { mark = "× ", token = "tool.error", text = "error" },
				rest = "  ",
			},
			render = function(ctx, default)
				-- `layout` is native, so `default` is nil and the group draws natively.
				if ctx.expanded then return default end
				local cols = math.max(1, math.floor(tonumber(ctx.width) or 80))
				local rows, run, run_kind = {}, {}, nil
				local function flush()
					if #run == 1 then
						rows[#rows + 1] = { spans = fold_call(run[1], cols) }
					elseif #run > 1 then
						rows[#rows + 1] = { spans = fold_group(run_kind, run, cols) }
					end
					run, run_kind = {}, nil
				end
				for _, call in ipairs(ctx.calls or {}) do
					local kind = category(call)
					if kind ~= run_kind then flush() end
					if kind then
						run[#run + 1] = call
						run_kind = kind
					else
						rows[#rows + 1] = { spans = fold_call(call, cols) }
					end
				end
				flush()
				return rows
			end,
		},
	}
end
