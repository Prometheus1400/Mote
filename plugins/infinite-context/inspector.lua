-- What `/infinite-context` opens: a list with a tab each for the figures, the
-- folds and the cache. It reads history and asks no model.
local restyle = require("bundled.look")
local presentation = require("./presentation.lua")
local projection = require("./projection.lua")

-- Records on a page of a fold's originals, and the most of one that is shown.
local PAGE, SHOWN_BYTES = 20, 4000

local DEFAULTS = {
	title = "Infinite context",
	preview_rows = 12,
	tabs = { overview = "Overview", blocks = "Blocks", cache = "Cache" },
	labels = {
		folded = "Folded",
		window = "Window",
		backlog = "Could be folded",
		cut = "Shortened",
		reminder = "Reminder",
		summary = "Summary",
		next_page = "Next page",
		previous_page = "Previous page",
		back = "Back",
		cached = "Input from cache",
		repaid = "Paid again after folds",
	},
	empty = { blocks = "nothing folded yet", cache = "no cache figures in this run yet" },
	style = nil,
}

return function(mote, opts, blocks, runtime)
	-- The options now: a look can offer some, and the user's win.
	local function options()
		local given = restyle.options(
			mote,
			"mote.infinite-context",
			{ inspector = DEFAULTS },
			{ inspector = opts.inspector }
		)
		return restyle.merge(DEFAULTS, given.inspector or {})
	end

	local function size(tokens) return "≈" .. projection.size_label(tokens) end
	local function percent(share) return math.floor(share * 100) .. "%" end

	local function head(text, bytes)
		if #text <= bytes then return text end
		while bytes > 0 and (text:byte(bytes + 1) or 0) >= 0x80 and (text:byte(bytes + 1) or 0) < 0xC0 do
			bytes = bytes - 1
		end
		return text:sub(1, bytes) .. "\n…"
	end

	local function overview(look)
		local now, labels = runtime.figures.refresh(), look.labels
		if now.unavailable then
			return { { title = labels.folded, detail = "unavailable", preview = now.unavailable } }
		end
		local rows = {
			{
				title = labels.folded,
				detail = now.folds == 0 and "nothing yet" or percent(now.coverage) .. " of the conversation",
				preview = (
					now.folds == 0 and ""
					or string.format(
						"%s of originals are now %s of summaries, %s smaller.\n",
						size(now.original_tokens),
						size(now.summary_tokens),
						percent(now.reduction)
					)
				)
					.. "Unfolded history "
					.. size(now.unfolded_tokens)
					.. ".\nEstimates of messages, without the system prompt and tools.",
			},
		}
		if now.window_tokens then
			rows[#rows + 1] = {
				title = labels.window,
				detail = percent(now.used_tokens / now.window_tokens),
				preview = "The last request took " .. size(now.used_tokens) .. " of " .. size(now.window_tokens) .. ".",
			}
		end
		rows[#rows + 1] = {
			title = labels.backlog,
			detail = size(now.backlog_tokens),
			preview = "Finished work that a fold could take now.",
		}
		rows[#rows + 1] = {
			title = labels.cut,
			detail = now.cut_messages == 0 and "none" or now.cut_messages .. " messages",
			preview = "Messages sent short to fit the window. History keeps the full text.",
		}
		rows[#rows + 1] = {
			title = labels.reminder,
			detail = now.reminder or "none",
			preview = now.reminder == "paused"
					and "Suggestions to fold are paused: they were ignored, or folding kept failing."
				or "A suggestion to fold that the model has not answered shows here.",
		}
		return rows
	end

	local function block_rows(look)
		local data = blocks.load()
		local rows = mote.json.array()
		local function add(block, depth)
			local summary = projection.block_message(mote, blocks, block)
			rows[#rows + 1] = {
				title = ("  "):rep(depth) .. block.id .. " " .. (block.topic or ""),
				detail = string.format(
					"%d–%d · %s → %s",
					block.first,
					block.last,
					size(blocks.original_tokens(block)),
					size(mote.tokens.estimate_message(summary))
				),
				preview = block.summary,
				value = block.id,
			}
			for _, child in ipairs(block.children or {}) do
				add(child, depth + 1)
			end
		end
		for _, block in ipairs(data and data.blocks or {}) do
			add(block, 0)
		end
		if not rows[1] then rows[1] = { title = look.empty.blocks, disabled = look.empty.blocks } end
		return rows
	end

	local function find(list, id)
		for _, block in ipairs(list or {}) do
			if block.id == id then return block end
			local inner = find(block.children, id)
			if inner then return inner end
		end
	end

	local open

	-- One fold: its summary, and a page of what it stands for.
	local function open_block(id, page)
		local look, data = options(), blocks.load()
		local block = find(data and data.blocks, id)
		if not block then return open(2) end
		local labels = look.labels
		local from = block.first + (page - 1) * PAGE
		local to = math.min(block.last, from + PAGE - 1)
		local rows = { { title = labels.summary, preview = block.summary } }
		for _, record in ipairs(presentation.conversation(mote.history.read(from, to))) do
			local entry = record.entry
			if entry and entry.kind ~= "extension" then
				local text = presentation.record(mote, record, false):gsub("^position %d+ %(%a+%): ", "")
				rows[#rows + 1] = {
					title = record.pos .. " " .. entry.kind,
					detail = size(blocks.token_cost(record)),
					preview = head(text, SHOWN_BYTES),
				}
			end
		end
		if to < block.last then rows[#rows + 1] = { title = labels.next_page, value = { page = page + 1 } } end
		if page > 1 then rows[#rows + 1] = { title = labels.previous_page, value = { page = page - 1 } } end
		rows[#rows + 1] = { title = labels.back, value = { back = true } }
		mote.ui.pick({
			title = id .. " " .. (block.topic or ""),
			preview_rows = look.preview_rows,
			style = look.style,
			rows = rows,
			on_choose = function(row)
				local value = row.value or {}
				if value.back then
					open(2)
				elseif value.page then
					open_block(id, value.page)
				end
			end,
		})
	end

	local function cache_rows(look)
		local rows = mote.json.array()
		local report = type(runtime.report) == "function" and runtime.report() or { input = 0, folds = {} }
		local labels = look.labels
		local note = "Shares of tokens the provider reported. Costs are relative, not money."
			.. (report.partial and "\nThis is partial: not all of the session could be counted." or "")
		if report.input > 0 then
			rows[#rows + 1] = {
				title = labels.cached,
				detail = math.floor(report.hit_pct) .. "%",
				preview = string.format("%s of %s input.\n%s", size(report.cached), size(report.input), note),
			}
			rows[#rows + 1] = {
				title = labels.repaid,
				detail = size(report.repay),
				preview = "Input that was read anew because a fold changed the start of a request.\n" .. note,
			}
		end
		for _, fold in ipairs(report.folds) do
			rows[#rows + 1] = {
				title = string.format("Fold of %s–%s", fold.first or "?", fold.last or "?"),
				detail = string.format("saved %s · paid again %s", size(fold.saved or 0), size(fold.repay or 0)),
				preview = string.format(
					"Attribution: %s. Pays for itself after %s requests.%s\n%s",
					fold.attribution,
					fold.break_even and math.ceil(fold.break_even) or "an unknown number of",
					fold.paid_back == nil and "" or fold.paid_back and " It has." or " It has not yet.",
					note
				),
			}
		end
		if not rows[1] then rows[1] = { title = look.empty.cache, disabled = look.empty.cache } end
		return rows
	end

	function open(tab)
		local look = options()
		local titles = look.tabs
		mote.ui.pick({
			title = look.title,
			preview_rows = look.preview_rows,
			style = look.style,
			tab = tab,
			tabs = {
				{ title = titles.overview, rows = function() return overview(look) end },
				{ title = titles.blocks, rows = function() return block_rows(look) end },
				{ title = titles.cache, rows = function() return cache_rows(look) end },
			},
			on_choose = function(row)
				if type(row.value) == "string" then open_block(row.value, 1) end
			end,
		})
	end

	return open
end
