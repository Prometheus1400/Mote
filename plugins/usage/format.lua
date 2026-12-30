-- Formatting of mote.usage. A pure module: no `mote`.

local M = {}

-- Provider text as one line that is safe to draw: no control or bidirectional
-- control characters, and at most `max_len` characters.
local function sanitize(text, max_len)
	if text == nil then return "" end
	local s = tostring(text)
	if not utf8.len(s) then s = s:gsub("[\128-\255]+", "?") end
	s = s:gsub("[%z\1-\31\127]", " ")
		:gsub("\194[\128-\159]", " ")
		:gsub("\226\128[\170-\174]", " ")
		:gsub("\226\129[\166-\169]", " ")
		:gsub("%s+", " ")
		:gsub("^ ", "")
		:gsub(" $", "")
	max_len = max_len or 160
	if utf8.len(s) > max_len then return s:sub(1, utf8.offset(s, max_len) - 1) .. "…" end
	return s
end
M.sanitize = sanitize

local function format_duration(seconds)
	seconds = math.max(0, math.floor(seconds + 0.5))
	if seconds < 60 then return seconds .. "s" end
	if seconds < 3600 then return math.floor(seconds / 60 + 0.5) .. "m" end
	local unit, size = "h", 3600
	if seconds >= 86400 then
		unit, size = "d", 86400
	end
	local tenths = math.floor(seconds * 10 / size)
	if tenths % 10 == 0 then return (tenths // 10) .. unit end
	return string.format("%.1f", tenths / 10) .. unit
end
M.format_duration = format_duration

local function reset_text(reset_at, now)
	if not reset_at then return nil, false end
	if reset_at <= now then return nil, true end
	return format_duration(reset_at - now), false
end

local function progress_bar(percent, width)
	width = width or 20
	local filled = math.floor(math.max(0, math.min(100, percent)) / 100 * width + 0.5)
	return string.rep("█", filled) .. string.rep("░", width - filled)
end
M.progress_bar = progress_bar

local function color_for(used, opts)
	local rounded = math.floor(used + 0.5)
	local t = opts.thresholds
	if rounded >= t.error then return opts.tokens.error end
	if rounded >= t.warning then return opts.tokens.warning end
	if rounded >= t.accent then return opts.tokens.accent end
	return opts.tokens.dim
end

function M.footer_spans(snapshot, opts, now)
	local dim = opts.tokens.dim
	local out = {}
	local function add(text, token) table.insert(out, { text = text, token = token or dim }) end
	for _, entry in ipairs(snapshot.providers) do
		if #entry.windows > 0 then
			if #out > 0 then
				add(opts.separator)
			elseif opts.icon ~= "" then
				add(opts.icon .. " ")
			end
			add(sanitize(entry.short, 40) .. ":")
			for index, w in ipairs(entry.windows) do
				if index > 1 then add(",") end
				local reset = reset_text(w.reset_at, now)
				add(
					string.format("%d%%/%s", math.floor(w.used_percent + 0.5), reset or "--"),
					color_for(w.used_percent, opts)
				)
			end
		end
	end
	return out
end

function M.report_lines(snapshot, opts, now)
	local words = opts.words
	local lines = { words.title, "" }
	if #snapshot.providers == 0 then return { snapshot.checked_at > 0 and words.no_providers or words.no_data } end
	-- One width for every provider, so that the bars line up.
	local label_width = 0
	for _, entry in ipairs(snapshot.providers) do
		for _, w in ipairs(entry.windows) do
			label_width = math.max(label_width, utf8.len(w.label))
		end
	end
	for _, entry in ipairs(snapshot.providers) do
		local header = sanitize(entry.label, 40)
		if entry.plan then header = header .. " (" .. sanitize(entry.plan, 40) .. ")" end
		table.insert(lines, header)
		for _, w in ipairs(entry.windows) do
			local reset, passed = reset_text(w.reset_at, now)
			local line = string.format(
				"  %s  %s %3d%%",
				w.label .. string.rep(" ", label_width - utf8.len(w.label)),
				progress_bar(w.used_percent, opts.bar_width),
				math.floor(w.used_percent + 0.5)
			)
			if reset then
				line = line .. "  " .. words.resets_in .. " " .. reset
			elseif passed then
				line = line .. "  " .. words.reset_passed
			end
			table.insert(lines, line)
		end
		if entry.credits then table.insert(lines, "  " .. sanitize(entry.credits, 80)) end
		if entry.error then
			local message = sanitize(entry.error, 200)
			if #entry.windows > 0 then message = words.stale .. ": " .. message end
			table.insert(lines, "  " .. message)
		end
	end
	return lines
end

return M
