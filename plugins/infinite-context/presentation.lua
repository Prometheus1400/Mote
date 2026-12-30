local M = {}

local function clean(value)
	if value == nil then return "unknown" end
	return tostring(value):gsub("[%c]+", " ")
end

local function safe_prefix(text, limit)
	if #text <= limit then return text end
	local cut = limit
	while cut > 0 do
		local byte = text:byte(cut + 1)
		if not byte or byte < 0x80 or byte >= 0xC0 then break end
		cut = cut - 1
	end
	return text:sub(1, cut)
end

function M.blocks(mote, blocks)
	local out = { "Infinite context blocks:" }
	local bytes, count, cap, limit = #out[1], 0, 80, 10000
	local omitted = false
	local function add(block, depth)
		if count >= cap then
			omitted = true
			return
		end
		local row = string.format(
			"%s%s [%d–%d] %s — %s",
			string.rep("  ", depth),
			clean(block.id),
			block.first or 0,
			block.last or 0,
			clean(block.topic),
			clean(block.summary)
		)
		if bytes + #row + 1 > limit then
			omitted = true
			return
		end
		out[#out + 1] = row
		bytes, count = bytes + #row + 1, count + 1
		for _, child in ipairs(block.children or {}) do
			if type(child) == "table" then add(child, depth + 1) end
		end
	end
	for _, block in ipairs(blocks or {}) do
		add(block, 0)
		if omitted then break end
	end
	if count == 0 then out[#out + 1] = "(none)" end
	if omitted then out[#out + 1] = "INCOMPLETE: block listing capped; inspect a narrower set." end
	return table.concat(out, "\n")
end

function M.receipt(mote, result)
	local count, saved = #result.blocks, 0
	for _, fold in ipairs(result.folds) do
		saved = saved + fold.saved
	end
	local out = {
		string.format(
			"Compressed blocks: %d of %d. Estimated savings: %d tokens.",
			count,
			count + #result.skipped,
			saved
		),
	}
	local bytes = #out[1]
	local function add(row)
		if #out > 80 or bytes + #row + 1 > 10000 then
			out[#out + 1] = "INCOMPLETE: receipt listing capped."
			return false
		end
		out[#out + 1] = row
		bytes = bytes + #row + 1
		return true
	end
	for _, block in ipairs(result.blocks) do
		if not add(string.format("%s [%d–%d] %s", block.id, block.first, block.last, clean(block.topic))) then
			return table.concat(out, "\n")
		end
	end
	if #result.skipped > 0 then
		out[#out + 1] = "Skipped:"
		for _, reason in ipairs(result.skipped) do
			if not add(reason) then break end
		end
	end
	return table.concat(out, "\n")
end

-- A command the user ran is conversation: infinite-context reads its record as the user
-- message a request carries for it (`ShellRecord::model_text`). `shell` keeps
-- it from counting as the prompt that opens a turn.
function M.conversation(records)
	for index, record in ipairs(records or {}) do
		local entry = record.entry
		if entry and entry.kind == "extension" and entry.owner == "mote.shell" and entry.entry_kind == "command" then
			local run = entry.payload or {}
			records[index] = {
				pos = record.pos,
				shell = true,
				entry = {
					kind = "user",
					text = "<user_shell_command>\n$ "
						.. tostring(run.command)
						.. "\n"
						.. tostring(run.output)
						.. "\n</user_shell_command>",
				},
			}
		end
	end
	return records or {}
end

function M.record(mote, record, limit)
	local entry, text = record.entry or {}, ""
	if entry.kind == "user" then
		text = entry.text or ""
	elseif entry.kind == "assistant" then
		local reply, parts = entry.reply or {}, { (entry.reply or {}).text or "" }
		for _, call in ipairs(reply.calls or {}) do
			parts[#parts + 1] = "tool call " .. tostring(call.name) .. " args=" .. tostring(call.args)
		end
		text = table.concat(parts, "\n")
	elseif entry.kind == "tool" then
		text = (entry.outcome or {}).content or ""
	else
		return ""
	end
	if limit ~= false then text = safe_prefix(text:gsub("[%c]+", " "), limit or 1200) end
	return string.format("position %s (%s): %s", tostring(record.pos or "?"), tostring(entry.kind), text)
end

local function page_bounds(first, limit)
	first = math.max(1, math.floor(tonumber(first) or 1))
	limit = math.max(1, math.min(80, math.floor(tonumber(limit) or 20)))
	return first, limit
end

local function add_page(out, label, rows, first, limit, render)
	rows = rows or {}
	local last = math.min(#rows, first + limit - 1)
	if first > #rows then out[#out + 1] = "(none)" end
	for index = first, last do
		out[#out + 1] = render(rows[index], index)
	end
	if last < #rows then
		out[#out + 1] = string.format("MORE %s: continue with first=%d limit=%d", label, last + 1, limit)
	end
end

local function size(tokens) return require("./projection.lua").size_label(tokens) end

-- Rounded down, so that 100% means all of it.
local function percent(share) return math.floor(share * 100) end

-- What folding has done, in a few lines. See `blocks.accounting`.
local function figure_lines(out, figures)
	if type(figures) ~= "table" then return end
	if figures.unavailable then
		out[#out + 1] = "Folded: unavailable (" .. clean(figures.unavailable) .. ")"
		return
	end
	if figures.folds == 0 then
		out[#out + 1] = "Folded: nothing yet. Unfolded history ≈" .. size(figures.unfolded_tokens)
	else
		out[#out + 1] = string.format(
			"Folded: ≈%d%% of the conversation. ≈%s of originals are now ≈%s of summaries (%d%% smaller). Unfolded history ≈%s",
			percent(figures.coverage),
			size(figures.original_tokens),
			size(figures.summary_tokens),
			percent(figures.reduction),
			size(figures.unfolded_tokens)
		)
	end
	if figures.window_tokens then
		out[#out + 1] = string.format(
			"Window: ≈%d%% (≈%s of %s)",
			percent(figures.used_tokens / figures.window_tokens),
			size(figures.used_tokens),
			size(figures.window_tokens)
		)
	end
	if figures.cache_hit_rate then
		out[#out + 1] = percent(figures.cache_hit_rate) .. "% of the input so far came from the provider's cache"
	end
	if figures.cut_messages > 0 then
		out[#out + 1] = "Shortened to fit the window: " .. figures.cut_messages .. " messages"
	end
	if figures.reminder then out[#out + 1] = "Fold reminder: " .. figures.reminder end
end

function M.status(snapshot, status, args)
	args = args or {}
	local scope = args.scope == "compressed" and "compressed" or "uncompressed"
	local view = args.view == "messages" and "messages" or "ranges"
	local first, limit = page_bounds(args.first, args.limit)
	local out = { "Infinite context status: scope=" .. scope .. "; view=" .. view }
	figure_lines(out, status.figures)
	out[#out + 1] = string.format(
		"Budget: available=%s; protected=%s; foldable=%s; estimated_savings=%s",
		clean(status.available_tokens),
		clean(status.protected_tokens),
		clean(status.foldable_tokens),
		clean(status.estimated_savings)
	)
	local rows = {}
	if scope == "compressed" then
		for _, block in ipairs(status.blocks or {}) do
			rows[#rows + 1] = block
		end
	elseif view == "ranges" then
		for _, range in ipairs(status.eligible or {}) do
			rows[#rows + 1] = range
		end
	else
		for _, record in ipairs(status.records or {}) do
			rows[#rows + 1] = record
		end
	end
	local label = "current " .. (view == "ranges" and "ranges" or "messages")
	out[#out + 1] = label .. string.format(" (first=%d limit=%d total=%d):", first, limit, #rows)
	add_page(out, label, rows, first, limit, function(row)
		if scope == "compressed" then
			local topic = clean(row.topic)
			if #topic > 120 then topic = safe_prefix(topic, 117) .. "..." end
			return string.format("block %s [%s–%s] %s", clean(row.id), clean(row.first), clean(row.last), topic)
		elseif view == "ranges" then
			local label = string.format("%s–%s tokens≈%s", clean(row.first), clean(row.last), clean(row.tokens))
			if row.estimated_savings ~= nil then
				label = label .. " estimated_savings≈" .. clean(row.estimated_savings)
			end
			return label
		end
		return M.record(nil, row, 1000)
	end)
	local snapshot_ok = snapshot ~= nil
	if snapshot_ok then
		out[#out + 1] = string.format(
			"Last preparation snapshot (historical): bound=%s session=%s action=%s reason=%s tier=%s",
			clean(snapshot.through or snapshot.bound or snapshot.facts and snapshot.facts.through),
			clean(snapshot.session_id or snapshot.facts and snapshot.facts.session_id),
			clean(snapshot.decision and snapshot.decision.action),
			clean(snapshot.decision and snapshot.decision.reason),
			clean(snapshot.decision and snapshot.decision.tier)
		)
		local targets = snapshot.decision and snapshot.decision.targets or {}
		out[#out + 1] =
			string.format("Historical decision targets (first=%d limit=%d total=%d):", first, limit, #targets)
		add_page(
			out,
			"historical targets",
			targets,
			first,
			limit,
			function(target)
				return string.format(
					"T%s %s–%s tokens≈%s",
					clean(target.tier),
					clean(target.first),
					clean(target.last),
					clean(target.tokens)
				)
			end
		)
	else
		out[#out + 1] = "Decision: unavailable (no current snapshot)"
	end
	out[#out + 1] =
		string.format("Current numeric references (first=%d limit=%d total=%d):", first, limit, #(status.refs or {}))
	add_page(
		out,
		"current refs",
		status.refs,
		first,
		limit,
		function(ref)
			return string.format(
				"pos=%s kind=%s tokens≈%s tagged=%s",
				clean(ref.pos),
				clean(ref.kind),
				clean(ref.tokens),
				clean(ref.tagged)
			)
		end
	)
	if snapshot_ok then
		out[#out + 1] = string.format(
			"Last preparation references (historical; first=%d limit=%d total=%d):",
			first,
			limit,
			#(snapshot.refs or {})
		)
		add_page(
			out,
			"historical refs",
			snapshot.refs,
			first,
			limit,
			function(ref)
				return string.format(
					"pos=%s kind=%s tokens≈%s tagged=%s",
					clean(ref.pos),
					clean(ref.kind),
					clean(ref.tokens),
					clean(ref.tagged)
				)
			end
		)
	end
	local spans = status.candidates and status.candidates.spans or {}
	out[#out + 1] = string.format("Current alternatives (first=%d limit=%d total=%d):", first, limit, #spans)
	add_page(
		out,
		"current alternatives",
		spans,
		first,
		limit,
		function(span)
			return string.format(
				"T%s %s–%s tokens≈%s",
				clean(span.tier),
				clean(span.first),
				clean(span.last),
				clean(span.tokens)
			)
		end
	)
	local protected = status.candidates and status.candidates.protected or {}
	out[#out + 1] = string.format("Current protected spans (first=%d limit=%d total=%d):", first, limit, #protected)
	add_page(
		out,
		"protected spans",
		protected,
		first,
		limit,
		function(span)
			return string.format(
				"%s–%s tokens≈%s reason=%s",
				clean(span.first),
				clean(span.last),
				clean(span.tokens),
				clean(span.reason)
			)
		end
	)
	local usage = status.provider_usage
	if usage then
		out[#out + 1] = "Provider usage: input="
			.. clean(usage.input_tokens)
			.. "; cached="
			.. clean(usage.cached_tokens)
	else
		out[#out + 1] = "Provider usage: unavailable"
	end
	return table.concat(out, "\n")
end

function M.cache(report, detail, first, limit)
	if type(report) ~= "table" then return "Cache report unavailable" end
	first, limit = page_bounds(first, limit or 80)
	local out = {
		string.format(
			"Cache report: partial=%s input=%s cached=%s output=%s hit_pct=%s new=%s repay=%s unknown=%s",
			clean(report.partial),
			clean(report.input),
			clean(report.cached),
			clean(report.output),
			clean(report.hit_pct),
			clean(report.new),
			clean(report.repay),
			clean(report.unknown)
		),
		"Economics are relative token-cost assumptions, not dollars; break-even uses the ledger's 0.9 repayment, 4x summary and 0.1x source-cost model.",
	}
	if detail == "full" then
		local rows, folds = report.rows or {}, report.folds or {}
		out[#out + 1] = string.format("Rows (first=%d limit=%d total=%d):", first, limit, #rows)
		add_page(
			out,
			"cache rows",
			rows,
			first,
			limit,
			function(row)
				return string.format(
					"pos=%s input=%s cached=%s output=%s new=%s repay=%s unknown=%s",
					clean(row.pos),
					clean(row.input),
					clean(row.cached),
					clean(row.output),
					clean(row.new),
					clean(row.repay),
					clean(row.unknown)
				)
			end
		)
		out[#out + 1] = string.format("Folds (first=%d limit=%d total=%d):", first, limit, #folds)
		add_page(
			out,
			"cache folds",
			folds,
			first,
			limit,
			function(fold)
				return string.format(
					"pos=%s span=%s–%s source=%s summary=%s saved=%s prefix=%s repay=%s attribution=%s break_even=%s paid_back=%s cadence_ok=%s",
					clean(fold.pos),
					clean(fold.first),
					clean(fold.last),
					clean(fold.source),
					clean(fold.summary),
					clean(fold.saved),
					clean(fold.prefix),
					clean(fold.repay),
					clean(fold.attribution),
					clean(fold.break_even),
					clean(fold.paid_back),
					clean(fold.cadence_ok)
				)
			end
		)
	else
		out[#out + 1] = "Folds: " .. tostring(#(report.folds or {}))
	end
	return table.concat(out, "\n")
end

function M.excerpt(text, position, limit, query)
	text = tostring(text or ""):gsub("[%c]+", " ")
	limit = math.max(32, math.min(1200, tonumber(limit) or 240))
	local start = 1
	if query then
		local at = text:lower():find(query:lower(), 1, true)
		if at then start = math.max(1, at - math.floor(limit / 3)) end
	end
	while start > 1 do
		local byte = text:byte(start)
		if not byte or byte < 0x80 or byte >= 0xC0 then break end
		start = start - 1
	end
	local snippet = safe_prefix(text:sub(start), limit)
	if start > 1 then snippet = "…" .. snippet end
	if start + limit - 1 < #text then snippet = snippet .. "…" end
	return string.format("position %s: %s", tostring(position), safe_prefix(snippet, limit + 6))
end
return M
