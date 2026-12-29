-- What the manager does with a long history. It runs as `mote.infinite-context` with the
-- host's `mote`, but history, message sizes and notices are the test's own.

local SETUP = [==[
	local NONE = { spans = {}, protected = {}, pending = { 0, 0, 0 }, counts = { 0, 0, 0 } }
	local ROUTE = "test-connection\0test-model"

	local function reply(text, input, calls)
		local metadata = { connection = "test-connection", model = "test-model" }
		return { kind = "assistant", reply = { text = text, calls = calls or {}, metadata = metadata,
			usage = input and { input_tokens = input, cached_tokens = 20, output_tokens = 10 } } }
	end
	local function result(id, content)
		return { kind = "tool", outcome = { id = id, status = "succeeded", content = content } }
	end

	-- `count` records that end with a user, a call and its result.
	local function manager(count, input)
		local m = { records = {}, edges = { [0] = true }, notices = {}, cost = function() return 1 end }
		m.candidates = {
			spans = { { first = 1, last = 2, tier = 2, tokens = 26000, chars = 5000, ids = {} } },
			protected = {}, pending = { 0, 26000, 0 }, counts = { 0, 1, 0 },
		}
		function m.add(entry)
			local pos = #m.records + 1
			m.records[pos], m.edges[pos] = { pos = pos, entry = entry }, true
			return pos
		end
		function m.add_policy(fields, route)
			local pos = m.add({ kind = "extension", owner = "mote.infinite-context", entry_kind = "policy",
				payload = { policy_version = 1, through = #m.records, route = route or ROUTE, state = fields } })
			m.policy = m.records[pos]
		end
		input = input or 150
		for pos = 1, count - 3 do
			m.add(pos % 2 == 0 and reply("assistant evidence", input) or result("tool-" .. pos, "tool evidence"))
		end
		m.add({ kind = "user", text = "latest user" })
		m.add(reply("", input, { { id = "call_tail", name = "lookup", args = '{"city":"Paris"}' } }))
		m.add(result("call_tail", "sunny in Paris"))

		local own = {
			tokens = { estimate = function() return 0 end, estimate_message = function(message) return m.cost(message) end },
			ui = { notify = function(text, opts) m.notices[#m.notices + 1] = opts.level .. ": " .. text end },
			model = { request = function() error("the manager asked a model") end },
			history = {
				bound = function() return #m.records end,
				latest = function() return m.policy end,
				read = function(first, last) return table.move(m.records, first, last, 1, {}) end,
				record_extension = function(kind, payload)
					return m.add({ kind = "extension", owner = "mote.infinite-context", entry_kind = kind, payload = payload })
				end,
			},
			context = { register = function(spec) m.context = spec end },
		}
		local blocks = {
			set_budget = function() return true end,
			view = function() return { records = m.records, blocks = {}, edges = m.edges } end,
			candidates = function() return m.candidates end,
			token_cost = function(record) return m.cost({ kind = "conversation", entry = record.entry }) end,
			active_and_recent = function() return nil, {} end,
			summary_message = function(block) return { kind = "conversation", entry = { kind = "user", text = block.summary } } end,
		}
		m.runtime = {}
		require("../manager.lua").setup(setmetatable(own, { __index = mote }), { preserve_recent_tokens = 0 }, blocks, m.runtime)

		-- Prepare a request. The text of its last item when that is a suggestion.
		function m.prepare(remaining, window, tools)
			m.items = m.context.select({
				session_id = "s1", generation = 1, owner = "mote.infinite-context", through = #m.records,
				guidance = "Stable guidance prefix", remaining_tokens = remaining or 200,
				tools = tools or { { name = "infinite_context_compress" }, { name = "infinite_context_recall" }, { name = "infinite_context_search" } },
				model = { model = "test-model", connection = "test-connection",
					limits = { window = window or 200, reserve = 0, framing = 0 } },
			})
			for index, item in ipairs(m.items) do
				local text = item.kind == "new" and item.message.entry and item.message.entry.text or ""
				if text:find("^Infinite context suggestion") then
					eq(index, #m.items, "a suggestion comes last")
					return text
				end
			end
		end
		function m.saved() return m.records[#m.records].entry.payload.state end
		function m.state()
			for i = #m.records, 1, -1 do
				local entry = m.records[i].entry
				if entry.kind == "extension" and entry.owner == "mote.infinite-context" and entry.entry_kind == "policy" then
					return entry.payload.state
				end
			end
		end
		return m
	end
]==]

local function inside(name, code)
	test(name, function() open({ plugins = "", inside = "mote.infinite-context" }):inside(SETUP .. code) end)
end

inside(
	"a suggestion follows the history and is never saved",
	[[
	local m = manager(8)
	has(m.prepare(), "Infinite context suggestion")
	eq(m.items[1].message, { kind = "instruction", text = "Stable guidance prefix" })
	eq(m.items[#m.items - 1].first, 8, "it follows the last result")
	eq(m.notices, { "info: Asked the model to fold older messages (1-2, about 26.0K tokens)." })
	m.candidates = NONE
	m.add(reply("quiet response", 90))
	eq(m.prepare(), nil)
	eq({ m.runtime.session_id, m.runtime.snapshot.through }, { "s1", 10 })
	lacks(mote.json.encode(m.records), "Infinite context suggestion")
]]
)

inside(
	"without room only the suggestion is left out",
	[[
	local m = manager(8)
	eq(m.prepare(9), nil)
	eq(m.runtime.snapshot.decision.reason, "no_room")
	eq(#m.items, 9, "the guidance and all eight records")
]]
)

inside(
	"a paused policy still shortens what does not fit, without a model",
	[[
	local m = manager(10)
	m.records[1].entry.outcome.content = ("large evidence "):rep(1000)
	m.cost = function(message)
		local outcome = message.entry and message.entry.outcome
		return outcome and math.max(1, #outcome.content // 4) or 1
	end
	m.add_policy({ by_tier = {}, ignored = 5, muted_at = os.time() * 1000, band = 3, base = 150, last_estimate = 9,
		last_reported = 150, last_sample_pos = 8, last_step = 0 })
	eq(m.prepare(1200, 2000), nil)
	local short = m.items[2].message.entry.outcome.content
	has(short, "[truncated for context space")
	eq(#short < 5000, true)
]]
)

inside(
	"a pause is said once, and the notice stays out of the request",
	[[
	local m = manager(10)
	-- Past the two steps the policy waits for a fresh usage report.
	m.add_policy({ by_tier = {}, ignored = 5, muted_at = os.time() * 1000, band = 2, base = 150, last_estimate = 9,
		last_reported = 150, last_sample_pos = 8, last_step = 0, estimates = 2 })
	m.prepare()
	local said = { "warning: Fold reminders are paused: the model ignored the last ones. See /infinite-context." }
	eq(m.notices, said)
	-- A saved notice is in history by the next step.
	m.add({ kind = "extension", owner = "mote.notice", entry_kind = "notice",
		payload = { text = "Fold reminders are paused", level = "warning" } })
	m.prepare()
	eq(m.notices, said)
	for _, item in ipairs(m.items) do
		if item.kind == "history" then eq(m.records[item.first].entry.kind ~= "extension", true) end
	end
	lacks(mote.json.encode(m.items), "Fold reminders")
]]
)

inside(
	"a fold ends the failures and its usage counts once",
	[[
	local m = manager(8, 160000)
	m.prepare(200000, 200000)
	m.candidates = {
		spans = { { first = 1, last = 2, tier = 1, tokens = 100000, chars = 5000, ids = {} } },
		protected = {}, pending = { 100000, 0, 0 }, counts = { 0, 0, 0 },
	}
	local calls = {}
	for index = 1, 3 do calls[index] = { id = "f" .. index, name = "infinite_context_compress", args = "{}" } end
	m.add(reply("", 160000, calls))
	for index = 1, 3 do m.add(result("f" .. index, "Compression failed: rejected")) end
	has(m.prepare(200000, 200000), "One recovery attempt")
	eq(m.runtime.snapshot.decision.rescue, true)

	m.add(reply("", 160000, { { id = "fold-1", name = "infinite_context_compress", args = "{}" } }))
	local folds = { { first = 1, last = 2, tier = 1, source = 50000, summary = 10000, saved = 40000 } }
	eq(m.runtime.record_fold({ id = "fold-1" }, { folds = folds }), true)
	m.add(result("fold-1", "Compressed blocks: b1 [1–2] topic"))
	m.add(reply("done", 125000))
	m.prepare(200000, 200000)
	local meter = m.runtime.snapshot.facts.meter
	eq({ meter.source, meter.used }, { "usage", 125000 })
	local state = m.saved()
	eq({ state.failures, state.stalled, state.reclaimed_pending }, { 0, true, 0 })
]]
)

inside(
	"another model starts the cadence anew but keeps the failures",
	[[
	local m = manager(8)
	local old = reply("", 150, { { id = "old-failure", name = "infinite_context_compress", args = "{}" } })
	old.reply.metadata = { connection = "old-connection", model = "old-model" }
	m.add(old)
	m.add(result("old-failure", "Compression failed: rejected"))
	m.add_policy({ by_tier = { [2] = 150 }, base = 140, shown = 150, failures = 1, last_event = 11, last_step = 5 },
		"old-connection\0old-model")
	m.prepare()
	local state = m.saved()
	eq({ state.base, state.shown, state.by_tier[2] }, { 0, 0, 0 })
	eq({ state.failures, state.last_event }, { 1, 11 }, "the old failure counts once")
]]
)

inside(
	"the first report uses the route of each reply",
	[[
	local m = manager(8)
	for pos, input in pairs({ [2] = 100, [4] = 110 }) do
		m.records[pos].entry.reply.metadata = { connection = "route-A", model = "model-A" }
		m.records[pos].entry.reply.usage.input_tokens = input
	end
	m.prepare()
	eq(m.runtime.report().new, 10, "only from 100 to 110 on route A")

	m = manager(8)
	m.records[2].entry.reply.metadata, m.records[4].entry.reply.metadata = nil, nil
	m.prepare()
	local report = m.runtime.report()
	eq({ report.new, report.partial }, { 0, true })
]]
)

inside(
	"a reply without a route counts as ignored once and does not set the meter",
	[[
	local m = manager(8)
	m.cost = function() return 160 end
	for _, record in ipairs(m.records) do
		if record.entry.reply then record.entry.reply.metadata, record.entry.reply.usage = nil, nil end
	end
	has(m.prepare(1990, 2000), "Infinite context suggestion")
	eq({ m.runtime.snapshot.decision.reason, m.runtime.snapshot.facts.meter.source }, { "escalation", "estimate" })
	m.add({ kind = "assistant", reply = { text = "no metadata", calls = {} } })
	for _ = 1, 2 do
		m.prepare(1990, 2000)
		eq(m.saved().ignored, 1)
	end
	eq(m.runtime.snapshot.facts.meter.source, "estimate")
]]
)

inside(
	"compress alone enables nudges, other context tools without compress do not",
	[[
	local m = manager(8)
	has(m.prepare(200, 200, { { name = "infinite_context_compress" } }), "Infinite context suggestion")
	eq(m.runtime.snapshot.decision.action, "send")

	m = manager(8)
	eq(m.prepare(200, 200, { { name = "infinite_context_recall" }, { name = "infinite_context_search" } }), nil)
	eq(m.runtime.snapshot.decision.reason, "unavailable")

	m = manager(8)
	eq(m.prepare(200, 200, {}), nil)
	eq(m.runtime.snapshot.decision.reason, "unavailable")
]]
)

inside(
	"only genuine compression failures count and feed one rescue",
	[[
	local function compress_call(id)
		return reply("", 150, { { id = id, name = "infinite_context_compress", args = "{}" } })
	end
	local function outcome(id, status, content)
		return { kind = "tool", outcome = { id = id, status = status, content = content } }
	end

	local m = manager(8)
	m.prepare()
	m.add(compress_call("f1"))
	m.add(result("f1", "Compression failed: rejected"))
	m.prepare()
	eq({ m.state().failures, m.state().ignored }, { 1, 0 }, "genuine failure counted")

	m.add(compress_call("noop"))
	m.add(result("noop", "Nothing folded: range already folded"))
	m.prepare()
	eq({ m.state().failures, m.state().ignored }, { 1, 0 }, "harmless no-op fed failure or ignored")

	m.add(compress_call("cancelled"))
	m.add(outcome("cancelled", "cancelled", "cancelled before dispatch: the tool did not run"))
	m.prepare()
	eq({ m.state().failures, m.state().ignored }, { 1, 0 }, "cancelled compress fed failure")

	m.add(compress_call("unresolved"))
	m.add(outcome("unresolved", "unresolved", "outcome unknown: cancellation grace expired"))
	m.prepare()
	eq({ m.state().failures, m.state().ignored }, { 1, 0 }, "unresolved compress fed failure")

	m.add(compress_call("f2"))
	m.add(result("f2", "Compression failed: rejected"))
	m.prepare()
	m.add(compress_call("f3"))
	m.add(result("f3", "Compression failed: rejected"))
	eq(m.state().failures, 2)
	local rescue_text = m.prepare()
	eq(m.state().failures, 3)
	assert(rescue_text, m.runtime.snapshot.decision.reason)
	has(rescue_text, "One recovery attempt")
	eq(m.runtime.snapshot.decision.action, "send")
	eq(m.runtime.snapshot.decision.rescue, true, "rescue decision flag for tools")

	for _ = 1, 3 do
		m.prepare()
		assert(not m.runtime.snapshot.decision.rescue, "breaker bypassed after one rescue")
	end
	eq({ m.runtime.snapshot.decision.action, m.runtime.snapshot.decision.reason }, { "hold", "breaker" })
	eq(m.runtime.snapshot.decision.rescue, false, "breaker hold still flagged rescue")
]]
)

inside(
	"ignored counts only meaningful responses to the latest delivered nudge",
	[[
	-- Zero-output response is not an answer to the nudge.
	local m = manager(8)
	has(m.prepare(), "Infinite context suggestion")
	local zero = reply("", 150, {})
	zero.reply.usage.output_tokens = 0
	m.add(zero)
	m.prepare()
	eq(m.state().ignored, 0, "zero-output reply counted as ignored")

	-- The cancellation follows the assistant request in history.
	m = manager(8)
	m.prepare()
	m.add(reply("", 150, { { id = "r1", name = "read", args = "{}" } }))
	m.add({ kind = "tool", outcome = { id = "r1", status = "cancelled", content = "cancelled" } })
	m.prepare()
	eq(m.state().ignored, 0, "cancelled turn counted as ignored")

	-- A new user message before any answer breaks the nudge's attribution.
	m = manager(8)
	m.prepare()
	m.add({ kind = "user", text = "new instruction" })
	m.add(reply("working on it", 150, {}))
	m.prepare()
	eq(m.state().ignored, 0, "intervening user message counted as ignored")

	-- A meaningful non-context response counts once, even with zero/missing usage.
	m = manager(8)
	m.prepare()
	m.add(reply("I will keep editing instead", 150, {}))
	m.prepare()
	eq(m.state().ignored, 1, "meaningful response to nudge not counted")
	m.prepare()
	eq(m.state().ignored, 1, "one response counted twice")

	m = manager(8)
	m.prepare()
	local zero_usage = reply("Real text despite zero usage", 150, {})
	zero_usage.reply.usage.output_tokens = 0
	m.add(zero_usage)
	m.prepare()
	eq(m.state().ignored, 1, "real text discarded because output_tokens was 0")

	m = manager(8)
	m.prepare()
	local no_usage = reply("Real text without usage report", 150, {})
	no_usage.reply.usage = nil
	m.add(no_usage)
	m.prepare()
	eq(m.state().ignored, 1, "real text discarded because usage was missing")

	-- An abandoned nudge followed by a nudge-free retry preparation is not charged.
	m = manager(8)
	m.prepare()
	m.candidates = NONE
	m.prepare()
	m.add(reply("late answer", 150, {}))
	m.prepare()
	eq(m.state().ignored, 0, "reply to nudge-free retry charged to old nudge")
]]
)

inside(
	"emergency band warns once after ignored mute and does not bypass breaker",
	[[
	local now = os.time() * 1000
	local m = manager(8, 195)
	m.add_policy({ by_tier = {}, ignored = 5, muted_at = now, band = 2, base = 195, shown = 195, shown_at = now,
		last_estimate = 9, last_reported = 195, last_sample_pos = 8, last_step = 0, estimates = 2 })
	local text = m.prepare(200, 200)
	eq({ m.runtime.snapshot.decision.action, m.runtime.snapshot.decision.reason }, { "send", "emergency" })
	has(text, "Infinite context suggestion")
	m.prepare(200, 200)
	eq({ m.runtime.snapshot.decision.action, m.runtime.snapshot.decision.reason }, { "hold", "ignored" })

	m = manager(8, 195)
	m.add_policy({ by_tier = {}, failures = 3, rescued = true, band = 2, base = 195, shown = 195, shown_at = now,
		last_estimate = 9, last_reported = 195, last_sample_pos = 8, last_step = 0, estimates = 2 })
	eq(m.prepare(200, 200), nil)
	eq(m.runtime.snapshot.decision.reason, "breaker")
]]
)
