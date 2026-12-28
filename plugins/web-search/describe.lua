-- What a `web_search` call does, for every look to draw in its own style.

---@param call MoteDescribeCall
---@return MoteToolDescription?
return function(call)
	local query = call.args.query
	if type(query) ~= "string" then return nil end
	query = query:gsub("%s+", " ")
	local pages = type(call.args.urls) == "table" and #call.args.urls or 0
	if pages > 0 then query = query .. " + " .. (pages == 1 and "1 page" or pages .. " pages") end
	if call.status == "running" then return { verb = "Searching the web for", subject = query } end
	if call.status ~= "success" then return { verb = "Could not search the web for", subject = query } end
	-- The result ends with a numbered list of the pages.
	local list, count = (call.output or ""):match("\nSources:\n(.*)$"), 0
	for _ in ("\n" .. (list or "")):gmatch("\n%d+%. ") do
		count = count + 1
	end
	return {
		verb = "Searched the web for",
		subject = query,
		body = false,
		detail = count > 0 and (count == 1 and "1 source" or count .. " sources") or nil,
	}
end
