-- What an `agent` call does, for every look to draw in its own style.

local text = require("./text.lua")

-- action = { running, done, failed }
local VERBS = {
	start = { "Starting", "Started", "Could not start" },
	message = { "Telling", "Told", "Could not tell" },
	output = { "Reading output of", "Read output of", "Could not read output of" },
	stop = { "Stopping", "Stopped", "Could not stop" },
	list = { "Listing", "Listed", "Could not list" },
}

---@param call MoteDescribeCall
---@return MoteToolDescription?
return function(call)
	local args, output = call.args, call.output or ""
	local verbs = VERBS[args.action]
	if not verbs then return nil end
	local verb = call.status == "running" and verbs[1] or call.status == "error" and verbs[3] or verbs[2]
	if args.action == "list" then
		if call.status ~= "success" then return { verb = verb, subject = "agents" } end
		if output == "No agents." then return { verb = verb, subject = "no agents", body = false } end
		local count = select(2, output:gsub("[^\n]+", ""))
		return { verb = verb, subject = count == 1 and "1 agent" or count .. " agents" }
	end

	-- The result names the agent; the call may only have the run's ID.
	local named = output:match("[Aa]gent (%S+) %(a%d+%)")
	local out = { verb = verb, subject = named or args.action == "start" and (args.agent or "general") or args.id }
	if args.action == "start" then
		-- The result says which model it was. Before that, the call may.
		local model = output:match("^Agent [^\n]- on (%S+): ") or text.model(args.model, args.effort)
		out.detail = (model and model .. " · " or "") .. text.short(args.title or args.task, 60)
	elseif args.action == "message" then
		out.detail = text.short(args.text, 60)
	end

	-- A call that waited has the answer below its first line.
	local how, answer = output:match("^Agent %S+ %(a%d+%) (%l+) after [^\n]*\n\n(.*)$")
	if how then
		out.verb, out.body = "Asked", answer
	elseif call.status == "success" then
		out.body = args.action == "output" and (output:match("\nAnswer:\n(.*)$") or output:match("\nLatest:\n(.*)$"))
			or false
	end
	if call.status == "running" and args.wait and args.action == "start" then out.verb = "Asking" end
	return out
end
