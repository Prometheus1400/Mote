-- One block per call: a header, and under it what came back. `look` is the
-- `blocks` option of the plugin, complete.
return function(mote, kit, look)
	local tokens, words, result = look.tokens, look.words, look.result
	local BOLD = { bold = true }
	local span, line, concat = kit.span, kit.line, kit.concat

	local function mark_of(call)
		local token = tokens.mark
		if type(token) == "table" then token = token[kit.state(call)] end
		return span(look.mark, token or "text.muted")
	end

	local function is_file(call) return call.kind == "edit" or call.kind == "write" end

	-- The command or the code, on one row.
	local function command_of(call)
		if call.kind ~= "shell" and call.kind ~= "codemode" then return nil end
		for _, text in ipairs({ kit.clean(call.command), kit.clean(call.code) }) do
			if text ~= "" then return text end
		end
		return kit.argument(call)
	end

	local function name_of(call)
		local title = kit.title(call)
		if call.kind == "mcp" then
			local server = kit.clean(call.server)
			return server ~= "" and look.mcp:format(server, title) or title
		end
		-- Like the names given here, when the tool says how it reads.
		if look.header == "name" and kit.verb(call) then title = title:gsub("^%l", string.upper) end
		return look.names[call.kind] or title
	end

	-- `(argument rest)`, or nothing.
	local function parens(argument, rest, between)
		local inside = concat(
			{ span(argument, tokens.argument) },
			argument ~= "" and rest ~= "" and { span(between, tokens.muted) } or {},
			{ span(rest, tokens.muted) }
		)
		if #inside == 0 then return {} end
		return concat({ span("(", tokens.muted) }, inside, { span(")", tokens.muted) })
	end

	-- `Bash(cargo test)`
	local function name_header(call, width)
		local lead = { mark_of(call), span(name_of(call), tokens.name, BOLD) }
		local command = command_of(call)
		if command then
			return kit.fit(
				concat(lead, { span("(", tokens.muted), span(command, tokens.command), span(")", tokens.muted) }),
				width
			)
		end
		-- A described call says the rest in the row below.
		local argument, rest = kit.argument(call), kit.verb(call) and "" or kit.rest(call)
		-- With no argument, the rest is all that says what was called: cut it.
		if argument == "" then return kit.fit(concat(lead, parens("", rest, "")), width) end
		return kit.choose(width, concat(lead, parens(argument, rest, ", ")), concat(lead, parens(argument, "", "")))
	end

	-- `Ran cargo test`
	local function verb_header(call, width)
		local mark, state = mark_of(call), kit.state(call)
		local argument, rest = kit.argument(call), kit.rest(call)
		local described = kit.verb(call)
		if described then
			local short = concat(
				{ mark, span(described, tokens.verb, BOLD) },
				argument ~= "" and { span(" " .. argument, tokens.argument) } or {}
			)
			return kit.choose(
				width,
				concat(short, rest ~= "" and { span(" (" .. rest .. ")", tokens.muted) } or {}),
				short
			)
		end
		local verbs = look.verbs[call.kind] or look.verbs.generic
		local verb = verbs[state] or verbs.unresolved
		local code = call.kind == "shell" and state == "failed" and kit.exit_code(call)
		if code then verb = words.exited:format(code) end
		local lead = { mark, span(verb, tokens.verb, BOLD), span(" ", tokens.verb) }
		local command = command_of(call)
		if command then return kit.fit(concat(lead, { span(command, tokens.command) }), width) end
		if call.kind == "read" or is_file(call) then
			local path = concat(lead, { span(argument, tokens.argument) })
			if not kit.applied(call) then return kit.fit(path, width) end
			local function count(value) return tostring(math.floor(tonumber(value) or 0)) end
			return kit.choose(
				width,
				concat(path, {
					span(" (", tokens.muted),
					span("+" .. count(call.added), "diff.added"),
					span(" ", tokens.muted),
					span("-" .. count(call.removed), "diff.removed"),
					span(")", tokens.muted),
				}),
				path
			)
		end
		local name = { span(name_of(call), tokens.name, BOLD) }
		if argument == "" and rest ~= "" then return kit.fit(concat(lead, name, parens("", rest, "")), width) end
		local short = parens(argument, "", "")
		return kit.choose(
			width,
			concat(lead, name, parens(argument, rest, " ")),
			concat(lead, name, short),
			concat({ mark }, name, short),
			concat({ mark }, name)
		)
	end

	-- What a row under the header says about the call, its token, and whether
	-- the output follows.
	local function status_of(call)
		local state, rows, verb = kit.state(call), kit.output_rows(call), kit.verb(call)
		if verb then
			-- `Started web-dev (npm run dev)`: the tool's own words.
			local subject, rest = kit.argument(call), kit.rest(call)
			if subject ~= "" then verb = verb .. " " .. subject end
			if rest ~= "" and state ~= "running" then verb = verb .. " (" .. rest .. ")" end
		end
		if state == "running" then return (verb or words.running) .. words.more_to_come, tokens.muted, false end
		if state == "cancelled" then
			return is_file(call) and words.cancelled_edit or words.cancelled, tokens.output, false
		end
		if state == "unresolved" then return words.unresolved, tokens.muted, false end
		if state == "failed" then
			local text = verb or is_file(call) and words.failed_edit or words.failed
			if not verb and call.kind == "shell" then
				local code = kit.exit_code(call)
				text = code and words.exit:format(code) or words.failed_shell
			end
			return text, tokens.error, true
		end
		if verb then return verb, tokens.output, true end
		if call.kind == "read" then
			return words.read:format(kit.plural(tonumber(call.output_line_count) or #rows, "line")),
				tokens.output,
				false
		end
		if is_file(call) then
			local added, removed =
				kit.plural(tonumber(call.added) or 0, "line"), kit.plural(tonumber(call.removed) or 0, "line")
			if call.kind == "write" then return words.write:format(added, kit.argument(call)), tokens.output, false end
			return words.edit:format(added, removed), tokens.output, false
		end
		if #rows == 0 then return call.kind == "shell" and words.empty_shell or words.empty, tokens.muted, false end
		return nil, nil, true
	end

	local function block(call, width, expanded)
		local state = kit.state(call)
		local out = { line((look.header == "name" and name_header or verb_header)(call, width)) }
		local hint = expanded and "" or result.hint
		local function add(text, token)
			local lead = #out == 1 and result.first or result.rest
			out[#out + 1] = line(kit.fit({ span(lead, tokens.muted), span(text, token) }, width))
		end
		local function add_all(lines)
			for _, item in ipairs(lines) do
				out[#out + 1] = item
			end
		end
		local function add_output()
			local token = state == "failed" and tokens.failed_output or tokens.output
			local rows, limit, total =
				kit.output_rows(call), not expanded and result.rows or nil, kit.output_total(call)
			local head, tail, hidden
			if result.tail then
				head, tail, hidden = kit.head_tail(rows, limit, total, kit.output_tail(call))
			else
				head, hidden = kit.limit_rows(rows, limit, total)
			end
			for _, row in ipairs(head) do
				add(row, token)
			end
			if hidden > 0 then add(kit.more(hidden, hint), tokens.muted) end
			for _, row in ipairs(tail or {}) do
				add(row, token)
			end
		end
		local function add_diff()
			add_all(kit.diff_lines(call, width, result.rest, not expanded and result.diff_rows or nil, hint))
		end

		local applied = kit.applied(call) and not (result.status and kit.verb(call))
		if result.status then
			local text, token, output = status_of(call)
			if text then add(text, token) end
			if applied then
				add_diff()
			elseif output then
				add_output()
			end
		elseif is_file(call) then
			if applied then
				add_diff()
			elseif state ~= "running" then
				add(words.not_applied, tokens.output)
				if state == "failed" then add_output() end
			end
		else
			add_output()
		end
		local nested = kit.nested(call)
		if nested then
			add(nested, tokens.muted)
			add_all(kit.child_lines(call, width, result.child))
		end
		if expanded then add_all(kit.detail_lines(call.detail, result.rest, width)) end
		return out
	end

	-- Reads one after the other, as one block.
	local function explored(run, width)
		local verb = words.explored
		for _, call in ipairs(run) do
			if kit.state(call) == "running" then verb = words.exploring end
		end
		local out = { line(kit.fit({ mark_of(run[1]), span(verb, tokens.verb, BOLD) }, width)) }
		for index, call in ipairs(run) do
			out[index + 1] = line(kit.fit({
				span(index == 1 and result.first or result.rest, tokens.muted),
				span(words.explored_file, tokens.verb),
				span(kit.argument(call), tokens.argument),
			}, width))
		end
		return out
	end

	local function group(ctx)
		local width, expanded, out, run = kit.width(ctx.width), ctx.expanded == true, {}, {}
		local function add(lines)
			for _ = 1, #out > 0 and look.gap or 0 do
				out[#out + 1] = { type = "blank" }
			end
			for _, item in ipairs(lines) do
				out[#out + 1] = item
			end
		end
		local function flush()
			if #run > 0 then add(explored(run, width)) end
			run = {}
		end
		for _, call in ipairs(ctx.calls or {}) do
			local state = kit.state(call)
			if look.explored and call.kind == "read" and (state == "running" or state == "success") then
				run[#run + 1] = call
			else
				flush()
				add(block(call, width, expanded))
			end
		end
		flush()
		return out
	end

	-- A plugin's message to the agent, as if it were a call.
	local function message(shown, ctx)
		local width, failed = kit.width(ctx.width), shown.status == "failed"
		local mark = type(tokens.mark) == "table" and tokens.mark[shown.status] or tokens.mark
		mark = span(look.mark, type(mark) == "string" and mark or tokens.muted)
		local blank = span((" "):rep(mote.ui.display_width(look.mark)), tokens.muted)
		local out = {}
		for index, row in ipairs(kit.wrap(shown.title, width - mote.ui.display_width(look.mark))) do
			out[index] = line({
				index == 1 and mark or blank,
				span(row, failed and tokens.error or tokens.name),
			})
		end
		local room = width - math.max(mote.ui.display_width(result.first), mote.ui.display_width(result.rest))
		local rows = {}
		for _, text in ipairs(kit.output_rows({ output = shown.body })) do
			local fits = mote.ui.display_width(text) <= room
			for _, row in ipairs(fits and { text } or kit.wrap(text, room)) do
				rows[#rows + 1] = row
			end
		end
		local limit = not ctx.expanded and result.rows or #rows
		local first = shown.tail and math.max(1, #rows - limit + 1) or 1
		local last = math.min(#rows, first + limit - 1)
		local lead = result.first
		local function add(text, token)
			out[#out + 1] = line({ span(lead, tokens.muted), span(text, token) })
			lead = result.rest
		end
		local hidden = #rows - (last - first + 1)
		if hidden > 0 and shown.tail then add(kit.more(hidden, result.hint), tokens.muted) end
		for index = first, last do
			add(rows[index], tokens.output)
		end
		if hidden > 0 and not shown.tail then add(kit.more(hidden, result.hint), tokens.muted) end
		return out
	end

	return {
		group = group,
		message = message,
		single = function(call) return block(call, 240, false) end,
	}
end
