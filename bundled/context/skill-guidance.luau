-- Bundled skill-catalog contributor (owner: bundled.skill-guidance).
--
-- Independently replaceable: contributes the skill catalog (name,
-- description, path) for each SKILL.md under the home and project
-- .agents/skills directories, built from the Rust primitives
-- mote.context.home/project_dirs/list_skills (nearest wins per name);
-- this extension owns the merge and framing. Skill bodies are never
-- included here -- the model reads a SKILL.md through the ordinary read
-- tool when a skill applies, so normal tool checks apply.
--
-- The composed catalog is cached in this VM's Luau state, keyed by
-- directory; a VM rebuild (reload / session switch) starts empty.
-- The Rust primitives themselves are stateless.

return {
	setup = function(_opts)
		local cache = {}
		mote.contribute(function(ctx)
			if mote.context == nil then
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
			local skills = {}
			if mote.context.list_skills ~= nil and mote.context.project_dirs ~= nil then
				local by_name = {}
				local function add_from(dir)
					for _, skill in ipairs(mote.context.list_skills(dir) or {}) do
						if type(skill.name) == "string" then
							by_name[skill.name] = skill
						end
					end
				end
				if mote.context.home ~= nil then
					local home = mote.context.home()
					if home ~= nil and home ~= "" then
						add_from(home)
					end
				end
				for _, dir in ipairs(mote.context.project_dirs(directory) or {}) do
					add_from(dir)
				end
				local names = {}
				for name in pairs(by_name) do
					names[#names + 1] = name
				end
				table.sort(names)
				for _, name in ipairs(names) do
					skills[#skills + 1] = by_name[name]
				end
			else
				return nil
			end
			if #skills == 0 then
				cache[key] = false
				return nil
			end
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
		end)
	end,
}
