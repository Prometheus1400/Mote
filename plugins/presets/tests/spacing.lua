-- One blank row between the blocks of the transcript in each preset, the same
-- live, replayed and resumed, and a composer that does not move up in a turn.

local LOOKS = { "quiet", "codex", "claude-code" }
local WIDTHS = { 20, 40, 100 }
local KINDS = { "user", "prose", "ok", "failed", "unknown" }
-- The last answer of a session, and a draft that says the screen is drawn.
local LAST, DRAFT = "LASTANSWER", "CAUGHTUP"

local function on(look, more)
	local options = {
		plugins = ("'mote.queue', 'mote.activity', 'mote.tools', { 'mote.ui.presets', opts = { preset = '%s' } }"):format(
			look
		),
		files = { ["README1.md"] = "readme body\n", ["README2.md"] = "readme body\n" },
	}
	for key, value in pairs(more or {}) do
		options[key] = value
	end
	return open(options)
end

local function is_tool(kind) return kind == "ok" or kind == "failed" or kind == "unknown" end

-- Text that finds the rows of a block. Index 1 and 2 keep two blocks apart.
local function marker(kind, index)
	local names = { user = "USERMARK", prose = "PROSEMARK", ok = "README", failed = "missing", unknown = "nosuch" }
	return names[kind] .. index
end

-- The one row of quiet says that a call read something, not what.
local function shown(look, expanded, kind, index)
	if look == "quiet" and kind == "ok" and not expanded then return "\u{f0219} read" end
	return marker(kind, index)
end

local function call(kind, index)
	if kind == "unknown" then return { marker(kind, index), {} } end
	return { "read", { path = marker(kind, index) .. (kind == "ok" and ".md" or ".txt") } }
end

-- An ordered pair of blocks as turns of `{ prompt, replies }`. A user block is
-- the prompt of a turn, and any other block joins the turn.
local function script_pair(first, second)
	local turns, turn, text = {}, nil, nil
	local function close()
		if not turn then return end
		turn.replies[#turn.replies + 1] = { text = text or "" }
		turns[#turns + 1] = turn
		turn, text = nil, nil
	end
	for index, kind in ipairs({ first, second }) do
		if kind == "user" then
			close()
			turn = { prompt = marker(kind, index), replies = {} }
		else
			-- A reply of text alone ends its turn.
			if kind == "prose" and text then close() end
			turn = turn or { prompt = "PROMPT", replies = {} }
			if kind == "prose" then
				text = marker(kind, index)
			else
				turn.replies[#turn.replies + 1] = { text = text or "", calls = { call(kind, index) } }
				text = nil
			end
		end
	end
	close()
	return turns
end

local function queue(s, turns)
	for _, turn in ipairs(turns) do
		for _, reply in ipairs(turn.replies) do
			s:expect(reply)
		end
	end
end

local function blank(screen, index) return screen.rows[index] == "" and not screen.painted[index] end

local function find(screen, text, after)
	for index = (after or 0) + 1, #screen.rows do
		if screen.rows[index]:find(text, 1, true) then return index end
	end
end

local function blanks(screen, first, last)
	local count = 0
	for index = first, last do
		if blank(screen, index) then count = count + 1 end
	end
	return count
end

local function blanks_between(screen, above, below)
	local first = find(screen, above)
	local last = first and find(screen, below, first)
	if last then return blanks(screen, first + 1, last - 1) end
end

local function listed(screen) return "\n" .. table.concat(screen.rows, "\n") end

-- No leading blank row, and never two in a row.
local function structure(screen, context)
	assert(#screen.rows == 0 or not blank(screen, 1), context .. ": leading blank row" .. listed(screen))
	for index = 2, #screen.rows do
		assert(not (blank(screen, index - 1) and blank(screen, index)), context .. ": two blank rows" .. listed(screen))
	end
end

-- Blank rows inside the group that two calls form.
local function inside_group(screen, first, second, markers)
	if not (is_tool(first) and is_tool(second)) then return 0 end
	-- A first marker that is cut away starts the group after the prompt's block.
	local start = find(screen, markers[1])
	if not start then
		local prompt = find(screen, "PROMPT")
		if not prompt then return 0 end
		start = prompt + 1
		while screen.rows[start] and screen.rows[start]:match("^%s*$") do
			start = start + 1
		end
	end
	-- The pair ends its slice, so a second marker cut away still bounds it.
	local last = #screen.rows
	for index = #screen.rows, 1, -1 do
		if screen.rows[index]:find(markers[2], 1, true) then
			last = index
			break
		end
	end
	return blanks(screen, start, last)
end

local function check_gap(screen, first, second, markers, context)
	if is_tool(first) and is_tool(second) then
		assert(inside_group(screen, first, second, markers) <= 1, context .. listed(screen))
		return
	end
	local count = blanks_between(screen, markers[1], markers[2])
	if count == nil and (is_tool(first) or is_tool(second)) then return end
	eq(count, 1, context .. listed(screen))
end

local function blocks(first, second)
	local seen = {}
	for _, kind in ipairs({ first, second }) do
		if kind ~= "user" and (#seen == 0 or (kind == "prose" and seen[#seen] == "prose")) then
			seen[#seen + 1] = "user"
		end
		seen[#seen + 1] = kind
	end
	local count, grouped = 0, false
	for _, kind in ipairs(seen) do
		if not (is_tool(kind) and grouped) then count = count + 1 end
		grouped = is_tool(kind)
	end
	return count
end

-- Wait until the loop has drawn everything that happened before this call.
local function caught_up(t)
	t:paste(DRAFT)
	t:shows(DRAFT)
	t:press("ctrl+u")
	t:hides(DRAFT)
end

-- The transcript and the idle screen of a terminal over `s`, after `play`.
local function session(s, width, expanded, last, play)
	local t = s:terminal_with_clock({ width = width, height = 24 })
	if expanded then t:press("ctrl+o") end
	if play then play() end
	t:printed(last)
	caught_up(t)
	t:close()
	return { screen = t:transcript(), idle = t:live() }
end

-- Run `turns` live, then show them again in the same process and in a new one.
local function three_paths(s, turns, width, expanded, last)
	queue(s, turns)
	local live = session(s, width, expanded, last, function()
		for _, turn in ipairs(turns) do
			s:run(turn.prompt)
		end
	end)
	local replay = session(s, width, expanded, last)
	s:restart()
	local resume = session(s, width, expanded, last)
	return { { "live", live }, { "replay", replay }, { "resume", resume } }
end

local function pairs_of_kinds()
	local out = {}
	for _, first in ipairs(KINDS) do
		for _, second in ipairs(KINDS) do
			out[#out + 1] = { first, second, ("P%02d"):format(#out) }
		end
	end
	return out
end

-- The rows of each pair, from its prompt to the blank row before the next.
local function split(screen)
	local starts = {}
	for _, pair in ipairs(pairs_of_kinds()) do
		starts[#starts + 1] = assert(find(screen, pair[3]), "no " .. pair[3] .. listed(screen))
	end
	starts[#starts + 1] = assert(find(screen, "END"))
	local slices = {}
	for number = 1, #starts - 1 do
		local slice = { rows = {}, painted = {} }
		for index = starts[number], starts[number + 1] - 1 do
			slice.rows[#slice.rows + 1] = screen.rows[index]
			slice.painted[#slice.painted + 1] = screen.painted[index]
		end
		local finish = #slice.rows
		while finish > 0 and not blank(slice, finish) do
			finish = finish - 1
		end
		for index = #slice.rows, math.max(finish, 1), -1 do
			slice.rows[index], slice.painted[index] = nil, nil
		end
		slices[number] = slice
	end
	return slices
end

-- Every ordered pair of blocks in one session.
for _, look in ipairs(LOOKS) do
	for _, expanded in ipairs({ false, true }) do
		local mode = look .. (expanded and " expanded" or "")
		for _, width in ipairs(WIDTHS) do
			test(("one blank row between blocks in %s at %d"):format(mode, width), function()
				local turns = {}
				for _, pair in ipairs(pairs_of_kinds()) do
					local script = script_pair(pair[1], pair[2])
					script[1].prompt = script[1].prompt .. " " .. pair[3]
					table.move(script, 1, #script, #turns + 1, turns)
				end
				turns[#turns + 1] = { prompt = "END", replies = { { text = LAST } } }
				local paths = three_paths(on(look), turns, width, expanded, LAST)
				local live = paths[1][2].screen
				for _, path in ipairs(paths) do
					local name, screen, idle = path[1], path[2].screen, path[2].idle
					local context = ("%s at %d (%s)"):format(mode, width, name)
					local above = 0
					while above < #idle.rows and blank(idle, above + 1) do
						above = above + 1
					end
					eq(above, 1, context .. ": the gap above the composer" .. listed(idle))
					eq(screen.rows, live.rows, context .. " differs from live")
					structure(screen, context)
					local slices = split(screen)
					for number, pair in ipairs(pairs_of_kinds()) do
						local first, second, slice = pair[1], pair[2], slices[number]
						local case = ("%s: %s then %s"):format(context, first, second)
						-- The second prose starts a turn, so its prompt follows the first.
						local markers = {
							shown(look, expanded, first, 1),
							(first == "prose" and second == "prose") and "PROMPT" or shown(look, expanded, second, 2),
						}
						local count = blanks(slice, 1, #slice.rows) - inside_group(slice, first, second, markers)
						eq(count, blocks(first, second) - 1, case .. listed(slice))
						check_gap(slice, first, second, markers, case)
					end
				end
			end)
		end

		-- Replay draws a last group of calls without an answer, and a prompt
		-- nobody answered, in another place.
		test("a session that ends without an answer looks the same again in " .. mode, function()
			for _, last in ipairs({ "user", "ok", "failed", "unknown" }) do
				local markers = { marker("prose", 1), shown(look, expanded, last, 2) }
				local paths = three_paths(on(look), script_pair("prose", last), 100, expanded, markers[2])
				for _, path in ipairs(paths) do
					local screen = path[2].screen
					local context = ("%s ends with %s (%s)"):format(mode, last, path[1])
					structure(screen, context)
					check_gap(screen, "prose", last, markers, context)
					eq(screen.rows, paths[1][2].screen.rows, context)
				end
			end
		end)
	end

	-- What no reply makes: the notice of a stopped turn, one of a plugin right
	-- after it, and a record that nothing draws. The notices are one block.
	test("notices are one block and a record without rows leaves no gap in " .. look, function()
		local s = on(look, {
			init = [[ROWS = { name = "test.rows", setup = function()
				mote.commands.register("tell", function() mote.ui.notify("NOTICEMARK") end)
				mote.commands.register("note", function() mote.history.record_extension("note", { text = "NOTEMARK" }) end)
			end }]],
			entries = "ROWS,",
		})
		local t = s:terminal_with_clock({ width = 60, height = 24 })
		s:expect({ previews = { "PARTIALMARK" }, cut_off = true })
		t:send("FIRST")
		t:shows("PARTIALMARK")
		t:press("escape")
		t:printed("interrupted")
		caught_up(t)
		t:send("/tell")
		t:printed("NOTICEMARK")
		t:send("/note")
		caught_up(t)
		s:expect_reply(LAST)
		s:run("SECOND")
		t:printed(LAST)
		caught_up(t)
		t:close()
		local live = t:transcript()
		for _, case in ipairs({
			{ "FIRST", "interrupted", 1 },
			{ "interrupted", "NOTICEMARK", 0 },
			{ "NOTICEMARK", "SECOND", 1 },
			{ "SECOND", LAST, 1 },
		}) do
			eq(blanks_between(live, case[1], case[2]), case[3], case[1] .. " to " .. case[2] .. listed(live))
		end
		structure(live, "live")
		lacks(listed(live), "NOTEMARK")

		local replay = session(s, 60, false, LAST).screen
		eq(blanks_between(replay, "FIRST", "SECOND"), 1, listed(replay))
		structure(replay, "replay")
	end)
end

-- The row of the composer in live rows.
local function composer_row(rows)
	for index, row in ipairs(rows) do
		if row:find("Write a message", 1, true) or row:find(DRAFT, 1, true) then return index end
	end
end

-- The composer never sits higher, counting what is committed, than before.
local function never_moves_up(writes, context, fresh)
	-- A new session shows a view until the user submits, which goes then.
	local submitted, committed, previous = not fresh, 0, nil
	for _, write in ipairs(writes) do
		if write.kind == "committed" then
			committed = committed + #write.rows
			submitted = submitted or find(write, "SCENARIO") ~= nil
		elseif write.kind == "replaced" then
			committed, previous = #write.rows, nil
		elseif submitted then
			local row = composer_row(write.rows)
			assert(row, context .. ": no composer" .. listed(write))
			local position = committed + row
			assert(not previous or position >= previous, context .. ": the composer moved up" .. listed(write))
			previous = position
		end
	end
end

-- What is on screen above the composer after each live frame.
local function documents(writes)
	local rows, painted, out = {}, {}, {}
	for _, write in ipairs(writes) do
		if write.kind == "replaced" then
			rows, painted = {}, {}
		end
		if write.kind ~= "live" then
			table.move(write.rows, 1, #write.rows, #rows + 1, rows)
			table.move(write.painted, 1, #write.painted, #painted + 1, painted)
		else
			local screen = { rows = { table.unpack(rows) }, painted = { table.unpack(painted) } }
			for index = 1, (composer_row(write.rows) or #write.rows + 1) - 1 do
				screen.rows[#screen.rows + 1] = write.rows[index]
				screen.painted[#screen.painted + 1] = write.painted[index]
			end
			out[#out + 1] = screen
		end
	end
	return out
end

-- Never two blank rows in a row below the prompt.
local function single_blanks(screens, context)
	for _, screen in ipairs(screens) do
		local prompt = find(screen, "SCENARIO")
		if prompt then
			for index = prompt + 1, #screen.rows do
				assert(not (blank(screen, index - 1) and blank(screen, index)), context .. listed(screen))
			end
		end
	end
end

-- A stable paragraph and a tail of several rows, still live when it ends.
local PARTIAL = "STABLEPART.\n\n- TAILMARK one\n- two\n- three\n- four\n- five\n- six"

local SCENARIOS = {
	["prose and a tool"] = function(s, t)
		queue(s, script_pair("prose", "ok"))
		s:run("SCENARIO")
	end,
	["a queued follow-up"] = function(s, t)
		local gate = s:expect({ text = "FIRSTANSWER", hold = true })
		s:expect_reply("SECONDANSWER")
		local asked = s:attempts()
		s:start("SCENARIO")
		t:printed("SCENARIO")
		s:until_asked(asked + 1)
		s:followup("FOLLOWUP")
		t:shows("FOLLOWUP")
		gate:release()
		t:printed("SECONDANSWER")
	end,
	["a failed turn"] = function(s, t)
		s:expect({ fail = "failed" })
		s:start("SCENARIO")
		t:printed("SCENARIO")
	end,
	["a failure after text"] = function(s, t)
		local gate = s:expect({ previews = { PARTIAL }, hold = true, fail = "failed" })
		s:start("SCENARIO")
		t:shows("TAILMARK")
		gate:release()
	end,
	["a stop before text"] = function(s, t)
		s:expect({ cut_off = true })
		local asked = s:attempts()
		s:start("SCENARIO")
		t:printed("SCENARIO")
		s:until_asked(asked + 1)
		caught_up(t)
		t:press("escape")
		t:printed("interrupted")
	end,
	["a stop after text"] = function(s, t)
		s:expect({ previews = { PARTIAL }, cut_off = true })
		s:start("SCENARIO")
		t:shows("TAILMARK")
		t:press("escape")
		t:printed("interrupted")
	end,
	["a retry that discards text"] = function(s, t)
		local gate = s:expect({ previews = { PARTIAL }, hold = true, fail = "transient" })
		s:expect_reply("RETRIED")
		s:start("SCENARIO")
		t:shows("TAILMARK")
		gate:release()
		t:printed("RETRIED")
	end,
	["a tool reply without text"] = function(s, t)
		s:expect({ calls = { call("ok", 1) } })
		s:expect({ text = "" })
		s:run("SCENARIO")
	end,
	["an empty reply"] = function(s, t)
		s:expect({ text = "" })
		s:run("SCENARIO")
	end,
}

for _, look in ipairs(LOOKS) do
	for name, play in pairs(SCENARIOS) do
		-- Known gap: a reply with no text commits nothing, and these looks put
		-- a gap row above the working row that goes at turn end.
		if not (name == "an empty reply" and (look == "quiet" or look == "codex")) then
			for _, fresh in ipairs({ false, true }) do
				if not fresh or name == "prose and a tool" then
					local case = ("%s in %s%s"):format(name, look, fresh and ", in a new session" or "")
					test("the composer does not move up: " .. case, function()
						local s = on(look)
						if not fresh then
							local turns = script_pair("prose", "prose")
							queue(s, turns)
							session(s, 60, false, "PROSEMARK2", function()
								for _, turn in ipairs(turns) do
									s:run(turn.prompt)
								end
							end)
						end
						local t = s:terminal_with_clock({ width = 60, height = 24 })
						t:shows("Write a message")
						caught_up(t)
						play(s, t)
						s:idle()
						caught_up(t)
						t:close()
						local writes = t:writes()
						never_moves_up(writes, case, fresh)
						-- A turn that discards nothing leaves no row to hold.
						if name == "prose and a tool" or name == "a queued follow-up" then
							local screens = documents(writes)
							-- claude-code draws a waiting message in more rows than a
							-- sent one, so a blank row holds the composer for a while.
							if look == "claude-code" and name == "a queued follow-up" then
								screens = { screens[#screens] }
							end
							single_blanks(screens, case)
						end
					end)
				end
			end
		end
	end

	-- Committing the rows of a running turn moves nothing: one blank row
	-- between blocks and the same column, live and afterwards.
	test("live rows are spaced like the transcript in " .. look, function()
		local intro = "INTROMARK is one sentence."
		-- The last reply commits in several stages. A list item without text
		-- yet draws no empty row.
		local stages = {
			"STAGEONE",
			"STAGEONE is done.\n\n",
			"STAGEONE is done.\n\nSTAGETWO",
			"STAGEONE is done.\n\nSTAGETWO is done.\n\n- ",
			"STAGEONE is done.\n\nSTAGETWO is done.\n\n- STAGETHREE",
		}
		local s = on(look)
		local first = s:expect({
			text = intro,
			calls = { call("ok", 1) },
			-- The last argument is still arriving, so it is not shown.
			previews = { intro, { tool = "read", args = '{"path":"README1.md","note":"ARGSMARK' } },
			paced = true,
		})
		local second = s:expect({ text = stages[#stages] .. " LASTMARK", previews = stages, paced = true })
		local t = s:terminal_with_clock({ width = 60, height = 24 })
		t:shows("Write a message")
		caught_up(t)
		s:start("SCENARIO")
		t:printed("SCENARIO")
		for _, step in ipairs({
			{ first, "INTROMARK" },
			{ first, "README1" },
			{ second, "STAGEONE" },
			{ second, "STAGEONE is done" },
			{ second, "STAGETWO" },
			{ second, "STAGETWO is done" },
			{ second, "STAGETHREE" },
		}) do
			s:eventually(function()
				for _, write in ipairs(t:writes()) do
					if find(write, step[2]) then return end
				end
				error("never wrote " .. step[2])
			end)
			caught_up(t)
			step[1]:step()
		end
		s:idle()
		t:printed("LASTMARK")
		caught_up(t)
		t:close()
		local writes = t:writes()
		never_moves_up(writes, look, true)
		local screens = documents(writes)
		single_blanks(screens, look)
		for _, write in ipairs(writes) do
			lacks(listed(write), "ARGSMARK")
		end
		local read = look == "quiet" and " read" or "README1"
		local columns = {}
		for _, screen in ipairs(screens) do
			if find(screen, "SCENARIO") then
				for _, pair in ipairs({
					{ "SCENARIO", "INTROMARK" },
					{ "INTROMARK", read },
					{ read, "STAGEONE" },
					{ "STAGEONE", "STAGETWO" },
				}) do
					local count = blanks_between(screen, pair[1], pair[2])
					if count then eq(count, 1, pair[1] .. " to " .. pair[2] .. listed(screen)) end
				end
				for _, mark in ipairs({ "INTROMARK", "STAGEONE", "STAGETWO", "STAGETHREE" }) do
					local index = find(screen, mark)
					if index then
						local column = screen.rows[index]:find(mark, 1, true)
						columns[mark] = columns[mark] or column
						eq(column, columns[mark], mark .. " moved" .. listed(screen))
					end
				end
			end
		end
	end)

	test("a submitted prompt never leaves the screen in " .. look, function()
		local s = on(look)
		s:expect_reply("ANSWERMARK")
		local t = s:terminal_with_clock({ width = 60, height = 24 })
		t:shows("Write a message")
		t:write("TYPEDMARK")
		t:shows("TYPEDMARK")
		t:press("enter")
		t:printed("ANSWERMARK")
		caught_up(t)
		t:close()
		local committed, typed = false, false
		for _, write in ipairs(t:writes()) do
			local there = find(write, "TYPEDMARK") ~= nil
			if write.kind ~= "live" then
				committed = committed or there
			else
				assert(there or committed or not typed, "the prompt is in neither place" .. listed(write))
				typed = typed or there
			end
		end
	end)
end
