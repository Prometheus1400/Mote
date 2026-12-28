-- What a `todo` call does, for every look to draw in its own style.

local function named(ids, titles)
	if #ids == 1 then return titles[ids[1]] or "todo " .. tostring(ids[1]) end
	return #ids .. " todos"
end

local function list_of(value) return type(value) == "table" and value or {} end

---@param call MoteDescribeCall
---@return MoteToolDescription?
return function(call)
	local args, output = call.args, call.output or ""
	local add, start, done, remove = list_of(args.add), list_of(args.start), list_of(args.done), list_of(args.remove)
	local changes = #add + #done + #remove > 0 or args.start ~= nil
	if call.status ~= "success" then
		local running = call.status == "running"
		if not changes then return { verb = running and "Reading" or "Could not read", subject = "todos" } end
		return { verb = running and "Updating" or "Could not update", subject = "todos" }
	end

	-- The call has only numbers. The result has the titles.
	local titles = {}
	for id, title in output:gmatch("\n(%d+)  %l+%s+([^\n]+)") do
		titles[tonumber(id)] = title
	end
	local progress = output:match("^%d+ of %d+ done")
	if not changes then
		if not progress then return { verb = "Read", subject = "no todos", body = false } end
		return { verb = "Read", subject = "todos", detail = progress, body = output:match("\n(.*)$") }
	end

	-- The most important change names the row, and what is next follows it.
	local out = { body = false }
	local now = #start > 0 and "now " .. named(start, titles) or nil
	if #done > 0 then
		out.verb, out.subject, out.detail = "Finished", named(done, titles), now or progress
	elseif #add > 0 then
		out.verb, out.detail = "Added", now
		out.subject = #add == 1 and tostring(add[1]) or #add .. " todos"
		if #add > 1 then out.body = table.concat(add, "\n") end
	elseif #start > 0 then
		out.verb, out.subject, out.detail = "Started", named(start, titles), progress
	elseif #remove > 0 then
		out.verb, out.subject, out.detail = "Removed", #remove == 1 and "1 todo" or #remove .. " todos", progress
	else
		out.verb, out.subject, out.detail = "Paused", "todos", progress
	end
	return out
end
