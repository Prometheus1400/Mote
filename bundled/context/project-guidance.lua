-- Bundled project-instructions contributor (owner: bundled.project-guidance).
--
-- Contributes the text of AGENTS.md files: the one in the home directory first,
-- then those from the project root down to the working directory. This file
-- chooses the files, their order and their limits. Mote only walks and reads.
--
-- The text is cached for the life of this VM, by directory. A reload or another
-- session starts empty.

local NAME = "AGENTS.md"
local MAX_FILES = 32
local MAX_BYTES = 64 * 1024
local INTRODUCTION = "Follow these files. Where two disagree, the later one counts."

---@class BundledProjectGuidanceContext
---@field directory string?

---@param directory string?
---@return string[]
local function texts(directory)
	local folders = mote.discovery.project_dirs(directory)
	local home = mote.env.home()
	if home then table.insert(folders, 1, home) end
	local seen, found, out = {}, 0, {}
	for _, folder in ipairs(folders) do
		local path = folder:gsub("/+$", "") .. "/" .. NAME
		local text = found < MAX_FILES and not seen[path] and mote.fs.read_text(path, MAX_BYTES)
		if text then
			seen[path], found = true, found + 1
			if text ~= "" then
				out[#out + 1] = ('<file path="%s">\n%s\n</file>'):format(path, (text:gsub("%s+$", "")))
			end
		end
	end
	return out
end

return {
	setup = function()
		---@type table<string, string|false>
		local cache = {}
		---@param ctx BundledProjectGuidanceContext?
		---@return string?
		mote.prompt.register_contributor(function(ctx)
			local directory = ctx and ctx.directory
			local key = directory or ""
			if cache[key] == nil then
				local found = texts(directory)
				cache[key] = #found > 0 and INTRODUCTION .. "\n\n" .. table.concat(found, "\n\n")
			end
			return cache[key] or nil
		end, { section = "Project instructions" })
	end,
}
