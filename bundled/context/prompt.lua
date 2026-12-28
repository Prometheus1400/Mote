-- Bundled prompt builder (owner: bundled.prompt).
--
-- Joins the system prompt once per agent step: who the agent is, the rules for
-- its work, what other extensions contributed, and where it runs. It ends with
-- what changes most, which is the date and the model. The context manager may
-- then keep, adapt or omit the result. Tool availability is enforced by the
-- tool system, not by this text.
--
-- A contribution names its section, which becomes a heading. The sections in
-- FIRST come first. The others follow in the order in which they were
-- registered.

local FIRST = { "Project instructions", "Skills" }
local UNNAMED = "Other instructions"

local IDENTITY = [[
You are Mote, a coding agent in the user's terminal. You read and change files and run commands to do what the user asks.

- Before you delete or overwrite something the user may need, or do something that others will see, ask. Do not ask if the user told you to do it.
- Be concise. Say what you changed, and name files by path, with line numbers where they help.]]

local RULES = [[
- Read the code that a change touches before you change it, and follow its patterns.
- Make the smallest change that completes the task.
- Never undo changes that you did not make. The user or another agent may be working in the same files.
- Run the checks that fit the change. Say what failed and what you did not check.]]

---@class BundledPromptOptions
---@field identity string? who the agent is, unless whoever started the session said so
---@field rules string? the rules for every agent

---@param opts BundledPromptOptions
---@param name string
---@param default string
---@return string
local function text_option(opts, name, default)
	local text = opts[name]
	if text == nil then return default end
	if type(text) ~= "string" then error(("bundled.prompt: `%s` must be a text"):format(name), 0) end
	return text
end

---@param ctx MotePromptBuildContext
---@return string
local function environment(ctx)
	local lines = {}
	if ctx.directory then lines[#lines + 1] = "- Working directory: " .. ctx.directory end
	lines[#lines + 1] = "- Platform: " .. mote.env.platform()
	lines[#lines + 1] = "- Date: " .. os.date("%Y-%m-%d")
	if ctx.model then lines[#lines + 1] = "- Model: " .. ctx.model.model end
	return table.concat(lines, "\n")
end

---@param identity string
---@param rules string
---@return MotePromptBuildCallback
local function builder(identity, rules)
	return function(ctx)
		local texts, order = {}, {}
		for _, name in ipairs(FIRST) do
			texts[name], order[#order + 1] = {}, name
		end
		for _, contribution in ipairs(ctx.contributions or {}) do
			local name = contribution.section or UNNAMED
			if not texts[name] then
				texts[name], order[#order + 1] = {}, name
			end
			if contribution.text ~= "" then table.insert(texts[name], contribution.text) end
		end

		local parts = { ctx.identity or identity }
		local function add(name, text)
			if text ~= "" then parts[#parts + 1] = "# " .. name .. "\n\n" .. text end
		end
		add("Rules", rules)
		for _, name in ipairs(order) do
			add(name, table.concat(texts[name], "\n\n"))
		end
		add("Environment", environment(ctx))
		return table.concat(parts, "\n\n")
	end
end

return {
	---@param opts BundledPromptOptions?
	setup = function(opts)
		opts = opts or {}
		mote.prompt.register_builder(
			builder(text_option(opts, "identity", IDENTITY), text_option(opts, "rules", RULES))
		)
	end,
}
