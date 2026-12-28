-- File mentions (owner bundled.mentions).
--
-- Typing @ at the start of a word suggests paths from the session directory.
-- The mention stays in the message as text, such as @src/main.rs or
-- @"my notes/a.md", and the model reads the file when it needs it. Nothing is
-- attached. It uses only the public API: mote.fs.search does the finding.

local LIMIT = 20

local GUIDANCE = 'In a user message, @path or @"path with spaces" names a file or directory '
	.. "relative to the working directory. Leave out the @ and the quotes when you "
	.. "pass it to a tool."

---@class MentionsFound
---@field at integer byte position of the @ in the line
---@field query string
---@field quoted boolean

-- The mention that ends where `line` does: an @ that starts a word, then
-- either no whitespace, or an opening quote that is not closed yet.
---@param line string the cursor's line up to the cursor
---@return MentionsFound?
local function mention_at_end(line)
	local from = 1
	while true do
		local at = line:find("@", from, true)
		if not at then return nil end
		if at > 1 and not line:sub(at - 1, at - 1):match("[%s%(%[{<'\"`]") then
			from = at + 1
		elseif line:sub(at + 1, at + 1) == '"' then
			local index = at + 2
			while index <= #line and line:sub(index, index) ~= '"' do
				index = index + (line:sub(index, index + 1) == '\\"' and 2 or 1)
			end
			if index > #line then return { at = at, query = (line:sub(at + 2):gsub('\\"', '"')), quoted = true } end
			from = index + 1
		else
			local space = line:find("%s", at + 1)
			if not space then return { at = at, query = line:sub(at + 1), quoted = false } end
			from = space
		end
	end
end

-- What after the cursor belongs to the mention, and is replaced with it.
---@param after string the draft from the cursor on
---@param quoted boolean
---@return string
local function rest_of(after, quoted)
	local rest
	if quoted then
		-- A quote with a space or nothing after it closes this mention.
		rest = after:match('^[^"\n]*"%f[%s%z]') or ""
	else
		rest = after:match("^[^%s%)%]}>,;]*")
	end
	-- The one space that follows a file is written again with it.
	return rest .. (after:sub(#rest + 1, #rest + 1) == " " and " " or "")
end

---@param match MoteFileMatch
---@param rest string
---@param range [integer, integer]
---@return MoteSuggestionSpec
local function suggestion(match, rest, range)
	local directory = match.kind == "directory"
	local path = match.path .. (directory and "/" or "")
	local quoted = path:find('[%s"]') ~= nil
	local text = quoted and ('@"' .. path:gsub('"', '\\"') .. '"') or ("@" .. path)
	local cursor
	if directory then
		-- Stay inside it: before the closing quote, with the menu open.
		cursor = utf8.len(text) - (quoted and 1 or 0)
		text = text .. (rest:sub(-1) == " " and " " or "")
	else
		text = text .. " "
	end
	return {
		label = path,
		insert_text = text,
		replace_range = range,
		cursor = cursor,
		keep_open = directory,
		source = "",
	}
end

---@param ctx MoteAutocompleteContributorContext
---@return MoteSuggestionSpec[]?
local function suggest(ctx)
	-- A shell command: an @ means what the command says it means.
	if ctx.draft:sub(1, 1) == "!" then return nil end
	local split = utf8.offset(ctx.draft, ctx.cursor + 1) or (#ctx.draft + 1)
	local before = ctx.draft:sub(1, split - 1)
	local line = before:match("[^\n]*$")
	local mention = mention_at_end(line)
	-- Paths that leave the directory are sent as typed.
	if not mention or mention.query:match("^[/~]") or mention.query:match("^%.%./") then return nil end
	local found = mote.fs.search(mention.query, { limit = LIMIT, refresh = ctx.refresh })

	local rest = rest_of(ctx.draft:sub(split), mention.quoted)
	local start = utf8.len(before:sub(1, #before - #line + mention.at - 1))
	local range = { start, ctx.cursor + utf8.len(rest) }
	local suggestions = {}
	for _, match in ipairs(found.matches) do
		suggestions[#suggestions + 1] = suggestion(match, rest, range)
	end
	local last = suggestions[#suggestions]
	if last and found.indexing then
		last.detail = "still indexing…"
	elseif last and found.truncated then
		last.detail = "only part of this directory is indexed"
	end
	return suggestions
end

return {
	setup = function()
		mote.autocomplete.register_contributor("files", suggest, { trigger = "@" })
		mote.prompt.register_contributor(function() return GUIDANCE end, { section = "File mentions" })
	end,
}
