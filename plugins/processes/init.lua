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

local SCHEMA = {
	type = "object",
	properties = {
		action = { type = "string", enum = { "start", "list", "output", "watch", "write", "stop" } },
		command = { type = "string", description = "start: the shell command" },
		name = { type = "string", description = "start: a short name, such as web-dev" },
		cwd = { type = "string", description = "start: folder to run in; default the session's" },
		input = { type = "boolean", description = "start: keep standard input open for `write`" },
		id = { type = "string", description = "Which process, for output, watch, write and stop" },
		watch = {
			type = "array",
			items = { type = "string" },
			description = "start, watch: exact texts to wait for. You get a message the first time a line contains one. `watch` replaces the current ones",
		},
		wait_seconds = {
			type = "integer",
			minimum = 0,
			maximum = 600,
			description = "start, output: wait this long for a watched text or the end. Only when you cannot go on without it",
		},
		lines = { type = "integer", minimum = 1, maximum = 500, description = "output: how many of the last lines" },
		containing = { type = "string", description = "output: only lines with this exact text" },
		text = { type = "string", description = "write: what to send; end it with a line break for Enter" },
		close = { type = "boolean", description = "write: close standard input afterwards" },
	},
	required = { "action" },
	additionalProperties = false,
}

local ABOUT = "Run commands beside the conversation, such as servers, watchers and long builds or tests. "
	.. "`start` returns at once. You get a message when the process ends or prints a text in `watch`, so end your turn or "
	.. "go on with other work instead of asking for `output` again and again. Processes stop when Mote reloads or exits."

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
		local function tell(item, event, text, display)
			local wake = event.kind ~= "stopped"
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
			local found, texts, printed = {}, {}, {}
			for _, line in ipairs(lines) do
				local text = visible(line.text)
				for index = #item.watch, 1, -1 do
					if text:find(item.watch[index], 1, true) then
						found[#found + 1] = ("%q: %s"):format(item.watch[index], text:sub(1, 500))
						texts[#texts + 1] = ("%q"):format(item.watch[index])
						if printed[#printed] ~= text then printed[#printed + 1] = text end
						table.remove(item.watch, index)
					end
				end
			end
			if #found == 0 then return end
			local text = table.concat(found, "\n")
			-- A call that is waiting reports this itself.
			if item.waiting then
				item.matched = text
				return
			end
			tell(item, { kind = "matched", text = text }, ("Process %s printed\n%s"):format(label(item), text), {
				title = ("Process %s printed %s"):format(item.name, table.concat(texts, ", ")),
				body = table.concat(printed, "\n"),
			})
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
			})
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

		local function watch_list(texts)
			local out = {}
			for _, text in ipairs(texts or {}) do
				if text == "" then error("a watched text must not be empty", 0) end
				out[#out + 1] = text
			end
			return out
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
			local item = {
				id = "p" .. next_id,
				name = spec.name and trim(spec.name) ~= "" and trim(spec.name) or trim(spec.command):match("^%S+"),
				command = spec.command,
				cwd = spec.cwd,
				started = os.time(),
				watch = watch_list(spec.watch),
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

		local function report(item, matched, wanted, containing)
			local lines = last_lines(item.handle:output(), wanted, containing)
			local out = { ("Process %s: %s, pid %d."):format(label(item), status(item), item.handle.pid) }
			if matched then out[#out + 1] = "It printed " .. matched end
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
				local matched = args.wait_seconds and wait(item, args.wait_seconds * 1000)
				return report(item, matched, args.lines or opts.output_lines, args.containing)
			end,
			watch = function(args)
				local item = find(args.id)
				if item.exit then error(("process %s has ended"):format(label(item)), 0) end
				item.watch = watch_list(args.watch)
				return ("Watching process %s for %d texts."):format(label(item), #item.watch)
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
				return run(args)
			end,
		})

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
