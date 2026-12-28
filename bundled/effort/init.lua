-- Reasoning-effort key (owner bundled.effort).
--
-- Shift+Tab cycles the session's supported effort levels. It is an ordinary
-- global action registered through the public API, so a local shortcut, a
-- focused editor or menu, or a user action with higher priority takes the key
-- first, and the binding can be rebound or removed like any other default.
-- It does not depend on the default visual preset.
--
-- Session-only: it never saves a default and writes no transcript rows. Routes
-- without a choice (fixed, unsupported or unknown) answer with the explanation
-- from `mote.effort.get().report` and change nothing.

---@class BundledEffortStatus
---@field requested string
---@field effective string?
---@field pending string?
---@field active string?
---@field support "levels"|"fixed"|"unsupported"|"unknown"
---@field available string[]
---@field badge string?
---@field report string

-- Each press restarts a short settle timer. When presses stop, one notice
-- says where the effort landed, so a burst of presses posts a single line.
local SETTLE_MS = 400

local function announce()
	---@type BundledEffortStatus
	local status = mote.effort.get()
	local text
	if type(status.pending) == "string" then
		text = "effort " .. status.pending .. " (saving)"
	else
		local shown = type(status.badge) == "string" and status.badge or status.requested
		text = "effort " .. shown
	end
	mote.ui.notify(text)
end

return {
	setup = function()
		mote.ui.register_action("cycle-effort", function(_ctx)
			---@type BundledEffortStatus
			local status = mote.effort.get()
			if status.support ~= "levels" then
				mote.ui.notify(status.report, { level = "warning" })
				return
			end
			-- Returns once the change is accepted; a held save shows as pending
			-- and this handler never waits for its confirmation.
			mote.effort.cycle()
			mote.ui.after("effort", SETTLE_MS, announce)
			-- Another session on screen has an effort of its own.
		end, { scope = "global", shortcut = "shift+tab", when = { "main" } })
	end,
}
