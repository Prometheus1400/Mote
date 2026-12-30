-- mote.image: a pasted or dropped image file shows as `[Image #1, shot.png]`
-- in the composer, and the pictures a tool call gave the model show under it.
-- See README.md for the options and types.lua for the types.

local restyle = require("bundled.look")

local OWNER = "mote.image"
-- A paste longer than this is not a list of files.
local MAX_CHARS = 8192

local DEFAULTS = {
	label = "Image",
	name = true,
	keep_chip = true,
	render = nil,
	preview = {
		columns = 60,
		rows = 12,
		indent = 4,
		render = nil,
	},
}

local EXTENSIONS = { png = true, jpg = true, jpeg = true, gif = true, webp = true }

-- What the `read` tool opens as an image, told by how the file starts.
local function has_image_content(head)
	return head:sub(1, 8) == "\137PNG\r\n\26\n"
		or head:sub(1, 3) == "\255\216\255"
		or head:sub(1, 6) == "GIF87a"
		or head:sub(1, 6) == "GIF89a"
		or (head:sub(1, 4) == "RIFF" and head:sub(9, 12) == "WEBP")
end

-- The extension comes first, so that a pasted `/dev/stdin` is never opened.
local function is_image(path)
	local extension = path:match("%.(%w+)$")
	if not extension or not EXTENSIONS[extension:lower()] then return false end
	local file = io.open(path, "rb")
	if not file then return false end
	local head = file:read(12)
	file:close()
	return head ~= nil and has_image_content(head)
end

-- The full path a word of the paste means.
local function resolve(word)
	local url = word:match("^file://(/.*)$")
	if url then return (url:gsub("%%(%x%x)", function(hex) return string.char(tonumber(hex, 16)) end)) end
	if word:sub(1, 2) == "~/" then return mote.env.home() .. word:sub(2) end
	if word:sub(1, 1) == "/" then return word end
	return (mote.session.directory() or mote.env.cwd()) .. "/" .. word
end

-- The words of a paste as a shell reads them: terminals escape or quote the
-- paths of dropped files. Nil for an open quote.
local function words(text)
	local out, word, quote = {}, nil, nil
	local i = 1
	while i <= #text do
		local c = text:sub(i, i)
		if quote then
			if c == quote then
				quote = nil
			elseif c == "\\" and quote == '"' and text:sub(i + 1, i + 1):match('[\\"]') then
				i = i + 1
				word = word .. text:sub(i, i)
			else
				word = word .. c
			end
		elseif c == "'" or c == '"' then
			quote, word = c, word or ""
		elseif c == "\\" and i < #text then
			i = i + 1
			word = (word or "") .. text:sub(i, i)
		elseif c:match("%s") then
			if word then out[#out + 1] = word end
			word = nil
		else
			word = (word or "") .. c
		end
		i = i + 1
	end
	if quote then return nil end
	if word then out[#out + 1] = word end
	return out
end

-- The image files a paste names, or nil when it holds anything else.
local function images(text)
	local trimmed = text:match("^%s*(.-)%s*$")
	if trimmed == "" then return nil end
	-- One path that nobody escaped, spaces and all.
	if not trimmed:find("\n", 1, true) then
		local whole = resolve(trimmed)
		if is_image(whole) then return { whole } end
	end
	local paths = {}
	for _, word in ipairs(words(trimmed) or {}) do
		local path = resolve(word)
		if not is_image(path) then return nil end
		paths[#paths + 1] = path
	end
	return paths[1] and paths or nil
end

-- What the model is sent, so that it can tell where the path ends.
local function quoted(path)
	if not path:find("%s") then return path end
	local quote = path:find('"', 1, true) and "'" or '"'
	return quote .. path .. quote
end

-- Whether the character at `index`, counted from 1, needs a space beside it.
local function joins(draft, index)
	local at = index >= 1 and utf8.offset(draft, index)
	if not at or at > #draft then return false end
	return not draft:match("^%s", at)
end

return {
	setup = function(given)
		given = type(given) == "table" and given or {}

		local function element(path, options)
			local name = path:match("[^/]*$")
			local default = {
				label = options.label,
				detail = options.name and name or nil,
				text = quoted(path),
				keep_chip = options.keep_chip,
			}
			if not options.render then return default end
			return options.render({ path = path, name = name }, default) or default.text
		end

		mote.ui.register_tool_images(function(call)
			local options = restyle.options(mote, OWNER, DEFAULTS, given)
			-- A look's `false`, or one with options of the user's over it.
			if not options.preview then return nil end
			local preview = restyle.merge(DEFAULTS.preview, options.preview)
			local columns = math.min(preview.columns, call.width - preview.indent)
			if columns < 1 then return nil end
			local lines = {}
			for _, image in ipairs(call.images) do
				local rows = mote.ui.image_rows(image.path, { columns = columns, rows = preview.rows })
				for _, row in ipairs(rows or {}) do
					row.padding = { left = preview.indent }
				end
				if rows and preview.render then rows = preview.render(image, rows) end
				for _, row in ipairs(rows or {}) do
					lines[#lines + 1] = row
				end
			end
			return lines[1] and lines or nil
		end)

		mote.ui.register_paste(function(paste)
			-- A shell command takes the path as it was pasted.
			if paste.chars > MAX_CHARS or paste.draft:match("^!") then return nil end
			local paths = images(paste.text)
			if not paths then return nil end
			local options = restyle.options(mote, OWNER, DEFAULTS, given)
			local pieces = {}
			-- Apart from the words around them, as sent too.
			if joins(paste.draft, paste.cursor) then pieces[1] = " " end
			for i, path in ipairs(paths) do
				if i > 1 then pieces[#pieces + 1] = " " end
				pieces[#pieces + 1] = element(path, options)
			end
			local after = utf8.offset(paste.draft, paste.cursor + 1)
			if not after or after > #paste.draft or joins(paste.draft, paste.cursor + 1) then
				pieces[#pieces + 1] = " "
			end
			return pieces
		end)
	end,
}
