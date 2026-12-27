-- mote.history: what you wrote before, found by any word in it. The list is
-- Mote's own (`mote.ui.pick`) and the prompts come from the saved sessions
-- (`mote.history.prompts`). See README.md for the options.

local DEFAULTS = {
	key = "up",
	command = false,
	tabs = { "session", "repo", "all" },
	tab = "repo",
	preview_rows = 5,
	style = { max_rows = 5 },
	separator = " · ",
	words = {
		title = "Prompt history", query = "search> ",
		session = "session", repo = "repo", folder = "folder", all = "all",
		empty = "no earlier prompts", empty_filtered = "no matching prompts",
		now = "now", minutes = "%dm ago", hours = "%dh ago", days = "%dd ago",
	},
	hint = nil,
	row = nil,
}

-- Longer prompts are shown and searched up to here, and used whole.
local PREVIEW_MAX = 8000

local function with_defaults(defaults, given)
	if type(defaults) ~= "table" or #defaults > 0 or type(given) ~= "table" then
		if given == nil then return defaults end
		return given
	end
	local out = {}
	for key, value in pairs(given) do out[key] = value end
	for key, value in pairs(defaults) do out[key] = with_defaults(value, given[key]) end
	return out
end

local function age(words, used_at)
	local minutes = math.max(0, os.time() - used_at // 1000) // 60
	if minutes < 1 then return words.now end
	if minutes < 60 then return words.minutes:format(minutes) end
	if minutes < 1440 then return words.hours:format(minutes // 60) end
	return words.days:format(minutes // 1440)
end

-- The top of the repository around the session's folder, or nil.
local function repository()
	local lines = {}
	local ok, git = pcall(mote.process.spawn, {
		command = { "git", "rev-parse", "--show-toplevel" },
		on_lines = function(batch)
			for _, line in ipairs(batch) do
				if line.stream == "stdout" then lines[#lines + 1] = line.text end
			end
		end,
	})
	if not ok then return nil end
	local exit = git:wait()
	return exit and exit.code == 0 and lines[1] or nil
end

return {
	setup = function(given)
		-- The options now: a look can offer some, and the user's win.
		local function options()
			local opts, owners = DEFAULTS, {}
			for owner, exports in pairs(mote.extensions.exports()) do
				if type(exports.history_options) == "function" then owners[#owners + 1] = owner end
			end
			table.sort(owners)
			for _, owner in ipairs(owners) do
				opts = with_defaults(opts, mote.extensions.get(owner, "history_options")())
			end
			return with_defaults(opts, given)
		end
		local own = with_defaults(DEFAULTS, given)
		local known = { session = true, repo = true, all = true }
		for _, name in ipairs(own.tabs) do
			if not known[name] then error('tabs: "' .. tostring(name) .. '" is not session, repo or all') end
		end

		local function rows(opts, scope, found)
			local out = mote.json.array()
			for index, prompt in ipairs(found) do
				local detail = {}
				if scope == "all" then detail[1] = prompt.directory:match("[^/]+$") or prompt.directory end
				-- Prompts have no time, only their session has.
				if scope ~= "session" and prompt.used_at then
					detail[#detail + 1] = age(opts.words, prompt.used_at)
				end
				local cut = utf8.len(prompt.text) and utf8.offset(prompt.text, PREVIEW_MAX)
				local row = {
					title = prompt.text:match("%S[^\n]*"),
					detail = table.concat(detail, opts.separator),
					preview = cut and prompt.text:sub(1, cut - 1) or prompt.text,
					text = prompt.text,
				}
				if opts.row then row = opts.row(prompt, scope, row) or row end
				out[index] = row
			end
			return out
		end

		local function open(query)
			local opts, tabs, first = options(), {}, 1
			local words = opts.words
			local folder = mote.session.directory()
			-- Asked once, by whichever tab is looked at.
			local under
			local function top()
				under = under or repository() or folder
				return under
			end
			for index, scope in ipairs(opts.tabs) do
				if scope == opts.tab then first = index end
				tabs[index] = {
					title = words[scope],
					rows = function()
						local ask = {}
						if scope == "session" then ask.session = true end
						if scope == "repo" then ask.under = top() end
						return rows(opts, scope, mote.history.prompts(ask))
					end,
				}
			end
			mote.ui.pick({
				title = words.title,
				query = query,
				query_prefix = words.query,
				empty = words.empty,
				empty_filtered = words.empty_filtered,
				hint = opts.hint,
				preview_rows = opts.preview_rows,
				style = opts.style,
				tabs = tabs,
				tab = first,
				on_choose = function(row) return { draft = row.text or row.preview } end,
			})
		end

		if own.key then
			mote.register_action("open", function() open() end,
				{ scope = "global", shortcut = own.key, when = { "draft_empty", "queue_empty" } })
		end
		if own.command then
			mote.register_command({
				name = own.command,
				target = "frontend",
				description = "Search what you wrote before.",
				handler = function(ctx) open(ctx.args) end,
			})
		end
		mote.register_export("open", open)
	end,
}
