-- Bundled reasoning-effort control (owner mote.keys.effort).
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

return {
	setup = function()
		mote.register_action("cycle-effort", function(_ctx)
			---@type BundledEffortStatus
			local status = mote.effort.get()
			if status.support ~= "levels" then
				return status.report
			end
			-- Returns once the change is accepted; a held save shows as pending
			-- and this handler never waits for its confirmation. JSON null
			-- arrives as a sentinel table (truthy), so check for strings.
			mote.effort.cycle()
			---@type BundledEffortStatus
			local after = mote.effort.get()
			if type(after.pending) == "string" then
				return "effort " .. after.pending .. " (saving)"
			end
			local shown = type(after.badge) == "string" and after.badge or after.requested
			return "effort " .. shown
		end, { scope = "global", shortcut = "shift+tab" })
	end,
}
