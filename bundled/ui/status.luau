-- Bundled working indicator and queue preview (Phase 6B,
-- decisions 0025/0048/0049). Owner: bundled.status.
--
-- Two ordinary widgets above the composer, registered through the
-- same public Luau API as any third-party view; users can reorder,
-- replace or hide either independently (the layout chooses order by
-- area "above-composer"; registration order here is spinner, queue).
--
-- Live contract: Rust calls each render once per frame with ONE
-- table argument { width, height, theme, focused, owner, view,
-- data } and reuses the returned rows until a host input changes
-- or the view asks for a refresh (mote.request_refresh). All live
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

local FRAMES = { "⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏" }

local function data_of(arg)
	if type(arg) == "table" and type(arg.data) == "table" then
		return arg.data
	end
	return {}
end

local function render_spinner(arg)
	local data = data_of(arg)
	if not data.active then
		return { lines = {} }
	end
	local frame = tonumber(data.frame) or 0
	local glyph = FRAMES[(frame % #FRAMES) + 1]
	local line = glyph .. " " .. (tostring(data.label or "working"))
	if tonumber(data.step) and data.step > 0 then
		line = line .. " · step " .. tostring(data.step)
	end
	if tonumber(data.attempt) and data.attempt > 1 then
		line = line .. " · attempt " .. tostring(data.attempt)
	end
	return { lines = { line } }
end

local function render_queue(arg)
	local data = data_of(arg)
	local pending = data.pending_input
	if type(pending) ~= "table" or #pending == 0 then
		return { lines = {} }
	end
	local lines = {}
	for index, text in ipairs(pending) do
		lines[#lines + 1] = "⧗ " .. tostring(index) .. ". " .. tostring(text):gsub("\n", " ")
	end
	return { lines = lines }
end

return {
	setup = function()
		mote.register_view({ id = "spinner", area = "above-composer", focusable = false, render = render_spinner })
		mote.register_view({ id = "queue", area = "above-composer", focusable = false, render = render_queue })
	end,
}
