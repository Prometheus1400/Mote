-- Which models an agent can have, and what they are called: those of
-- `opts.models`, or else all that `/model` offers.

---@param mote Mote
---@param configured (string|MoteSubagentModel)[] `opts.models`
return function(mote, configured)
	local own = {}
	for index, model in ipairs(configured) do
		if type(model) == "string" then model = { model = model } end
		own[index] = {
			name = model.name or model.model,
			model = model.model,
			connection = model.connection,
			effort = model.effort,
		}
	end

	local M = {}

	---All of them, each with a name of its own. `current` marks the one of the
	---open session.
	---@return { name: string, model: string, connection?: string, effort?: string, current?: boolean }[]
	function M.list()
		if #own > 0 then return own end
		local ok, found = pcall(mote.model.list)
		if not ok then return {} end
		local count, out = {}, {}
		for _, model in ipairs(found) do
			count[model.model] = (count[model.model] or 0) + 1
		end
		for index, model in ipairs(found) do
			local name = count[model.model] > 1 and model.connection .. "/" .. model.model or model.model
			out[index] =
				{ name = name, model = model.model, connection = model.connection, current = model.current or nil }
		end
		return out
	end

	---The model called `name`, or nil.
	function M.find(name)
		local by_id
		for _, model in ipairs(M.list()) do
			if model.name == name then return model end
			-- Two connections have it. That of the open session is meant.
			if model.model == name and (model.current or not by_id) then by_id = model end
		end
		return by_id
	end

	---Their names in one line, for the agent.
	function M.names()
		local out = {}
		for index, model in ipairs(M.list()) do
			out[index] = model.name .. (model.current and " (yours)" or "")
		end
		return table.concat(out, ", ")
	end

	return M
end
