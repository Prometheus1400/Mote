-- What each infinite-context tool call does, for every look to draw in its own style.
-- Older problems and no-ops can be ordinary results, so the text of the result
-- decides whether a call worked, as well as its status.

local size_label = require("./projection.lua").size_label

local function one_line(text) return (tostring(text or ""):gsub("%s+", " "):match("^%s*(.-)%s*$")) end

local function plural(count, word) return ("%d %s%s"):format(count, word, count == 1 and "" or "s") end

-- running, done and failed words for one call; `good` starts a good result.
local function verb(call, good, running, done, failed)
	if call.status == "running" then return running, false end
	local worked = call.status == "success" and (call.output or ""):sub(1, #good) == good
	return worked and done or failed, worked
end

-- A good result adds nothing to its row; a problem is shown.
local function done(description, worked)
	if worked then description.body = false end
	return description
end

local M = {}

---@param call MoteDescribeCall
---@return MoteToolDescription
function M.compress(call)
	local text, worked = verb(call, "Compressed blocks:", "Folding", "Folded", "Could not fold")
	local output = call.output or ""
	if call.status == "success" and output:match("^Nothing folded:") then return { verb = "Skipped folding" } end
	local accepted, total = output:match("^Compressed blocks: (%d+) of (%d+)")
	local estimate = worked and tonumber(output:match("Estimated savings: (%d+) tokens"))
	local saved = estimate and estimate > 0 and "saved ≈" .. size_label(estimate) or nil
	if worked and accepted and accepted ~= total then
		return {
			verb = text,
			subject = accepted .. " of " .. total .. " ranges",
			detail = saved,
			body = output:match("\n(Skipped:.*)$"),
		}
	end
	local topics, ranges = {}, type(call.args.ranges) == "table" and call.args.ranges or {}
	for _, range in ipairs(ranges) do
		local topic = type(range) == "table" and one_line(range.topic) or ""
		if topic ~= "" then topics[#topics + 1] = topic end
	end
	local named = table.concat(topics, ", ")
	if saved then named = named == "" and saved or saved .. " · " .. named end
	return done({ verb = text, subject = plural(#ranges, "range"), detail = named }, worked)
end

---@param call MoteDescribeCall
---@return MoteToolDescription
function M.recall(call)
	local text, worked = verb(call, "Evidence page", "Recalling", "Recalled", "Could not recall")
	local out = { verb = text, subject = "block " .. one_line(call.args.block_id) }
	if worked then
		local shown, total = call.output:match("items=(%d+); total_items=(%d+)")
		if shown then
			out.detail = shown == total and plural(tonumber(total), "item") or ("%s of %s items"):format(shown, total)
		end
		out.body = call.output:match("\n(.*)$") or false
	end
	return out
end

---@param call MoteDescribeCall
---@return MoteToolDescription
function M.search(call)
	local text, worked = verb(
		call,
		"Search results:",
		"Searching infinite-context for",
		"Searched infinite-context for",
		"Could not search infinite-context for"
	)
	local out = { verb = text, subject = one_line(call.args.query) }
	if worked then
		-- At the start of a line, so that text inside an excerpt is not counted.
		local found = select(2, ("\n" .. call.output):gsub("\nposition [%d%-–]+, block [^\n]*", ""))
		out.detail = found == 0 and "no matches" or plural(found, "match"):gsub("matchs$", "matches")
		out.body = found > 0 and call.output:match("\n(.*)$") or false
	end
	return out
end

---@param call MoteDescribeCall
---@return MoteToolDescription
function M.status(call)
	local text, worked = verb(
		call,
		"Infinite context status:",
		"Checking infinite-context",
		"Checked infinite-context",
		"Could not check infinite-context"
	)
	return done({ verb = text }, worked)
end

---@param call MoteDescribeCall
---@return MoteToolDescription
function M.cache(call)
	local text, worked = verb(
		call,
		"Cache report:",
		"Checking the infinite-context cache",
		"Checked the infinite-context cache",
		"Could not check the infinite-context cache"
	)
	local hit = worked and tonumber(call.output:match("hit_pct=(%S+)"))
	return done({ verb = text, detail = hit and ("%.0f%% cached"):format(hit) or nil }, worked)
end

return M
