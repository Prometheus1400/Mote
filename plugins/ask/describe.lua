-- What an `ask` call does, for every look to draw in its own style.

-- Answers of up to this many bytes need no rows of their own.
local SHORT = 60

---@param call MoteDescribeCall
---@return MoteToolDescription?
return function(call)
	local questions = type(call.args.questions) == "table" and call.args.questions or {}
	local first = type(questions[1]) == "table" and questions[1].question
	if type(first) ~= "string" then return nil end
	local subject = #questions == 1 and first:gsub("%s+", " ") or #questions .. " questions"
	if call.status == "running" then return { verb = "Asking", subject = subject } end
	if call.status ~= "success" then return { verb = "Could not ask", subject = subject } end
	local output = call.output or ""
	if output:find("^The user closed") then
		return { verb = "Asked", subject = subject, detail = "no answer", body = false }
	end
	-- Each answer is a line of `name: answer`.
	if #questions == 1 then output = output:gsub("^[^\n:]*: ", "") end
	local answers = output:gsub("\n", ", ")
	return { verb = "Asked", subject = subject, detail = answers, body = #answers > SHORT and output or false }
end
