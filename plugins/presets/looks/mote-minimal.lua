-- mote-minimal: Mote's own look, with each tool call folded to one summary
-- row. Expanding the transcript (ctrl+o) brings back native detail. Copy this
-- file to make a look of your own; see ../../README.md.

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

-- The first added line of an edit's diff, trimmed; nil when nothing was added.
local function edit_summary(call)
	if type(call.diff) ~= "table" then return nil end
	for _, row in ipairs(call.diff) do
		if row.sign == "+" and type(row.spans) == "table" then
			local parts = {}
			for _, item in ipairs(row.spans) do
				if type(item) == "table" then parts[#parts + 1] = item.text or "" end
			end
			local text = clean(table.concat(parts))
			if text ~= "" then return text end
		end
	end
	return nil
end

local function elapsed_text(ms)
	local seconds = (tonumber(ms) or 0) / 1000
	if seconds < 60 then return ("%.1fs"):format(seconds) end
	return ("%dm%02d"):format(math.floor(seconds / 60), math.floor(seconds % 60))
end

return function(mote)
	local function width(spans) return mote.ui.spans_width(spans) end

	-- Fit one line to `cols`: when the command or path is too long, clip it
	-- before giving up the summary or the meta facts (`+a -r`, `exit N`).
	local function fit_row(head, body, tail, cols)
		local all = concat(head, body, tail)
		if width(all) <= cols then return all end
		local tail_width = width(tail)
		if tail_width >= cols then return mote.ui.truncate_spans(all, cols, true) end
		local avail = cols - tail_width
		local body_width = width(body)
		if body_width > 0 then
			local body_budget = math.min(body_width, math.max(0, math.floor(avail * 0.6)))
			local head_budget = avail - body_budget
			if head_budget >= 6 then
				return concat(
					mote.ui.truncate_spans(head, head_budget, true),
					mote.ui.truncate_spans(body, body_budget, true),
					tail
				)
			end
		end
		return concat(mote.ui.truncate_spans(head, avail, true), tail)
	end

	local function fold_call(call, cols)
		local mark = MARKS[call.status] or MARKS.unresolved
		local head = concat(span(" "), span(mark.glyph, mark.token), span(" "))
		local server = clean(call.server)
		if call.kind == "mcp" and server ~= "" then
			head = concat(head, span(server .. ":", "text.muted"), span(" ", nil))
		end

		local verb = clean(call.verb)
		local label, argument, rest, rest_token, meta = "", "", "", "text.muted", {}
		if verb ~= "" then
			label = verb:sub(1, 1):lower() .. verb:sub(2)
			argument = clean(call.argument)
			rest = clean(call.arguments)
			if rest == "" and call.status == "error" then
				rest, rest_token = output_summary(call), "tool.error"
			end
		else
			label = call.kind == "shell" and "$" or clean(call.label)
			argument = clean(call.argument)
			if call.status == "interrupted" then
				rest = output_summary(call)
				if rest == "" and call.kind == "edit" then rest = "not applied" end
			elseif call.status == "error" then
				rest = output_summary(call)
				if rest == "" then rest = clean(call.summary) end
				rest_token = "tool.error"
			elseif call.kind == "edit" then
				rest = edit_summary(call) or ""
			elseif call.kind == "write" then
				local added = tonumber(call.added) or 0
				rest = added > 0 and (added == 1 and "1 line" or tostring(added) .. " lines") or clean(call.summary)
			elseif call.kind == "shell" then
				rest = output_summary(call)
				if rest == "" then rest = clean(call.summary) end
			else
				rest = clean(call.summary)
			end
		end

		local added, removed = tonumber(call.added) or 0, tonumber(call.removed) or 0
		if call.kind == "edit" and call.status == "success" then
			meta[#meta + 1] = ("+%d -%d"):format(added, removed)
		end
		local exit = clean(call.exit)
		if exit ~= "" and exit ~= "exit 0" then meta[#meta + 1] = exit end
		if call.status == "interrupted" then meta[#meta + 1] = "cancelled" end
		if (tonumber(call.elapsed_ms) or 0) >= 1000 then meta[#meta + 1] = elapsed_text(call.elapsed_ms) end

		head = concat(
			head,
			span(label, "text.primary", { bold = true }),
			span(argument ~= "" and (" " .. argument) or "", "text.secondary")
		)
		local meta_spans = span(table.concat(meta, " · "), "text.muted")
		if meta_spans[1] then meta_spans[1].text = "  " .. meta_spans[1].text end
		local rest_spans = span(rest, rest_token)
		if rest_spans[1] then rest_spans[1].text = "  " .. rest_spans[1].text end

		return fit_row(head, rest_spans, meta_spans, cols)
	end

	return {
		tools = {
			render = function(ctx, default)
				-- `layout` is native, so `default` is nil and the group draws natively.
				if ctx.expanded then return default end
				local cols = math.max(1, math.floor(tonumber(ctx.width) or 80))
				local rows = {}
				for _, call in ipairs(ctx.calls or {}) do
					rows[#rows + 1] = { spans = fold_call(call, cols) }
				end
				return rows
			end,
		},
	}
end
