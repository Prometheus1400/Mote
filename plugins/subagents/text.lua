-- Small text helpers.

local M = {}

function M.one_line(text) return (tostring(text or ""):gsub("%s+", " "):match("^%s*(.-)%s*$")) end

-- At most `limit` bytes, without cutting a character.
function M.cut(text, limit)
	if #text <= limit then return text end
	while limit > 0 and (text:byte(limit + 1) & 0xC0) == 0x80 do
		limit = limit - 1
	end
	return text:sub(1, limit)
end

function M.short(text, limit)
	text = M.one_line(text)
	local kept = M.cut(text, limit)
	return kept == text and text or kept .. "…"
end

function M.duration(seconds)
	if seconds < 60 then return seconds .. "s" end
	if seconds < 3600 then return string.format("%dm %02ds", seconds // 60, seconds % 60) end
	return string.format("%dh %02dm", seconds // 3600, seconds % 3600 // 60)
end

function M.count(value)
	if value < 1000 then return tostring(value) end
	return string.format(value < 10000 and "%.1fk" or "%.0fk", value / 1000)
end

-- A model and its effort, as in `gpt-6-luna/high`.
function M.model(model, effort)
	if not model then return nil end
	return effort and effort ~= "default" and model .. "/" .. effort or model
end

-- What a tool call does in one line, such as `read src/store/mod.rs`.
function M.call(name, args)
	if type(args) ~= "table" then return name end
	if type(args.command) == "string" then return "$ " .. M.short(args.command, 120) end
	for _, key in ipairs({ "path", "file", "query", "pattern", "url", "name", "id", "action" }) do
		if type(args[key]) == "string" then return name .. " " .. M.short(args[key], 120) end
	end
	return name
end

return M
