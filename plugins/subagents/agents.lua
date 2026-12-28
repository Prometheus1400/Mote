-- Agents defined in Markdown files: a header between two `---` lines, then the
-- agent's prompt. See README.md for the fields.

local _, here = ...
local BUNDLED = here:match("^(.*)[/\\]") or "."

-- Goes to the agent's process in one environment variable, which Linux limits.
local MAX_PROMPT = 48 * 1024

local EFFORTS = { "default", "off", "minimal", "low", "medium", "high", "xhigh", "max" }
local IS_EFFORT =
	{ default = true, off = true, minimal = true, low = true, medium = true, high = true, xhigh = true, max = true }

local function trim(text) return (text:gsub("^%s+", ""):gsub("%s+$", "")) end

local function unquoted(text)
	text = trim(text)
	local quote = text:match("^[\"']")
	if quote then
		local inside, after = text:match("^" .. quote .. "(.-)" .. quote .. "%s*(.*)$")
		if inside and (after == "" or after:match("^#")) then return inside end
	end
	return trim((text:gsub("%s#.*$", "")))
end

local function tool_list(text)
	local out = {}
	for item in (text:match("^%[(.*)%]$") or text):gmatch("[^,\n]+") do
		item = unquoted(item)
		if item ~= "" then out[#out + 1] = item end
	end
	if #out == 0 then return nil, "must name at least one tool" end
	return out
end

local function word(text)
	if not text:match("^[%w][%w_.-]*$") then return nil, "must be one word of letters, digits, `-`, `_` and `.`" end
	return text
end

local COLORS = {
	accent = true,
	success = true,
	warning = true,
	error = true,
	["text.primary"] = true,
	["text.secondary"] = true,
	["text.muted"] = true,
}

-- field = check(text), which returns the value, or nil and what it must be
local FIELDS = {
	name = word,
	description = function(text) return text end,
	model = function(text) return text end,
	color = function(text)
		if not COLORS[text] then
			return nil, "must be a colour of the theme: accent, success, warning, error or text.*"
		end
		return text
	end,
	effort = function(text)
		if not IS_EFFORT[text] then return nil, "must be an effort level, such as `high`" end
		return text
	end,
	hidden = function(text)
		if text ~= "true" and text ~= "false" then return nil, "must be `true` or `false`" end
		return text == "true"
	end,
	tools = tool_list,
	hide = tool_list,
}

-- The fields of a header: one line each, or continued on indented lines, as a
-- `|` or `>` text or as a `- item` list.
local function fields(header)
	local out, key, block = {}, nil, nil
	for line in (header .. "\n"):gmatch("(.-)\n") do
		local name, value = line:match("^([%w_-]+):%s*(.-)%s*$")
		local item = key and line:match("^%s*%-%s+(.+)$")
		if name then
			if out[name] then return nil, ("`%s` is there twice"):format(name) end
			key, block = name, value:match("^([|>])[-+]?$")
			out[name] = block and "" or unquoted(value)
		elseif line:match("^%s*$") or line:match("^#") then
			if block == "|" then out[key] = out[key] .. "\n" end
		elseif item and not block then
			out[key] = out[key] .. "\n" .. item
		elseif key and line:match("^%s") then
			out[key] = out[key] .. (block == "|" and "\n" or " ") .. trim(line)
		else
			return nil, ("cannot read the line %q"):format(line)
		end
	end
	for name, value in pairs(out) do
		out[name] = trim(value)
	end
	return out
end

---@param text string the file
---@param file string its name, without the folder
---@return table? agent
---@return string? problem
local function parse(text, file)
	text = text:gsub("^\239\187\191", ""):gsub("\r\n", "\n")
	local rest = (text .. "\n"):match("^%-%-%-[ \t]*(\n.*)$")
	local header, prompt = (rest or ""):match("^(.-)\n%-%-%-[ \t]*\n(.*)$")
	if not header then return nil, "it must start with a header between two `---` lines" end
	local given, problem = fields(header)
	if not given then return nil, problem end
	local agent = { name = file:gsub("%.md$", ""), prompt = trim(prompt), hidden = false }
	for name, value in pairs(given) do
		if not FIELDS[name] then return nil, ("there is no field `%s`"):format(name) end
		if value == "" then return nil, ("`%s` is empty"):format(name) end
		local checked, wrong = FIELDS[name](value)
		if checked == nil then return nil, ("`%s` %s"):format(name, wrong) end
		agent[name] = checked
	end
	if not word(agent.name) then return nil, "its file name is not one word, so it needs a `name`" end
	if not agent.description then return nil, "it needs a `description`, which says when to use it" end
	if #agent.prompt > MAX_PROMPT then return nil, ("its text is longer than %d KiB"):format(MAX_PROMPT // 1024) end
	return agent
end

local M = { EFFORTS = EFFORTS }

function M.is_effort(text) return IS_EFFORT[text] == true end

---@param mote Mote
---@param bundled boolean whether to have the agent that comes with the plugin
function M.loader(mote, bundled)
	-- Folders in which agents are looked for, the nearest one last.
	local function folders(dirs, directory)
		local out = { bundled and BUNDLED or nil }
		for _, dir in ipairs(dirs) do
			if dir:match("^~/") then
				local home = mote.env.home()
				if home then out[#out + 1] = home .. dir:sub(2) end
			elseif dir:match("^[/\\]") or dir:match("^%a:") then
				out[#out + 1] = dir
			else
				for _, parent in ipairs(mote.discovery.project_dirs(directory)) do
					out[#out + 1] = parent .. "/" .. dir
				end
			end
		end
		return out
	end

	---@param dirs string[]
	---@param directory string the session's folder
	---@return { by_name: table<string, table>, names: string[], problems: string[] }
	return function(dirs, directory)
		local found = { by_name = {}, names = {}, problems = {} }
		for _, folder in ipairs(folders(dirs, directory)) do
			for _, entry in ipairs(mote.fs.list(folder) or {}) do
				-- The plugin's own folder also has its README.
				local wanted = not entry.folder and entry.name:match("%.md$")
				if wanted and (folder ~= BUNDLED or entry.name == "general.md") then
					local path = folder .. "/" .. entry.name
					local text = mote.fs.read_text(path)
					local agent, problem
					if text then
						agent, problem = parse(text, entry.name)
					else
						problem = "it cannot be read"
					end
					if agent then
						agent.path, agent.bundled = path, folder == BUNDLED
						found.by_name[agent.name] = agent
					else
						found.problems[#found.problems + 1] = ("%s: %s"):format(path, problem)
					end
				end
			end
		end
		for name in pairs(found.by_name) do
			found.names[#found.names + 1] = name
		end
		table.sort(found.names)
		return found
	end
end

return M
