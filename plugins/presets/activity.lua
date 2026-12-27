-- Working indicator and queue preview (decisions 0025/0048/0049): what the look
-- `mote` adds to the native one. `quiet` has them too. `require("./activity.lua")` returns `activity(mote)`, which
-- registers two ordinary widgets above the composer through the public API:
-- the spinner and the queue. A preset that has its own indicator does not
-- call it.
--
-- Live contract: Rust calls each render once per frame with ONE table
-- argument { width, height, theme, focused, owner, view, data } and reuses
-- the returned rows until a host input changes or the view asks for a
-- refresh (mote.ui.request_refresh). All live values arrive in `data`;
-- nothing here reads user configuration:
--
--   spinner data: { active = boolean, label = string?,
--                   frame = integer?, step = integer?,
--                   attempt = integer?, retry = MoteRetryWait? }
--     `retry` is set while a failed request waits to be sent again. `label`
--     then says why and for how long.
--     `frame` is Rust's spinner tick counter; the glyph sequence is
--     presentation-owned here. Inactive renders no rows.
--   queue data:   { pending_input = { { kind = "steering" | "follow_up",
--                   text = string, number = integer?, held = boolean },
--                   ... } }
--     Queued messages in order. `number` is set on follow-ups only (from 1,
--     the number /remove-followup takes). `held` marks a paused queue.
--     Empty renders no rows.
--
-- Each row is cut to the width.
--
-- Stability: an idle spinner returns one blank row, not no rows, so the
-- composer does not move when a turn starts or ends.

---@class PresetStatusData
---@field active boolean?
---@field label string?
---@field frame number?
---@field step number?
---@field attempt number?
---@field retry MoteRetryWait?
---@field pending_input PresetQueueItem[]?

---@class PresetQueueItem
---@field kind "steering"|"follow_up"
---@field text string
---@field number integer?
---@field held boolean

---@class PresetStatusViewArg
---@field data PresetStatusData?

---@class PresetViewResult
---@field lines (string|MoteUiLine)[]

local make_kit = require('./kit.lua')

local FRAMES = { "⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏" }

---@param arg PresetStatusViewArg?
---@return PresetStatusData
local function data_of(arg)
	if type(arg) == "table" and type(arg.data) == "table" then
		return arg.data
	end
	return {}
end

---@param arg PresetStatusViewArg?
---@return PresetViewResult
local function render_spinner(arg)
	local data = data_of(arg)
	if not data.active then
		return { lines = { "" } }
	end
	local frame = tonumber(data.frame) or 0
	local glyph = FRAMES[(frame % #FRAMES) + 1]
	local label = type(data.label) == "string" and data.label or "working"
	local rest = ""
	if data.retry then
		-- The label already counts the attempts.
		rest = " · Esc to stop"
	else
		if tonumber(data.step) and data.step > 0 then rest = " · step " .. tostring(data.step) end
		if tonumber(data.attempt) and data.attempt > 1 then rest = rest .. " · attempt " .. tostring(data.attempt) end
	end
	return { lines = { { spans = {
		{ text = " " .. glyph .. " ", token = "accent" },
		{ text = label, token = "text.primary" },
		{ text = rest, token = "text.muted" },
	} } } }
end

---@param arg PresetStatusViewArg?
---@return PresetViewResult
local function render_queue(arg)
	local data = data_of(arg)
	local pending = data.pending_input
	if type(pending) ~= "table" or #pending == 0 then
		return { lines = {} }
	end
	---@type (string|MoteUiLine)[]
	local lines = {}
	local held = false
	for _, item in ipairs(pending) do
		held = held or item.held == true
	end
	if held then
		lines[#lines + 1] = { spans = { { text = " ↳ paused · /resume-followups runs the queue", token = "text.muted" } } }
	end
	for _, item in ipairs(pending) do
		-- Steering has no number; follow-ups carry the number /remove-followup takes.
		local label = item.number and (tostring(item.number) .. ". ") or ""
		local text = (type(item.text) == "string" and item.text or ""):gsub("\n", " ")
		lines[#lines + 1] = { spans = { { text = " ↳ " .. label, token = "text.muted" }, { text = text, token = "text.secondary" } } }
	end
	return { lines = lines }
end

---@param mote table
return function(mote)
	local kit = make_kit(mote)
	-- One row each: a row that wraps would move the composer.
	local function fitted(drawn, width)
		for _, line in ipairs(drawn.lines) do
			if type(line) == "table" then line.spans = mote.ui.truncate_spans(line.spans, kit.width(width), true) end
		end
		return drawn
	end
	---@type MoteViewSpec
	local spinner = { id = "spinner", area = "above-composer", focusable = false, render = function(arg)
		return kit.draws_working(data_of(arg)) and fitted(render_spinner(arg), arg.width) or { lines = {} }
	end }
	---@type MoteViewSpec
	local queue = { id = "queue", area = "above-composer", focusable = false, render = function(arg)
		return kit.draws_queue() and fitted(render_queue(arg), arg.width) or { lines = {} }
	end }
	mote.register_view(spinner)
	mote.register_view(queue)
end
