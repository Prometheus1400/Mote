-- Bundled skill-catalog contributor (owner: bundled.skill-guidance).
--
-- Independently replaceable: contributes the skill catalog (name,
-- description, path) discovered by mote.discovery.discover for the home
-- and project .agents/skills directories (nearest wins per name, sorted
-- by name, bounded file reads), built from the Rust primitive; this
-- extension owns only the framing. Skill bodies are never included here
-- -- the model reads a SKILL.md through the ordinary read tool when a
-- skill applies, so normal tool checks apply.
--
-- The composed catalog is cached in this VM's Lua state, keyed by
-- directory; a VM rebuild (reload / session switch) starts empty.
-- The Rust primitives themselves are stateless.

---@class BundledSkillInfo
---@field name string?
---@field description string?
---@field path string?

---@class BundledSkillGuidanceContext
---@field directory string?

return {
	---@param _opts table?
	setup = function(_opts)
		---@type table<string, string|false>
		local cache = {}
		---@type fun(ctx: BundledSkillGuidanceContext?): string?
		local contribute = function(ctx)
			if mote.discovery == nil or mote.discovery.discover == nil then
				return nil
			end
			local directory = nil
			if ctx ~= nil then
				directory = ctx.directory
			end
			local key = directory or ""
			local hit = cache[key]
			if hit ~= nil then
				return hit or nil
			end
			local discovery = mote.discovery.discover(directory, "skills")
			---@type BundledSkillInfo[]
			local skills = discovery and discovery.skills or {}
			if #skills == 0 then
				cache[key] = false
				return nil
			end
			---@type string[]
			local lines = {
				"Available skills: when a skill applies to the task, read its SKILL.md "
					.. "with the read tool before following it.",
			}
			for _, skill in ipairs(skills) do
				local description = skill.description or ""
				if description ~= "" then
					lines[#lines + 1] = string.format("- %s: %s (%s)", skill.name or "", description, skill.path or "")
				else
					lines[#lines + 1] = string.format("- %s (%s)", skill.name or "", skill.path or "")
				end
			end
			local composed = table.concat(lines, "\n")
			cache[key] = composed
			return composed
		end
		mote.register_prompt_contributor(contribute)
	end,
}
