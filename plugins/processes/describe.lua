-- What a `process` call does, for every look to draw in its own style.

-- action = { running, done, failed }
local VERBS = {
	start = { "Starting", "Started", "Could not start" },
	stop = { "Stopping", "Stopped", "Could not stop" },
	output = { "Reading output of", "Read output of", "Could not read output of" },
	watch = { "Setting watch on", "Watching", "Could not watch" },
	write = { "Writing to", "Wrote to", "Could not write to" },
	list = { "Listing", "Listed", "Could not list" },
}

local function one_line(text) return (tostring(text or ""):gsub("%s+", " "):match("^%s*(.-)%s*$")) end

local function quoted(texts)
	local out = {}
	for index, text in ipairs(type(texts) == "table" and texts or {}) do
		out[index] = ("%q"):format(one_line(text))
	end
	return table.concat(out, ", ")
end

---@param call MoteDescribeCall
---@return MoteToolDescription?
return function(call)
	local args, output = call.args, call.output or ""
	local verbs = VERBS[args.action]
	if not verbs then return nil end
	local verb = call.status == "running" and verbs[1] or call.status == "error" and verbs[3] or verbs[2]
	if args.action == "list" then
		local count = select(2, output:gsub("[^\n]+", ""))
		if call.status ~= "success" then return { verb = verb, subject = "processes" } end
		if output == "No processes." then return { verb = verb, subject = "no processes", body = false } end
		return { verb = verb, subject = count == 1 and "1 process" or count .. " processes" }
	end

	-- The result names the process; the call may only have its ID.
	local named = output:match("Process (.-) %(p%d+%)") or output:match("process (.-) %(p%d+%)")
	local command = one_line(args.command)
	local out = { verb = verb, subject = named or one_line(args.name or args.id) }
	if args.action == "start" then
		if out.subject == "" then out.subject = command:match("^%S+") or "" end
		if command ~= out.subject then out.detail = command end
	elseif args.action == "watch" then
		out.detail = quoted(args.watch)
	elseif args.action == "write" then
		out.detail = args.text and ("%q"):format(one_line(args.text)) or "end of input"
	elseif args.action == "output" and args.containing then
		out.detail = "containing " .. quoted({ args.containing })
	end
	-- The row already says what the first line of a good result does.
	if call.status == "success" then
		if args.action == "start" and output:find("): succeeded", 1, true) then out.verb = "Ran" end
		out.body = output:match("\nOutput:\n(.*)$") or false
	end
	return out
end
