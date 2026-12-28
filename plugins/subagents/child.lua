-- What the plugin does inside an agent's own Mote. The parent describes the run
-- in an environment variable; see `describe_run` in init.lua.

local VARIABLE = "MOTE_SUBAGENT"

-- "read" or, with a star, "mcp__github__*".
local function matches(pattern, name)
	return name:match("^" .. pattern:gsub("[^%w*]", "%%%0"):gsub("%*", ".*") .. "$") ~= nil
end

local function any(patterns, name)
	for _, pattern in ipairs(patterns) do
		if matches(pattern, name) then return true end
	end
	return false
end

local M = { VARIABLE = VARIABLE, matches = matches }

---The run this Mote is for, or nil in a session of the user's.
---@return { agent: string, depth: integer, prompt: string, tools: string[]?, hide: string[]? }?
function M.run(mote)
	local text = os.getenv(VARIABLE)
	return text and text ~= "" and mote.json.decode(text) or nil
end

---Whether a run gets the tool `name`.
---@param run { tools: string[]?, hide: string[]? }
---@param hide string[] tools no agent gets
function M.allows(run, hide, name)
	if any(hide, name) or any(run.hide or {}, name) then return false end
	return run.tools == nil or any(run.tools, name)
end

---@param run table
---@param hide string[] tools no agent gets
function M.setup(mote, run, hide)
	mote.prompt.register_contributor(function() return run.prompt end)
	mote.tools.register_filter(function(info) return M.allows(run, hide, info.name) end)
end

return M
