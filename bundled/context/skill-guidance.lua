-- Bundled skill-catalog contributor (owner: bundled.skill-guidance).
--
-- Contributes the name, description and path of each skill in the
-- `.agents/skills` folders of the home directory and of the directories from
-- the project root down to the working directory. Of two with one name, the
-- nearer one counts. This file chooses the folders, the order and the words.
-- Mote only scans a folder and reads the metadata.
--
-- Skill bodies are not included: the model opens a SKILL.md with the read tool,
-- so the usual tool checks apply. The catalog is cached for the life of this
-- VM, by directory. A reload or another session starts empty.

local FOLDER = "/.agents/skills"
local INTRODUCTION =
	"When one of these skills applies to the task, read its SKILL.md with the `read` tool before you follow it."

---@class BundledSkillGuidanceContext
---@field directory string?

---@param directory string?
---@return MoteContextSkill[]
local function skills(directory)
	local folders = mote.discovery.project_dirs(directory)
	local home = mote.env.home()
	if home then table.insert(folders, 1, home) end
	local by_name, names, out = {}, {}, {}
	for _, folder in ipairs(folders) do
		for _, skill in ipairs(mote.discovery.list_skills(folder:gsub("/+$", "") .. FOLDER)) do
			if not by_name[skill.name] then names[#names + 1] = skill.name end
			by_name[skill.name] = skill
		end
	end
	table.sort(names)
	for index, name in ipairs(names) do
		out[index] = by_name[name]
	end
	return out
end

---@param found MoteContextSkill[]
---@return string
local function catalog(found)
	local lines = { INTRODUCTION }
	for _, skill in ipairs(found) do
		local name = skill.description ~= "" and skill.name .. ": " .. skill.description or skill.name
		lines[#lines + 1] = ("- %s (%s)"):format(name, skill.path)
	end
	return table.concat(lines, "\n")
end

return {
	setup = function()
		---@type table<string, string|false>
		local cache = {}
		---@param ctx BundledSkillGuidanceContext?
		---@return string?
		mote.prompt.register_contributor(function(ctx)
			local directory = ctx and ctx.directory
			local key = directory or ""
			if cache[key] == nil then
				local found = skills(directory)
				cache[key] = #found > 0 and catalog(found)
			end
			return cache[key] or nil
		end, { section = "Skills", tool = "read" })
	end,
}
