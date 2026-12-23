-- Bundled prompt builder (owner: bundled.prompt).
--
-- Assembles the guidance handed to the selected context manager once per
-- agent step: base instructions, the independent contributions collected
-- from other extensions this step (project guidance, the skill catalog,
-- workflow advice, ...), and guidance for the tools selected for this
-- step. The builder chooses what to include; the manager may then keep,
-- adapt or omit the result. Tool availability is enforced by the tool
-- system, not by this text.

---@class BundledPromptContribution
---@field text string?

---@class BundledPromptTool
---@field name string?
---@field schema string?

---@class BundledPromptContext
---@field contributions BundledPromptContribution[]?
---@field tools BundledPromptTool[]?

---@param ctx BundledPromptContext
---@return string
local function build_prompt(ctx)
	---@type string[]
	local parts = {
		"You are Mote, a coding agent. Report file changes accurately and concisely.",
	}

	for _, contribution in ipairs(ctx.contributions or {}) do
		local text = contribution.text
		if type(text) == "string" and text ~= "" then
			parts[#parts + 1] = text
		end
	end

	---@type BundledPromptTool[]
	local tools = ctx.tools or {}
	if #tools > 0 then
		---@type string[]
		local lines = { "Tool guidance: use the available tools for file and shell work; their definitions follow." }
		for _, tool in ipairs(tools) do
			local schema = tool.schema or ""
			if schema ~= "" then
				lines[#lines + 1] = string.format("- %s: %s", tool.name or "", schema)
			else
				lines[#lines + 1] = string.format("- %s", tool.name or "")
			end
		end
		parts[#parts + 1] = table.concat(lines, "\n")
	end

	return table.concat(parts, "\n\n")
end

return {
	---@param _opts table?
	setup = function(_opts)
		mote.register_prompt(build_prompt)
	end,
}
