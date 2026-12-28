-- The list itself: its items and what a call may change about them.

-- An item is { id, title, status }, with a status of "open", "active" or
-- "done". `next` is the number of the next one, so none is ever used twice.
local List = {}

function List.new() return { items = {}, next = 1 } end

function List.count(list)
	local done = 0
	for _, item in ipairs(list.items) do
		if item.status == "done" then done = done + 1 end
	end
	return done, #list.items
end

local function find(list, id)
	for index, item in ipairs(list.items) do
		if item.id == id then return item, index end
	end
	error(("there is no todo %s; call todo without arguments to see them"):format(tostring(id)), 0)
end

local function titles_of(added)
	local out = {}
	for _, title in ipairs(added or {}) do
		title = type(title) == "string" and title:gsub("%s+", " "):match("^ ?(.-) ?$") or ""
		if title == "" then error("a todo needs a title", 0) end
		out[#out + 1] = title
	end
	return out
end

-- The list after `change`, and the ids that changed. `list` stays as it is, so
-- a call with one wrong id changes nothing.
function List.changed(list, change)
	local out, touched = { items = {}, next = list.next }, {}
	for index, item in ipairs(list.items) do
		out.items[index] = { id = item.id, title = item.title, status = item.status }
	end
	for _, id in ipairs(change.done or {}) do
		find(out, id).status, touched[id] = "done", true
	end
	for _, id in ipairs(change.remove or {}) do
		local _, index = find(out, id)
		table.remove(out.items, index)
	end
	local titles = titles_of(change.add)
	if #titles > 0 then
		local place = #out.items + 1
		if change.before then
			_, place = find(out, change.before)
		else
			-- What is finished belongs to earlier work, unless it starts again.
			local done, total = List.count(out)
			local again = false
			for _, id in ipairs(change.start or {}) do
				again = again or id < list.next
			end
			if done == total and not again then
				out.items, place = {}, 1
			end
		end
		for offset, title in ipairs(titles) do
			local item = { id = out.next, title = title, status = "open" }
			table.insert(out.items, place + offset - 1, item)
			out.next, touched[item.id] = out.next + 1, true
		end
	elseif change.before then
		error("`before` needs `add`", 0)
	end
	-- Last, so that a call can start what it adds.
	if change.start then
		local active = {}
		for _, id in ipairs(change.start) do
			active[find(out, id)] = true
		end
		for _, item in ipairs(out.items) do
			if active[item] then
				item.status, touched[item.id] = "active", true
			elseif item.status == "active" then
				item.status = "open"
			end
		end
	end
	return out, touched
end

local NAMES = { open = "open", active = "now", done = "done" }

-- What the model reads: what is left, and what `touched` names.
function List.text(list, touched)
	local done, total = List.count(list)
	if total == 0 then return "No todos." end
	local lines = { ("%d of %d done"):format(done, total) }
	for _, item in ipairs(list.items) do
		if not touched or item.status ~= "done" or touched[item.id] then
			lines[#lines + 1] = ("%d  %-4s  %s"):format(item.id, NAMES[item.status], item.title)
		end
	end
	return table.concat(lines, "\n")
end

return List
