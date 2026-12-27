-- Working indicator and queue preview (decisions 0025/0048/0049), shared by
-- the presets. `require("./activity.lua")` returns `activity(mote)`, which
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
-- Rust wraps/clips the returned lines to the supplied width, so long labels
-- and queue entries need no truncation here.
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
---@field lines string[]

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
	local line = glyph .. " " .. label
	if data.retry then
		-- The label already counts the attempts.
		return { lines = { line .. " · Esc to stop" } }
	end
	if tonumber(data.step) and data.step > 0 then
		line = line .. " · step " .. tostring(data.step)
	end
	if tonumber(data.attempt) and data.attempt > 1 then
		line = line .. " · attempt " .. tostring(data.attempt)
	end
	return { lines = { line } }
end

---@param arg PresetStatusViewArg?
---@return PresetViewResult
local function render_queue(arg)
	local data = data_of(arg)
	local pending = data.pending_input
	if type(pending) ~= "table" or #pending == 0 then
		return { lines = {} }
	end
	---@type string[]
	local lines = {}
	local held = false
	for _, item in ipairs(pending) do
		held = held or item.held == true
	end
	if held then
		lines[#lines + 1] = "⧗ paused · /resume-followups runs the queue"
	end
	for _, item in ipairs(pending) do
		-- Steering has no number; follow-ups carry the number /remove-followup takes.
		local label = item.number and (tostring(item.number) .. ". ") or ""
		lines[#lines + 1] = "⧗ " .. label .. (type(item.text) == "string" and item.text or ""):gsub("\n", " ")
	end
	return { lines = lines }
end

---@param mote table
return function(mote)
	local kit = make_kit(mote)
	---@type MoteViewSpec
	local spinner = { id = "spinner", area = "above-composer", focusable = false, render = function(arg)
		return kit.draws_working(data_of(arg)) and render_spinner(arg) or { lines = {} }
	end }
	---@type MoteViewSpec
	local queue = { id = "queue", area = "above-composer", focusable = false, render = function(arg)
		return kit.draws_queue() and render_queue(arg) or { lines = {} }
	end }
	mote.register_view(spinner)
	mote.register_view(queue)
end
