-- mote.subagents: the agent gives a task to another agent and gets a message
-- with the answer. Each agent is a session of its own in another Mote process
-- (mote.session). See README.md for the options and types.lua for the types.

local restyle = require("bundled.look")
local agent_files = require("./agents.lua")
local child = require("./child.lua")
local models_of = require("./models.lua")
local text = require("./text.lua")
local widget = require("./widget.lua")
local duration, short = text.duration, text.short

local OWNER = "mote.subagents"
local RETRY_MS = 1000
-- What `model` can say for the model of the agent that starts it.
local INHERIT = "inherit"

local DEFAULTS = {
	dirs = { "~/.agents/agents", ".agents/agents" },
	general = { model = nil, effort = nil },
	models = {},
	hide = { "process", "ask", "todo" },
	background = true,
	max_running = 4,
	max_depth = 2,
	max_nested = 2,
	prompt = nil,
	quiet_after = 300,
	launch = nil,
	notify = nil,
	command = "agents",
	picker = { title = "Agents", empty = "no agents", open = "Open", stop = "Stop", back = "Back" },
	widget = {
		max_rows = 4,
		heading = "Agents",
		frames = { "⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏" },
		interval_ms = 100,
		separator = " · ",
		parts = { "name", "model", "title", "tokens", "time", "activity" },
		rail = { row = "│ ", last = "╰ " },
		words = {
			starting = "starting",
			thinking = "thinking",
			open = "open",
			stopping = "stopping",
			more = "+%d more",
		},
		tokens = {
			heading = "accent",
			rail = "text.muted",
			mark = "accent",
			name = "text.secondary",
			model = "text.secondary",
			title = "text.primary",
			facts = "text.muted",
			activity = "text.secondary",
			open = "accent",
			stopping = "warning",
		},
		render = nil,
	},
	dock = {
		singular = "agent",
		plural = "agents",
		icon = nil,
		tokens = { starting = "accent", running = "accent", stopping = "warning" },
		row = nil,
	},
}

-- What an agent is told first, before the text of its file.
local IDENTITY = [[
You are `%s`, a subagent in Mote. The agent that started you, your supervisor, gave you this task and uses your last message to go on with its own work. It sees nothing else that you write.

- Messages: The first message is your task. Later ones are corrections or answers from your supervisor, or from the user, who can open this conversation.
- Scope: Do what the task asks and no more. If it says read-only, change nothing. If it would take something destructive that the task does not ask for, do not do it. Say so in your last message.
- Questions: If you need a decision that you cannot work out yourself, end your turn with one specific question and what you have so far. The answer comes as a new message, and you still know everything. Make small choices that are easy to undo yourself, and mention them.
- Last message: Make it stand on its own. Say what you found or changed, with file paths and line numbers, how you checked it, and what is still open. Commands you leave running stop when you send it.]]
local NESTING = "\n- Other agents: Do the work yourself. Start another agent only if the task asks for it, or splits into large "
	.. "parts that do not depend on each other."

-- Mote takes messages of up to 32 KiB. This leaves room for a first line.
local MAX_ANSWER = 30 * 1024
local KEPT_LOG = 200
local ALL_RECORDS = 1000000000

-- An error without the file and line it came from, or the traceback.
local function reason(err)
	return (tostring(err):match("^[^\n]*"):gsub("^runtime error: ", ""):gsub("^mote%.session: ", ""))
end

local function schema(configured)
	local out = {
		type = "object",
		properties = {
			action = { type = "string", enum = { "start", "message", "output", "list", "stop" } },
			task = {
				type = "string",
				description = "start: all it needs to know. It sees nothing of this conversation",
			},
			title = { type = "string", description = "start: the task in 3 to 6 words, for the user" },
			agent = { type = "string", description = "start: which agent; default general, if there is one" },
			model = {
				type = "string",
				description = "start: which model it uses, one of those you were told. Needed if the agent has none",
			},
			effort = {
				type = "string",
				enum = agent_files.EFFORTS,
				description = "start: how hard it thinks, instead of the usual",
			},
			wait = {
				type = "boolean",
				description = "start, message: return the answer itself. Only when you cannot go on without it",
			},
			id = { type = "string", description = "message, output, stop: which run, such as a1" },
			text = { type = "string", description = "message: what to tell it" },
		},
		required = { "action" },
		additionalProperties = false,
	}
	if #configured > 0 then
		local names = {}
		for index, model in ipairs(configured) do
			names[index] = model.name
		end
		out.properties.model.enum = names
	end
	return out
end

local ABOUT = "Give a task to another agent, which works beside you with its own context. `start` returns at once and you "
	.. "get a message with the answer, so go on with other work or end your turn instead of asking for `output` again and "
	.. "again. `message` corrects an agent that runs, or continues one that has finished, which still knows everything. "
	.. "Agents share your folder: do not let two change the same files."
local ABOUT_NESTED = "Give a task to another agent, which works with its own context. `start` and `message` return its "
	.. "answer. Agents share your folder: do not let two change the same files."

return {
	setup = function(given)
		local opts = restyle.merge(DEFAULTS, given)
		local self = child.run(mote)
		local depth = self and self.depth or 0
		if self then child.setup(mote, self, opts.hide) end
		if depth >= opts.max_depth then return end

		-- An agent ends with its answer, so it has to wait for its own agents.
		local always_wait = self ~= nil
		local limit = self and opts.max_nested or opts.max_running
		local general = opts.general
		if general and general.effort and not agent_files.is_effort(general.effort) then
			error(("mote.subagents: `general.effort` is no effort level: %s"):format(tostring(general.effort)), 0)
		end
		local load_agents = agent_files.loader(mote, general ~= false)
		local models = models_of(mote, opts.models)

		-- Runs of this session, oldest first. The ones from before a restart are
		-- added when someone asks for them.
		local runs, newest = {}, nil

		-- ---------------------------------------------------------------
		-- Agents
		-- ---------------------------------------------------------------

		local loaded = {}
		local function agents()
			local directory = mote.session.directory() or mote.env.cwd()
			if not loaded[directory] then
				loaded[directory] = load_agents(opts.dirs, directory)
				for _, agent in pairs(loaded[directory].by_name) do
					if agent.bundled then
						agent.model, agent.effort = general.model, general.effort
					end
				end
				local problems = loaded[directory].problems
				if #problems > 0 then
					mote.ui.notify(
						"Some agents were not loaded.\n" .. table.concat(problems, "\n"),
						{ level = "warning" }
					)
				end
			end
			return loaded[directory]
		end

		local function color(run)
			local agent = agents().by_name[run.agent]
			return agent and agent.color
		end

		local function visible_names()
			local out, known = {}, agents()
			for _, name in ipairs(known.names) do
				if not known.by_name[name].hidden then out[#out + 1] = name end
			end
			return out
		end

		mote.prompt.register_contributor(function()
			local lines = { "You can start these with the `agent` tool:" }
			for _, name in ipairs(visible_names()) do
				local agent = agents().by_name[name]
				lines[#lines + 1] = ("- %s (%s): %s"):format(
					name,
					agent.model == INHERIT and "your model"
						or text.model(agent.model, agent.effort)
						or "needs a `model`",
					text.one_line(agent.description)
				)
			end
			if #lines == 1 then return nil end
			local names = models.names()
			if names ~= "" then lines[#lines + 1] = "Models an agent can have: " .. names end
			return table.concat(lines, "\n")
		end, { section = "Agents", tool = "agent" })

		-- ---------------------------------------------------------------
		-- Runs
		-- ---------------------------------------------------------------

		local function live(run) return run.status == "starting" or run.status == "running" or run.status == "stopping" end

		local function seconds(run) return run.began and (run.ended or os.time()) - run.began or 0 end

		-- A run as other plugins, `notify` and `dock.row` see it.
		local function describe(run)
			return {
				id = run.id,
				agent = run.agent,
				title = run.title,
				task = run.task,
				status = run.status,
				running = live(run),
				seconds = seconds(run),
				calls = run.calls,
				tokens = run.tokens,
				activity = live(run) and run.log[#run.log] or nil,
				answer = run.answer,
				error = run.error,
				session = run.session,
				model = run.runs.model or run.model,
				effort = run.runs.effort or run.effort,
				connection = run.runs.connection or run.connection,
				cwd = run.cwd,
				pid = run.handle and run.handle.pid,
			}
		end

		local function label(run) return ("%s (%s)"):format(run.agent, run.id) end

		-- Its model and effort, as in `gpt-6-luna/high`. Nil until that is known.
		local function model_of(run) return text.model(run.runs.model or run.model, run.runs.effort or run.effort) end

		local redraw = opts.widget
			and widget(
				mote,
				-- A look can restyle the list or turn it off.
				function()
					local style = restyle.options(mote, "mote.subagents", DEFAULTS, given).widget
					-- A table of the user's over a look's `false` has no defaults under it.
					return style and restyle.merge(DEFAULTS.widget, style)
				end,
				function()
					local out = {}
					for _, run in ipairs(runs) do
						if live(run) then
							local row = describe(run)
							row.color, row.open = color(run), run.session ~= nil and mote.session.shown() == run.session
							out[#out + 1] = row
						end
					end
					return out
				end
			)

		local function changed(run, what)
			if redraw then redraw() end
			mote.emit("subagents.changed", { what = what, run = describe(run) })
			mote.emit("dock.changed", { owner = OWNER })
		end

		-- Tell the parent agent, unless `opts.notify` says otherwise.
		local function tell(run, kind, message, display)
			local wake = kind ~= "stopped" and not run.by_user
			if opts.notify then
				local answer = opts.notify(describe(run), { kind = kind, text = message })
				if answer == false then return end
				if answer == "quiet" then wake = false end
				if type(answer) == "table" then
					if answer.text then
						message, display = answer.text, nil
					end
					if answer.wake ~= nil then wake = answer.wake end
				end
			end
			mote.agent.send(message, { wake = wake, display = display })
		end

		-- How a run ended, for the agent that started it.
		local function outcome(run)
			local model = model_of(run)
			local first = ("Agent %s %s after %s%s: %s"):format(
				label(run),
				run.status,
				duration(seconds(run)),
				model and " on " .. model or "",
				run.title
			)
			if run.by_user then first = "The user wrote to this agent. " .. first end
			if run.status == "stopped" then
				return first .. "\n\n" .. (run.stopped_by == "user" and "The user stopped it." or "It was stopped.")
			end
			local rest = run.error or run.answer
			if not rest or rest == "" then rest = "It gave no answer." end
			local kept = text.cut(rest, MAX_ANSWER)
			if kept ~= rest then kept = ("%s\n[%d more bytes: use the output action]"):format(kept, #rest - #kept) end
			return first .. "\n\n" .. kept
		end

		-- The history keeps what is needed to continue a run after a restart. It
		-- takes nothing from a callback while a turn runs, so this tries again
		-- until it does. Any other failure stays, and is reported once.
		local reported = false
		local function save()
			for _, run in ipairs(runs) do
				if run.unsaved and run.session then
					run.unsaved = false
					local ok, err = pcall(mote.history.record_extension, "run", {
						count = newest,
						[run.id] = {
							agent = run.agent,
							title = run.title,
							task = run.task,
							session = run.session,
							cwd = run.cwd,
							connection = run.connection,
							model = run.model,
							effort = run.effort,
							prompt = run.prompt,
							tools = run.tools,
							hide = run.hide,
						},
					})
					local failure = not ok and mote.errors.of(err)
					local category = failure and failure.category
					if category == "busy" or category == "stale_turn" then
						run.unsaved = true
						mote.timers.after("save", RETRY_MS, save)
						return
					elseif category == "cancelled" then
						run.unsaved = true
						return
					elseif not ok and not reported then
						mote.ui.notify(
							("Agent %s cannot be continued after a restart. It is not saved: %s"):format(
								label(run),
								failure and failure.message or tostring(err)
							),
							{ level = "error" }
						)
					end
					reported = not ok
				end
			end
		end

		local function saved(key)
			local record = mote.history.latest(OWNER, key)
			return record and record.entry.payload[key] or nil
		end

		local function restore_count()
			if newest then return end
			local before = saved("count") or 0
			newest = newest or before
		end

		-- The run called `id`, also one from before a restart.
		local function look_up(id)
			for _, run in ipairs(runs) do
				if run.id == id then return run end
			end
			local run = type(id) == "string" and id:match("^a%d+$") and saved(id)
			if not run then return nil end
			-- Another call may have brought it back meanwhile.
			for _, known in ipairs(runs) do
				if known.id == id then return known end
			end
			run.id, run.status, run.calls, run.log, run.held, run.runs = id, "saved", 0, {}, 0, {}
			local place = 1
			while runs[place] and tonumber(runs[place].id:sub(2)) < tonumber(id:sub(2)) do
				place = place + 1
			end
			table.insert(runs, place, run)
			return run
		end

		local function find(id)
			return look_up(id) or error(("there is no agent run %s; use the list action"):format(tostring(id)), 0)
		end

		local function all()
			restore_count()
			for index = 1, newest do
				look_up("a" .. index)
			end
			return runs
		end

		local function tell_end(run)
			-- The agent knows what it stopped.
			if run.stopped_by == "agent" then return end
			if run.status == "stopped" then
				tell(run, "stopped", ("The user stopped agent %s: %s"):format(label(run), run.title), {
					title = ("Agent %s stopped: %s"):format(run.agent, run.title),
				})
			else
				tell(run, run.status, outcome(run), {
					title = ("Agent %s %s after %s: %s"):format(
						run.agent,
						run.status,
						duration(seconds(run)),
						run.title
					),
					status = run.status == "failed" and "failed" or "success",
				})
			end
		end

		local function conclude(run, rest)
			if not live(run) then return end
			run.ended, run.answer, run.error = os.time(), rest.text, rest.error
			run.turn = rest.turn or run.turn
			if run.stopped_by then
				run.status, run.error = "stopped", nil
			else
				run.status = ({ completed = "finished", interrupted = "stopped" })[rest.state] or "failed"
			end
			run.handle:finish()
			changed(run, "ended")
			save()
			-- A call that holds the run returns this itself.
			if run.held == 0 then tell_end(run) end
		end

		-- Wait until a run has ended. Returns false if that takes longer than `ms`.
		local function settle(run, ms)
			local rest = run.handle:wait(ms)
			if rest then conclude(run, rest) end
			return rest ~= nil
		end

		-- Every sign of life starts the wait again.
		local function watch_silence(run)
			if opts.quiet_after <= 0 or not live(run) then return end
			pcall(mote.timers.after, "quiet-" .. run.id, opts.quiet_after * 1000, function()
				if not live(run) or run.held > 0 then return end
				tell(
					run,
					"quiet",
					("Agent %s has shown no progress for %s: %s\nLast: %s"):format(
						label(run),
						duration(opts.quiet_after),
						run.title,
						run.log[#run.log] or "nothing yet"
					)
				)
			end)
		end

		local function log(run, line)
			run.log[#run.log + 1] = line
			if #run.log > KEPT_LOG then table.remove(run.log, 1) end
		end

		local function on_event(run, event)
			watch_silence(run)
			local kind = event.type
			-- Events come a little late, so one of a turn that is over says nothing.
			if kind == "accepted" and event.turn > run.turn and not live(run) then
				-- The user opened its conversation and wrote there.
				run.status, run.stopped_by, run.answer, run.error, run.ended = "running", nil, nil, nil, nil
				run.began, run.by_user = os.time(), true
				changed(run, "running")
			end
			if kind == "accepted" and event.record.entry.kind == "assistant" then
				local reply = event.record.entry.reply
				local usage = reply.usage
				if reply.effort and reply.effort.effective then run.runs.effort = reply.effort.effective end
				if usage then
					run.tokens = usage.total_tokens or (usage.input_tokens or 0) + (usage.output_tokens or 0)
				end
				for _, call in ipairs(reply.calls or {}) do
					local ok, args = pcall(mote.json.decode, call.args)
					run.calls = run.calls + 1
					log(run, text.call(call.name, ok and args))
				end
				if #(reply.calls or {}) == 0 and reply.text ~= "" then log(run, short(reply.text, 200)) end
				changed(run, "progress")
			elseif kind == "exit" and event.error and not live(run) then
				mote.ui.notify(("Agent %s: %s"):format(label(run), event.error), { level = "error" })
			elseif kind == "completed" or kind == "failed" or kind == "interrupted" or kind == "exit" then
				settle(run)
			end
		end

		local function running()
			local out = {}
			for _, run in ipairs(runs) do
				if live(run) then out[#out + 1] = run end
			end
			return out
		end

		-- Return once another run may start. Only a call that waits queues for that.
		local function take_place(wait)
			while true do
				local busy = running()
				if #busy < limit then return end
				if not wait then
					error(("%d agents are running, which is the limit; wait for one or stop one"):format(#busy), 0)
				end
				local first
				for _, run in ipairs(busy) do
					if run.handle and run.session then first = first or run end
				end
				if first then
					settle(first, 100)
				else
					mote.promise():wait(100)
				end
			end
		end

		local function session_spec(run)
			return {
				cwd = run.cwd,
				store = run.store,
				session = run.session,
				connection = run.connection,
				model = run.model,
				effort = run.effort,
				identity = run.prompt ~= "" and run.prompt or nil,
				env = {
					[child.VARIABLE] = mote.json.encode({
						agent = run.agent,
						depth = depth + 1,
						tools = run.tools,
						hide = run.hide,
					}),
				},
			}
		end

		local function store_folder()
			if opts.store ~= nil then
				if opts.store:match("^~/") then return (mote.env.home() or "~") .. opts.store:sub(2) end
				return opts.store
			end
			local root =
				assert(mote.store.root(), "agent sessions need an active file store or an explicit store option")
			return root .. "/agent-sessions"
		end

		-- Start the process of a run, which continues its session if it has one.
		local function open_session(run, previous)
			-- A session is open in one process at a time.
			if previous then previous:stop() end
			local spec, handle = session_spec(run), nil
			spec.on_event = function(event)
				if run.handle == handle then on_event(run, event) end
			end
			handle = mote.session.start(spec)
			-- Each process counts turns from 1.
			run.handle, run.turn = handle, 0
			return handle
		end

		local function is_shown(run) return run.session ~= nil and mote.session.shown() == run.session end

		-- Put its conversation on screen, in place of the main one.
		local function show(run)
			if is_shown(run) then return end
			if live(run) then
				if not run.handle then error(("agent %s is starting; try again in a moment"):format(label(run)), 0) end
			else
				run.store = store_folder()
				open_session(run, run.handle)
			end
			local model = model_of(run)
			run.handle:show({
				title = "Agent " .. run.agent,
				detail = (model and model .. " · " or "") .. run.title,
				token = color(run),
				placeholder = ("Message %s…"):format(run.agent),
			})
			-- It ends when it is no longer on screen.
			if not live(run) then run.handle:finish() end
			mote.emit("dock.changed", { owner = OWNER })
		end

		-- Give `message` to a run that is not running. Its place must be free.
		local function launch(run, message)
			local previous, open = run.handle, is_shown(run)
			if not open then run.handle = nil end
			run.by_user = false
			run.status, run.stopped_by, run.answer, run.error, run.ended = "starting", nil, nil, nil, nil
			run.began = os.time()
			changed(run, "started")
			local ok, err = pcall(function()
				-- The process of an open conversation still takes messages.
				if open and pcall(previous.prompt, previous, message) then return end
				local handle = open_session(run, previous)
				if run.stopped_by then error("it was stopped", 0) end
				handle:prompt(message)
				-- What it was not told, it took from this session.
				run.runs = { model = handle.model, connection = handle.connection, effort = run.runs.effort }
			end)
			if not ok then
				if live(run) then
					run.status, run.ended, run.error = run.stopped_by and "stopped" or "failed", os.time(), reason(err)
					if run.handle then run.handle:finish() end
					changed(run, "ended")
				end
				error(("agent %s could not start: %s"):format(label(run), run.error or reason(err)), 0)
			end
			-- A short task may be over by now.
			if run.status == "starting" then run.status = "running" end
			if run.session ~= run.handle.id then
				run.session, run.unsaved = run.handle.id, true
			end
			save()
			changed(run, "running")
			watch_silence(run)
		end

		-- Work a call waits for. When the turn is stopped, so is the run.
		local function holding(run, work)
			run.held = run.held + 1
			local ok, err = pcall(work)
			run.held = math.max(0, run.held - 1)
			if not ok then error(err, 0) end
		end

		mote.on("turn_ended", function(turn)
			if turn.status == "completed" then return end
			for _, run in ipairs(runs) do
				if run.held > 0 then
					run.held = 0
					if live(run) then
						run.stopped_by = "agent"
						if not run.handle then
							run.status, run.ended = "stopped", os.time()
							changed(run, "ended")
						elseif not run.handle:interrupt() then
							-- Its turn has not started.
							run.handle:stop()
							settle(run)
						end
					end
				end
			end
		end)

		-- A new run from a call or another plugin, not started yet.
		local function create(spec)
			if type(spec) ~= "table" or type(spec.task) ~= "string" or text.one_line(spec.task) == "" then
				error("start needs a task", 0)
			end
			local name = spec.agent or "general"
			local agent = agents().by_name[name]
			if not agent then
				local names = table.concat(visible_names(), ", ")
				local wrong = spec.agent and "there is no agent " .. name or "start needs an `agent`"
				error(("%s; there is: %s"):format(wrong, names ~= "" and names or "none"), 0)
			end
			local chosen = spec.model or agent.model
			if not chosen then
				error(("agent %s has no model of its own, so name a `model`: %s"):format(name, models.names()), 0)
			end
			-- A connection may have models that no list has.
			local model = chosen == INHERIT and {} or not spec.connection and models.find(chosen) or { model = chosen }
			-- What an agent may not use, the ones it starts may not use either.
			local hide = {}
			for _, tools in ipairs({ spec.hide or agent.hide or {}, self and self.hide or {} }) do
				table.move(tools, 1, #tools, #hide + 1, hide)
			end
			local run = {
				agent = name,
				task = spec.task,
				title = short(spec.title or spec.task, 60),
				tools = spec.tools or agent.tools,
				hide = #hide > 0 and hide or nil,
				connection = spec.connection or model.connection,
				model = model.model,
				-- That of a model someone chose for this task goes before the agent's.
				effort = spec.effort or spec.model and model.effort or agent.effort or model.effort,
				cwd = spec.cwd or mote.session.directory(),
				prompt = agent.prompt,
				depth = depth + 1,
			}
			-- Callbacks outside a call may have no list of tools.
			local known = mote.tools.definitions()
			for _, tool in ipairs(#known > 0 and run.tools or {}) do
				local found = false
				for _, definition in ipairs(known) do
					found = found or child.matches(tool, definition.name)
				end
				if not found then error(("agent %s wants a tool that does not exist: %s"):format(name, tool), 0) end
			end
			if opts.launch then
				local changed_run, why = opts.launch(run)
				if not changed_run then error(why or ("starting agent %s was refused"):format(name), 0) end
				run = changed_run
			end
			local nests = depth + 1 < opts.max_depth and child.allows(run, opts.hide, "agent")
			local identity = IDENTITY:format(run.agent) .. (nests and NESTING or "")
			if opts.prompt then identity = opts.prompt(identity, run) end
			run.prompt = run.prompt ~= "" and identity .. "\n\n" .. run.prompt or identity
			run.status, run.calls, run.log, run.held, run.runs = "waiting", 0, {}, 0, {}
			return run
		end

		local function start(spec, wait)
			local run = create(spec)
			restore_count()
			take_place(wait)
			newest = newest + 1
			run.id, run.store = "a" .. newest, store_folder()
			runs[#runs + 1] = run
			return run
		end

		local function send(run, message, wait)
			if type(message) ~= "string" or text.one_line(message) == "" then error("message needs a text", 0) end
			if live(run) then
				if run.status ~= "running" then
					error(("agent %s is %s; try again in a moment"):format(label(run), run.status), 0)
				end
				if pcall(run.handle.steer, run.handle, message) then return "corrected" end
				-- It has just ended, so this continues it.
				settle(run)
			end
			take_place(wait)
			run.store = store_folder()
			return "continued"
		end

		local function stop(run, who)
			if not live(run) then return end
			run.status, run.stopped_by = "stopping", who
			changed(run, "stopping")
			if run.handle then
				run.handle:stop()
				settle(run)
			end
		end

		-- The answer in a saved session, for a run from before a restart.
		local function reread(run)
			run.store = store_folder()
			local open = is_shown(run)
			local handle = open and run.handle or mote.session.start(session_spec(run))
			local ok, records = pcall(handle.read, handle, 1, ALL_RECORDS)
			if not open then handle:stop() end
			if not ok then error(("cannot open the session of agent %s: %s"):format(label(run), reason(records)), 0) end
			for index = #records, 1, -1 do
				local entry = records[index].entry
				if entry.kind == "assistant" then
					if #(entry.reply.calls or {}) == 0 then run.answer = entry.reply.text end
					break
				elseif entry.kind == "user" then
					break
				end
			end
		end

		local function numbers(run)
			local out = { run.status, model_of(run) }
			if run.began then out[#out + 1] = duration(seconds(run)) end
			if run.calls > 0 then out[#out + 1] = run.calls == 1 and "1 call" or run.calls .. " calls" end
			if run.tokens then out[#out + 1] = text.count(run.tokens) .. " tokens" end
			return table.concat(out, ", ")
		end

		local function report(run)
			if run.status == "saved" and not run.answer then reread(run) end
			local out = { ("Agent %s: %s, %s"):format(label(run), numbers(run), run.title) }
			if live(run) then
				local first = math.max(1, #run.log - 9)
				if #run.log > 0 then out[#out + 1] = "Latest:\n" .. table.concat(run.log, "\n", first) end
			elseif run.error then
				out[#out + 1] = "Error: " .. run.error
			elseif run.answer and run.answer ~= "" then
				out[#out + 1] = "Answer:\n" .. run.answer
			else
				out[#out + 1] = "It gave no answer."
			end
			return table.concat(out, "\n")
		end

		local function table_text()
			local lines = {}
			for _, run in ipairs(all()) do
				lines[#lines + 1] = ("%s  %s  %s  %s"):format(run.id, run.agent, numbers(run), run.title)
			end
			return #lines > 0 and table.concat(lines, "\n") or "No agents."
		end

		-- ---------------------------------------------------------------
		-- The tool
		-- ---------------------------------------------------------------

		local function waits(args)
			if always_wait then return true end
			if args.wait ~= nil then return args.wait end
			return not opts.background
		end

		-- What a call that waited reports.
		local function answer(run)
			if run.status ~= "finished" then error(outcome(run), 0) end
			return outcome(run)
		end

		-- Run it, and return what the call reports. A short task may be over
		-- before a call that does not wait returns.
		local function perform(run, message, wait, begun)
			holding(run, function()
				launch(run, message)
				if wait then settle(run) end
			end)
			return live(run) and begun() or answer(run)
		end

		-- The same for another plugin: the agent hears of the end.
		local function begin(run, message)
			holding(run, function() launch(run, message) end)
			if not live(run) then tell_end(run) end
		end

		local actions = {
			list = table_text,
			start = function(args)
				if args.model and not models.find(args.model) then
					error(("an agent cannot have the model %s; there is: %s"):format(args.model, models.names()), 0)
				end
				local spec = {
					task = args.task,
					title = args.title,
					agent = args.agent,
					model = args.model,
					effort = args.effort,
				}
				local wait = waits(args)
				local run = start(spec, wait)
				return perform(run, run.task, wait, function()
					local model = model_of(run)
					return ("Agent %s started%s: %s\nYou get a message with its answer."):format(
						label(run),
						model and " on " .. model or "",
						run.title
					)
				end)
			end,
			message = function(args)
				local run, wait = find(args.id), waits(args)
				if send(run, args.text, wait) == "continued" then
					return perform(
						run,
						args.text,
						wait,
						function()
							return ("Agent %s goes on: %s\nYou get a message with its answer."):format(
								label(run),
								run.title
							)
						end
					)
				end
				if not wait then return ("Agent %s reads this at its next step."):format(label(run)) end
				holding(run, function() settle(run) end)
				return answer(run)
			end,
			output = function(args) return report(find(args.id)) end,
			stop = function(args)
				local run = find(args.id)
				stop(run, "agent")
				return ("Agent %s: %s."):format(label(run), run.status)
			end,
		}

		mote.tools.register({
			name = "agent",
			description = always_wait and ABOUT_NESTED or ABOUT,
			display = { label = "agent", describe = require("./describe.lua") },
			schema = schema(#opts.models > 0 and models.list() or {}),
			handler = function(call)
				local args = call.args or {}
				local action = actions[args.action]
				if not action then error("no such action", 0) end
				save()
				return action(args)
			end,
		})

		-- ---------------------------------------------------------------
		-- For the user and other plugins
		-- ---------------------------------------------------------------

		mote.extensions.export("list", function()
			local out = mote.json.array()
			for index, run in ipairs(all()) do
				out[index] = describe(run)
			end
			return out
		end)
		mote.extensions.export("get", function(id) return describe(find(id)) end)
		mote.extensions.export("start", function(spec)
			local run = start(spec, false)
			begin(run, run.task)
			return describe(run)
		end)
		mote.extensions.export("message", function(id, message)
			local run = find(id)
			if send(run, message, false) == "continued" then begin(run, message) end
			return describe(run)
		end)
		mote.extensions.export("output", function(id) return report(find(id)) end)
		mote.extensions.export("stop", function(id) stop(find(id), "user") end)
		mote.extensions.export("show", function(id) show(find(id)) end)

		if opts.command then
			local list_them

			local function words() return restyle.options(mote, "mote.subagents", DEFAULTS, given).picker end

			local function act(run)
				local say = words()
				local rows = { { title = say.open, value = "open" } }
				if live(run) then rows[#rows + 1] = { title = say.stop, value = "stop" } end
				rows[#rows + 1] = { title = say.back, value = "back" }
				mote.ui.pick({
					title = label(run),
					preview_rows = 0,
					rows = rows,
					on_choose = function(row)
						if row.value == "stop" then
							stop(run, "user")
						elseif row.value == "open" then
							local ok, err = pcall(show, run)
							if not ok then mote.ui.notify(reason(err), { level = "error" }) end
						else
							list_them()
						end
					end,
				})
			end

			-- What it does now, or what it answered.
			local function preview(run)
				if live(run) then return table.concat(run.log, "\n", math.max(1, #run.log - 7)) end
				return run.error or run.answer
			end

			function list_them()
				local say, rows = words(), {}
				for _, run in ipairs(all()) do
					rows[#rows + 1] = {
						title = label(run),
						detail = numbers(run) .. " · " .. run.title,
						preview = preview(run),
						value = run.id,
					}
				end
				mote.ui.pick({
					title = say.title,
					empty = say.empty,
					rows = rows,
					on_choose = function(row) act(find(row.value)) end,
				})
			end

			mote.commands.register(opts.command, function() list_them() end, {
				description = "List the agents, and open or stop one",
				target = "frontend",
			})
		end

		-- Rows for whichever plugin collects them, such as mote.dock.
		mote.extensions.export("dock_rows", function()
			local rows = {}
			-- With what the look that is on now wants.
			local dock = restyle.options(mote, "mote.subagents", DEFAULTS, given).dock
			for _, run in ipairs(runs) do
				if live(run) then
					local about = describe(run)
					local row = {
						id = run.id,
						singular = dock.singular,
						plural = dock.plural,
						icon = dock.icon,
						state = run.status,
						label = run.agent,
						label_token = color(run),
						status = numbers(run),
						token = dock.tokens[run.status],
						detail = about.activity and run.title .. " · " .. about.activity or run.title,
						open = function() show(run) end,
						session = run.session,
						stop = function() stop(run, "user") end,
					}
					if dock.row then row = dock.row(about, row) end
					if row then rows[#rows + 1] = row end
				end
			end
			return rows
		end)
	end,
}
