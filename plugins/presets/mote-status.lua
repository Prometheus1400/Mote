-- mote-status: the native look plus the working indicator, the queue preview
-- and a footer (directory and branch on the left, model, effort and context
-- use on the right). Everything is drawn by public registrations, so a
-- preset that has its own footer or indicator replaces this one whole.

local activity = require('./activity.lua')

---@return table
local function footer()
	return { left = { "cwd", "branch" }, right = { "model", "effort", "context" } }
end

---@param mote table
---@return nil
return function(mote)
	activity(mote)
	mote.register_ui_status(footer)
end
