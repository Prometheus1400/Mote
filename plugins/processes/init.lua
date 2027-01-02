-- mote.processes: commands that keep running beside the conversation. The
-- agent starts one and is told when it ends or prints a text it waits for.
-- Built on mote.process and mote.agent. See README.md for the options and
-- types.lua for the types.

local restyle = require("bundled.look")

local DEFAULTS = {
	max_running = 8,
	keep_finished = 10,
	grace_ms = 1000,
	tail_lines = 10,
	output_lines = 40,
	block_background = true,
	notify = nil,
	command = "ps",
	line = {
		words = { one = "%d process", many = "%d processes" },
		separator = " · ",
		tokens = { count = "text.secondary", separator = "text.muted", hint = "text.muted" },
	},
	picker = { title = "Processes", empty = "no processes", stop = "Stop", back = "Back" },
	dock = {
		singular = "process",
		plural = "processes",
		icon = nil,
		tokens = {
			running = "accent",
			stopping = "warning",
			succeeded = "success",
			failed = "error",
			stopped = "text.muted",
		},
		row = nil,
	},
}

local function trim(text) return (text:gsub("^%s+", ""):gsub("%s+$", "")) end

local function duration(seconds)
	if seconds < 60 then return seconds .. "s" end
	if seconds < 3600 then return string.format("%dm %02ds", seconds // 60, seconds % 60) end
	return string.format("%dh %02dm", seconds // 3600, seconds % 3600 // 60)
end

-- What a terminal would show: no colours, and only what follows the last
-- carriage return, which is how progress bars redraw themselves.
local function visible(line)
	line = mote.ui.strip_ansi(line):gsub("\r+$", "")
	return line:match("([^\r]*)$")
end

-- The last `count` lines, without the newest `skip`, and how many there are.
-- Only the ones returned are cleaned, as this is called on every redraw.
local function window(text, count, skip)
	local starts, at = {}, 1
	while at <= #text do
		starts[#starts + 1] = at
		at = (text:find("\n", at, true) or #text) + 1
	end
	local last = math.max(0, #starts - skip)
	local out = {}
	for index = math.max(1, last - count + 1), last do
		out[#out + 1] = visible(text:sub(starts[index], (starts[index + 1] or #text + 2) - 2):gsub("\n$", ""))
	end
	return out, #starts
end

local function last_lines(text, wanted, containing)
	local lines = {}
	for line in (text:gsub("\n$", "") .. "\n"):gmatch("(.-)\n") do
		line = visible(line)
		if not containing or line:find(containing, 1, true) then lines[#lines + 1] = line end
	end
	if #lines == 1 and lines[1] == "" then return {} end
	local out = {}
	for index = math.max(1, #lines - wanted + 1), #lines do
		out[#out + 1] = lines[index]
	end
	return out
end

-- Does this shell command leave something running behind it? Heredocs, quoted
-- text and comments are ignored, and so is a job the command itself waits for.
local function leaves_background(command)
	local bare = command
		:gsub("<<%-?%s*(['\"]?)([%w_]+)%1.-\n%s*%2%f[%W]", " ")
		:gsub("\\.", "")
		:gsub("'[^']*'", "")
		:gsub('"[^"]*"', "")
		:gsub("(%s)#[^\n]*", "%1")
	bare = " " .. bare:gsub("&&", " ; "):gsub("[<>]&", ""):gsub("&>", ""):gsub("|&", "|") .. " "
	for _, word in ipairs({ "nohup", "setsid", "disown" }) do
		if bare:find("[%s;|(]" .. word .. "[%s;|)]") then return true end
	end
	return bare:find("&", 1, true) ~= nil and not bare:find("[%s;]wait[%s;]")
end

local MAX_WATCHES = 32
local function attention(description)
	return { type = "string", enum = { "turn", "context", "ignore" }, description = description }
end
local WATCH_FIELDS = {
	pattern = {
		type = "string",
		minLength = 1,
		maxLength = 512,
		description = "Text to find on one output line; use a stable substring",
	},
	mode = { type = "string", enum = { "literal", "regex" }, description = "Defaults to literal" },
	stream = { type = "string", enum = { "both", "stdout", "stderr" }, description = "Defaults to both" },
	["repeat"] = { type = "boolean", description = "Keep matching after the first hit; defaults to false" },
	on = attention(
		"Match notification: turn wakes the agent, context queues a message without waking it, ignore suppresses it; defaults to turn"
	),
}

local function watch_items(fields, required, description)
	return {
		type = "array",
		description = description,
		maxItems = MAX_WATCHES,
		items = { type = "object", properties = fields, required = required, additionalProperties = false },
	}
end

local SCHEMA = {
	type = "object",
	properties = {
		action = { type = "string", enum = { "start", "list", "output", "update", "write", "stop" } },
		command = { type = "string", description = "start: the shell command" },
		name = { type = "string", description = "start: a short name, such as web-dev" },
		cwd = { type = "string", description = "start: folder to run in; default the session's" },
		input = { type = "boolean", description = "start: keep standard input open for `write`" },
		id = { type = "string", description = "Which process, for output, update, write and stop" },
		notify = {
			type = "object",
			description = "start: turn wakes the agent, context queues a message without waking it, ignore suppresses it",
			properties = {
				log_matches = watch_items(
					WATCH_FIELDS,
					{ "pattern" },
					'start: new output lines to notify on; set before the line can print. Example: { "pattern": "Listening on", "stream": "stdout" }'
				),
				exit = attention(
					"Exit notification: turn wakes the agent, context queues a message without waking it, ignore suppresses it; defaults to turn"
				),
			},
			additionalProperties = false,
		},
		watches = {
			type = "object",
			description = "update: change watches on a running process. Remove by exact pattern or clear all",
			properties = {
				mode = { type = "string", enum = { "append", "replace", "remove", "clear" } },
				items = watch_items(WATCH_FIELDS, { "pattern" }),
			},
			required = { "mode" },
			additionalProperties = false,
		},
		wait_seconds = {
			type = "integer",
			minimum = 0,
			maximum = 600,
			description = "start only: override the brief startup grace period; prefer notifications",
		},
		lines = { type = "integer", minimum = 1, maximum = 500, description = "output: how many of the last lines" },
		containing = { type = "string", description = "output: only lines with this exact text" },
		text = { type = "string", description = "write: what to send; end it with a line break for Enter" },
		close = { type = "boolean", description = "write: close standard input afterwards" },
	},
	required = { "action" },
	additionalProperties = false,
}

local ABOUT = "Start, list, stop, inspect output, write to stdin, and update watches for slow or long-running commands "
	.. "such as servers, watchers, builds and tests. Processes stop when Mote reloads or exits."

local PROCESS_GUIDANCE = [[
Choose `shell` for quick commands whose result you need now. If a command is likely to take more than about 30 seconds, use `process` start even if it exits on its own, such as a full test suite, clean build or CI check. Give it a short, specific name.
For a slow one-shot command, the exit notification is usually enough. After start, do not sleep, poll or hold the turn: continue other work or end the turn, and a notification brings you back.
For servers, watchers or an earlier signal, set `notify.log_matches` in start before the line can print. Prefer a stable literal substring and name the stream to cut noise; use regex only when needed. Watches see new output only. Use repeat for recurring errors or progress and on `context` for queued messages that need no immediate reaction. Fix noisy watches with update instead of restarting.
`output` reads a snapshot of output already logged; use containing to search it.]]

local function pattern_of(spec)
	if type(spec.pattern) ~= "string" or #spec.pattern == 0 or #spec.pattern > 512 then
		error("a watch needs a pattern of 1 to 512 bytes", 0)
	end
	return spec.pattern
end

local function update_watches(current, mode, specs)
	local out = {}
	if mode == "clear" then
		if #specs > 0 then error("clearing watches takes no items", 0) end
		return out
	end
	if mode == "remove" then
		if #specs == 0 then error("removing watches needs at least one pattern", 0) end
		local remove = {}
		for _, spec in ipairs(specs) do
			local pattern = pattern_of(spec)
			if spec.mode or spec.stream or spec["repeat"] ~= nil or spec.on then
				error("removing watches takes only patterns", 0)
			end
			remove[pattern] = true
		end
		for _, watch in ipairs(current) do
			if not remove[watch.pattern] then out[#out + 1] = watch end
		end
		return out
	end
	if mode == "append" then out = { table.unpack(current) } end
	if #out + #specs > MAX_WATCHES then error("a process can have at most " .. MAX_WATCHES .. " watches", 0) end
	for _, spec in ipairs(specs) do
		local pattern = pattern_of(spec)
		local match = spec.mode == "regex" and mote.regex.compile(pattern)
			or function(text) return text:find(pattern, 1, true) ~= nil end
		out[#out + 1] = {
			pattern = pattern,
			mode = spec.mode or "literal",
			match = match,
			stream = spec.stream or "both",
			repeat_matches = spec["repeat"],
			on = spec.on or "turn",
		}
	end
	return out
end

return {
	setup = function(given)
		local opts = restyle.merge(DEFAULTS, given)
		local items, next_id = {}, 1

		local function find(id)
			for _, item in ipairs(items) do
				if item.id == id or item.name == id then return item end
			end
			error(("there is no process %s; use the list action"):format(tostring(id)), 0)
		end

		local function status(item)
			local exit = item.exit
			if not exit then return item.stopping and "stopping" or "running" end
			if exit.stopped then return "stopped" end
			if exit.signal then return "ended by signal " .. exit.signal end
			if exit.code == 0 then return "succeeded" end
			return "failed with exit code " .. tostring(exit.code)
		end

		-- A process as other plugins, `notify` and `dock.row` see it.
		local function describe(item)
			return {
				id = item.id,
				name = item.name,
				command = item.command,
				cwd = item.cwd,
				pid = item.handle.pid,
				running = item.exit == nil,
				status = status(item),
				exit = item.exit,
				seconds = (item.ended or os.time()) - item.started,
			}
		end

		local function changed(item, what)
			mote.emit("processes.changed", { what = what, process = describe(item) })
			mote.emit("dock.changed", { owner = "mote.processes" })
			mote.emit("line.changed", {})
		end

		-- Tell the agent, unless `opts.notify` says otherwise.
		local function tell(item, event, text, display, attention)
			if attention == "ignore" then return end
			local wake = attention == "turn" or (attention == nil and event.kind ~= "stopped")
			if opts.notify then
				local answer = opts.notify(describe(item), event)
				if answer == false then return end
				if answer == "quiet" then wake = false end
				if type(answer) == "table" then
					if answer.text then
						text, display = answer.text, nil
					end
					if answer.wake ~= nil then wake = answer.wake end
				end
			end
			mote.agent.send(text, { wake = wake, display = display })
		end

		local function label(item) return ("%s (%s)"):format(item.name, item.id) end

		local function tail(item, wanted)
			local lines = last_lines(item.handle:output(), wanted)
			if #lines == 0 then return "It printed nothing." end
			return "Last output:\n" .. table.concat(lines, "\n")
		end

		local function on_lines(item, lines)
			if #item.watches == 0 then return end
			local groups = {}
			for _, line in ipairs(lines) do
				local text = visible(line.text)
				local next_index = 1
				for _, watch in ipairs(item.watches) do
					local hit = (watch.stream == "both" or watch.stream == line.stream) and watch.match(text)
					if hit and watch.on ~= "ignore" then
						local group = groups[watch.on] or { hits = {}, patterns = {}, lines = {}, skipped = 0 }
						groups[watch.on] = group
						if #group.hits < 10 then
							local pattern = ("%q"):format(watch.pattern)
							local preview = #text > 500 and text:sub(1, utf8.offset(text, 0, 501) - 1) or text
							group.hits[#group.hits + 1] = pattern .. ": " .. preview
							if not group.patterns[pattern] then
								group.patterns[pattern] = true
								group.patterns[#group.patterns + 1] = pattern
							end
							if group.lines[#group.lines] ~= preview then group.lines[#group.lines + 1] = preview end
						else
							group.skipped = group.skipped + 1
						end
					end
					if not hit or watch.repeat_matches then
						item.watches[next_index] = watch
						next_index = next_index + 1
					end
				end
				for index = #item.watches, next_index, -1 do
					item.watches[index] = nil
				end
			end
			for _, attention in ipairs({ "context", "turn" }) do
				local group = groups[attention]
				if group then
					if group.skipped > 0 then
						local more = ("%d more matches in this batch"):format(group.skipped)
						group.hits[#group.hits + 1] = more
						group.lines[#group.lines + 1] = more
					end
					local text = table.concat(group.hits, "\n")
					if item.waiting and attention == "turn" and not item.matched then
						item.matched = text
					else
						tell(
							item,
							{ kind = "matched", text = text },
							("Process %s printed\n%s"):format(label(item), text),
							{
								title = ("Process %s printed %s"):format(item.name, table.concat(group.patterns, ", ")),
								body = table.concat(group.lines, "\n"),
							},
							attention
						)
					end
				end
			end
		end

		local function finish(item, exit)
			if item.exit then return end
			item.exit, item.ended = exit, os.time()
			local finished = 0
			for index = #items, 1, -1 do
				if items[index].exit then
					finished = finished + 1
					if finished > opts.keep_finished then table.remove(items, index) end
				end
			end
			changed(item, "ended")
		end

		local function tell_end(item)
			local exit = item.exit
			local kind = item.stopped_by and "stopped" or exit.code == 0 and "succeeded" or "failed"
			local text = kind == "stopped" and ("The user stopped process %s."):format(label(item))
				or ("Process %s %s after %s.\n%s"):format(
					label(item),
					status(item),
					duration(item.ended - item.started),
					tail(item, opts.tail_lines)
				)
			local ended = exit.code and exit.code ~= 0 and "exited with code " .. exit.code or status(item)
			tell(item, { kind = kind, exit = exit }, text, {
				title = kind == "stopped" and ("Process %s stopped"):format(item.name)
					or ("Process %s %s after %s"):format(item.name, ended, duration(item.ended - item.started)),
				status = ({ succeeded = "success", failed = "failed" })[kind],
				body = kind == "stopped" and ""
					or table.concat(last_lines(item.handle:output(), opts.tail_lines), "\n"),
				tail = true,
			}, kind == "failed" and item.exit_attention == "ignore" and "context" or item.exit_attention)
		end

		local function on_exit(item, exit)
			finish(item, exit)
			-- A call that is waiting reports this itself.
			item.unheard = item.waiting
			if item.waiting or item.told or item.stopped_by == "agent" then return end
			tell_end(item)
		end

		-- Stopping a turn stops the call that waits, and not the process.
		mote.on("turn_ended", function(turn)
			if turn.status == "completed" then return end
			for _, item in ipairs({ table.unpack(items) }) do
				if item.waiting then
					item.waiting = false
					if item.unheard then tell_end(item) end
				end
			end
		end)

		-- Wait for a watched text or the end. What happens meanwhile is
		-- reported by the caller and not in a message.
		local function wait(item, ms)
			item.waiting = true
			local waited = 0
			while waited < ms and not item.exit and not item.matched do
				local step = math.min(100, ms - waited)
				local exit = item.handle:wait(step)
				if exit then finish(item, exit) end
				waited = waited + step
			end
			item.waiting = false
			if item.exit then item.told = true end
			local matched = item.matched
			item.matched = nil
			return matched
		end

		local function start(spec)
			if type(spec) ~= "table" or type(spec.command) ~= "string" or trim(spec.command) == "" then
				error("start needs a command", 0)
			end
			local running = 0
			for _, item in ipairs(items) do
				if not item.exit then running = running + 1 end
			end
			if running >= opts.max_running then
				error(("%d processes are running, which is the limit; stop one first"):format(running), 0)
			end
			local notify = spec.notify or {}
			local item = {
				id = "p" .. next_id,
				name = spec.name and trim(spec.name) ~= "" and trim(spec.name) or trim(spec.command):match("^%S+"),
				command = spec.command,
				cwd = spec.cwd,
				started = os.time(),
				watches = update_watches({}, "replace", notify.log_matches or {}),
				exit_attention = notify.exit,
			}
			item.handle = mote.process.spawn({
				command = spec.command,
				cwd = spec.cwd,
				env = spec.env,
				input = spec.input,
				on_lines = function(lines) on_lines(item, lines) end,
				on_exit = function(exit) on_exit(item, exit) end,
			})
			next_id = next_id + 1
			items[#items + 1] = item
			changed(item, "started")
			return item
		end

		local function stop(item, who)
			if item.exit then return end
			item.stopping, item.stopped_by = true, who
			changed(item, "stopping")
			finish(item, item.handle:stop())
		end

		local function list()
			local out = mote.json.array()
			for index, item in ipairs(items) do
				out[index] = describe(item)
			end
			return out
		end

		local function table_text()
			if #items == 0 then return "No processes." end
			local lines = {}
			for _, item in ipairs(items) do
				local about = describe(item)
				lines[#lines + 1] = ("%s  %s  %s, %s  %s"):format(
					about.id,
					about.name,
					about.status,
					duration(about.seconds),
					about.command:gsub("%s+", " ")
				)
			end
			return table.concat(lines, "\n")
		end

		local function report(item, matched, wanted, containing, snapshot)
			local lines = last_lines(item.handle:output(), wanted, containing)
			local out = { ("Process %s: %s, pid %d."):format(label(item), status(item), item.handle.pid) }
			if matched then out[#out + 1] = "It printed " .. matched end
			if snapshot and not item.exit then
				out[#out + 1] = "Process is still running. Use watches instead of polling."
			end
			if #lines > 0 then
				out[#out + 1] = "Output:\n" .. table.concat(lines, "\n")
			else
				out[#out + 1] = containing and "No line contains that text." or "No output yet."
			end
			return table.concat(out, "\n")
		end

		local actions = {
			list = function() return table_text() end,
			start = function(args)
				local item = start(args)
				local matched = wait(item, args.wait_seconds and args.wait_seconds * 1000 or opts.grace_ms)
				local text = report(item, matched, opts.tail_lines)
				-- So that the agent, and Code Mode, see a broken start as one.
				if item.exit and item.exit.code ~= 0 then error(text, 0) end
				return text
			end,
			output = function(args)
				local item = find(args.id)
				return report(item, nil, args.lines or opts.output_lines, args.containing, true)
			end,
			update = function(args)
				local item = find(args.id)
				if item.exit then error(("process %s has ended"):format(label(item)), 0) end
				local update = args.watches
				if not update then error("update needs watches", 0) end
				item.watches = update_watches(item.watches, update.mode, update.items or {})
				local summary = { ("Process %s: %d active watches."):format(label(item), #item.watches) }
				for _, watch in ipairs(item.watches) do
					summary[#summary + 1] = ("%q · %s · %s · %s · %s"):format(
						watch.pattern,
						watch.mode,
						watch.stream,
						watch.repeat_matches and "repeat" or "once",
						watch.on
					)
				end
				return table.concat(summary, "\n")
			end,
			write = function(args)
				local item = find(args.id)
				if not args.text and not args.close then error("write needs text, close or both", 0) end
				if args.text then item.handle:write(args.text) end
				if args.close then item.handle:close_input() end
				return ("Sent to process %s."):format(label(item))
			end,
			stop = function(args)
				local item = find(args.id)
				stop(item, "agent")
				return ("Process %s: %s."):format(label(item), status(item))
			end,
		}

		mote.tools.register({
			name = "process",
			description = ABOUT,
			display = { label = "process", describe = require("./describe.lua") },
			schema = SCHEMA,
			handler = function(call)
				local args = call.args or {}
				local run = actions[args.action]
				if not run then error("no such action", 0) end
				if args.wait_seconds ~= nil and args.action ~= "start" then
					error("wait_seconds is only for start", 0)
				end
				return run(args)
			end,
		})

		mote.prompt.register_contributor(
			function() return PROCESS_GUIDANCE end,
			{ section = "Processes", tool = "process" }
		)

		if opts.block_background then
			mote.tools.register_check("shell", function(ctx)
				local command = ctx.tool.args and ctx.tool.args.command
				if type(command) ~= "string" or not leaves_background(command) then return end
				-- It may be hidden here, as it is from the agents of mote.subagents.
				local instead = mote.tools.offered("process")
						and "Use the process tool's start action, without &, nohup, setsid or disown."
					or "Run it in the foreground, without &, nohup, setsid or disown, or `wait` for it in the same command."
				return {
					rejected = true,
					content = "This leaves a command running in the background, where nobody sees its output or its end. "
						.. instead,
				}
			end)
		end

		-- The options now: a look can offer some, and the user's win.
		local function options() return restyle.options(mote, "mote.processes", DEFAULTS, given) end

		if opts.command then
			local list_them

			local function act(item)
				local words = options().picker
				mote.ui.pick({
					title = label(item),
					preview_rows = 0,
					rows = { { title = words.stop, value = "stop" }, { title = words.back, value = "back" } },
					on_choose = function(row)
						if row.value == "stop" then
							stop(item, "user")
						else
							list_them()
						end
					end,
				})
			end

			function list_them()
				local words, rows = options().picker, {}
				for _, item in ipairs(items) do
					rows[#rows + 1] = {
						title = label(item),
						detail = ("%s %s · %s"):format(
							status(item),
							duration((item.ended or os.time()) - item.started),
							(item.command:gsub("%s+", " "))
						),
						preview = table.concat(last_lines(item.handle:output(), 8), "\n"),
						value = item.id,
					}
				end
				mote.ui.pick({
					title = words.title,
					empty = words.empty,
					rows = rows,
					on_choose = function(row)
						-- It may have ended, or be gone, since the list was drawn.
						for _, item in ipairs(items) do
							if item.id == row.value and not item.exit then act(item) end
						end
					end,
				})
			end

			mote.commands.register(opts.command, function() list_them() end, {
				description = "List the background processes, and stop one",
				target = "frontend",
			})
		end

		-- For whichever plugin draws the footer, such as mote.line. Only where
		-- nothing shows the rows below.
		mote.extensions.export("line_items", function()
			if #mote.extensions.providers("shows_dock_rows") > 0 then return {} end
			local running = 0
			for _, item in ipairs(items) do
				if not item.exit then running = running + 1 end
			end
			local look = running > 0 and options().line
			if not look then return {} end
			-- A table of the user's over a look's `false` has no defaults under it.
			look = restyle.merge(DEFAULTS.line, look)
			local words, tokens = look.words, look.tokens
			local spans =
				{ { text = (running == 1 and words.one or words.many):format(running), token = tokens.count } }
			if opts.command then
				spans[2] = { text = look.separator, token = tokens.separator }
				spans[3] = { text = "/" .. opts.command, token = tokens.hint }
			end
			return { { id = "running", spans = spans } }
		end)

		mote.extensions.export("list", list)
		mote.extensions.export("get", function(id) return describe(find(id)) end)
		mote.extensions.export(
			"output",
			function(id, lines) return last_lines(find(id).handle:output(), lines or opts.output_lines) end
		)
		mote.extensions.export("start", function(spec) return describe(start(spec)) end)
		mote.extensions.export("stop", function(id) stop(find(id), "user") end)
		mote.extensions.export("write", function(id, text) find(id).handle:write(text) end)

		-- Rows for whichever plugin collects them, such as mote.dock.
		mote.extensions.export("dock_rows", function()
			local rows = {}
			-- With what the look that is on now wants.
			local dock = restyle.options(mote, "mote.processes", DEFAULTS, given).dock
			for _, item in ipairs(items) do
				if not item.exit then
					local about = describe(item)
					local row = {
						id = item.id,
						singular = dock.singular,
						plural = dock.plural,
						icon = dock.icon,
						state = about.status,
						label = item.name,
						status = about.status .. " " .. duration(about.seconds),
						token = dock.tokens[about.status],
						detail = item.command:gsub("%s+", " "),
						-- Also called after the end, for as long as the user looks at it.
						inspect = function(count, skip)
							local now = describe(item)
							local kind = item.exit and item.exit.stopped and "stopped"
								or item.exit and (item.exit.code == 0 and "succeeded" or "failed")
								or now.status
							local lines, total = window(item.handle:output(), count, skip)
							local fields = {
								{ label = "Runtime", value = duration(now.seconds) },
								{ label = "Command", value = (item.command:gsub("%s+", " ")) },
							}
							if item.cwd then fields[#fields + 1] = { label = "Directory", value = item.cwd } end
							fields[#fields + 1] = { label = "PID", value = tostring(now.pid) }
							return {
								title = item.name,
								status = now.status,
								state = kind,
								token = dock.tokens[kind],
								fields = fields,
								lines = lines,
								total = total,
							}
						end,
						stop = function() stop(item, "user") end,
					}
					if dock.row then row = dock.row(about, row) end
					if row then rows[#rows + 1] = row end
				end
			end
			return rows
		end)
	end,
}
