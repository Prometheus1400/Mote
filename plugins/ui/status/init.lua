-- Bundled working indicator and queue preview (Phase 6B,
-- decisions 0025/0048/0049). Owner: mote.ui.status.
--
-- Two ordinary widgets above the composer, registered through the
-- same public Lua API as any third-party view; users can reorder,
-- replace or hide either independently (the layout chooses order by
-- area "above-composer"; registration order here is spinner, queue).
--
-- Live contract: Rust calls each render once per frame with ONE
-- table argument { width, height, theme, focused, owner, view,
-- data } and reuses the returned rows until a host input changes
-- or the view asks for a refresh (mote.ui.request_refresh). All live
-- values arrive in `data`; nothing here reads user configuration:
--
--   spinner data: { active = boolean, label = string?,
--                   frame = integer?, step = integer?,
--                   attempt = integer? }
--     `frame` is Rust's spinner tick counter; the glyph sequence is
--     presentation-owned here. Inactive renders no rows.
--   queue data:   { pending_input = { string, ... } }
--     Session-held follow-ups in order. Empty renders no rows.
--
-- Rust wraps/clips the returned lines to the supplied width, so
-- long labels and queue entries need no truncation here.
--
-- Stability: an idle spinner returns one blank row, not no rows, so
-- the composer does not move when a turn starts or ends.
--
-- Footer: `setup` also registers a simple footer through
-- mote.register_ui_status: directory and branch on the left, model,
-- effort and context use on the right. Presets that have their own
-- footer call `activity` instead, so there is never a second footer.

---@class BundledStatusData
---@field active boolean?
---@field label string?
---@field frame number?
---@field step number?
---@field attempt number?
---@field pending_input string[]?

---@class BundledStatusViewArg
---@field data BundledStatusData?

---@class BundledViewResult
---@field lines string[]

local FRAMES = { "⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏" }

---@param arg BundledStatusViewArg?
---@return BundledStatusData
local function data_of(arg)
	if type(arg) == "table" and type(arg.data) == "table" then
		return arg.data
	end
	return {}
end

---@param arg BundledStatusViewArg?
---@return BundledViewResult
local function render_spinner(arg)
	local data = data_of(arg)
	if not data.active then
		return { lines = { "" } }
	end
	local frame = tonumber(data.frame) or 0
	local glyph = FRAMES[(frame % #FRAMES) + 1]
	local label = type(data.label) == "string" and data.label or "working"
	local line = glyph .. " " .. label
	if tonumber(data.step) and data.step > 0 then
		line = line .. " · step " .. tostring(data.step)
	end
	if tonumber(data.attempt) and data.attempt > 1 then
		line = line .. " · attempt " .. tostring(data.attempt)
	end
	return { lines = { line } }
end

---@return table
local function footer()
	return { left = { "cwd", "branch" }, right = { "model", "effort", "context" } }
end

---@param arg BundledStatusViewArg?
---@return BundledViewResult
local function render_queue(arg)
	local data = data_of(arg)
	local pending = data.pending_input
	if type(pending) ~= "table" or #pending == 0 then
		return { lines = {} }
	end
	---@type string[]
	local lines = {}
	for index, text in ipairs(pending) do
		lines[#lines + 1] = "⧗ " .. tostring(index) .. ". " .. (type(text) == "string" and text or ""):gsub("\n", " ")
	end
	return { lines = lines }
end

---@param host table?
local function activity(host)
	local mote = host or mote
	---@type MoteViewSpec
	local spinner = { id = "spinner", area = "above-composer", focusable = false, render = render_spinner }
	---@type MoteViewSpec
	local queue = { id = "queue", area = "above-composer", focusable = false, render = render_queue }
	mote.register_view(spinner)
	mote.register_view(queue)
end

return {
	-- Runs as a plugin of its own or from a preset, which passes its own
	-- `mote` so the widgets belong to that preset.
	setup = function(_, host)
		activity(host)
		local mote = host or mote
		mote.register_ui_status(footer)
	end,
	-- The activity widgets only, for a preset that has its own footer.
	activity = activity,
}
