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

---@class BundledPromptContext
---@field contributions BundledPromptContribution[]?
---@field tools table[]?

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

	local tools = ctx.tools or {}
	if #tools > 0 then
		parts[#parts + 1] = "Tool guidance: use the available tools for file and shell work."
	end

	return table.concat(parts, "\n\n")
end

return {
	---@param _opts table?
	setup = function(_opts)
		mote.register_prompt_builder(build_prompt)
	end,
}
