-- mote.tools: how tool calls and notices look in the transcript. See README.md
-- for the options and types.lua for the types.

local make_kit = require("./kit.lua")
local make_blocks = require("./blocks.lua")
local make_summary = require("./summary.lua")

local function verbs(running, success, failed, cancelled, unresolved)
	return { running = running, success = success, failed = failed, cancelled = cancelled, unresolved = unresolved }
end

local DEFAULTS = {
	layout = "native",
	blocks = {
		header = "verb",
		mark = "• ",
		gap = 1,
		names = {},
		mcp = "%s.%s",
		verbs = {
			shell = verbs("Running", "Ran", "Failed", "Cancelled", "Ran"),
			codemode = verbs("Running", "Ran", "Failed", "Cancelled", "Ran"),
			read = verbs("Reading", "Read", "Read failed", "Cancelled read", "Read"),
			edit = verbs("Editing", "Edited", "Edit failed", "Cancelled edit", "Edit unresolved"),
			write = verbs("Writing", "Wrote", "Write failed", "Cancelled write", "Write unresolved"),
			generic = verbs("Calling", "Called", "Call failed", "Cancelled call", "Call unresolved"),
		},
		explored = true,
		result = { first = "  └ ", rest = "    ", child = "    └ ", rows = 5, tail = true, diff_rows = 8, status = false, hint = "" },
		words = {
			exited = "Exited (status %d)", not_applied = "not applied",
			explored = "Explored", exploring = "Exploring", explored_file = "Read ",
			running = "Running", more_to_come = "…", unresolved = "Unresolved",
			cancelled = "Cancelled", cancelled_edit = "Cancelled; not applied",
			failed = "Error: failed", failed_shell = "Error", failed_edit = "Error; not applied", exit = "Error: exit %d",
			read = "Read %s", edit = "Added %s, removed %s", write = "Wrote %s to %s",
			empty = "Done", empty_shell = "(No output)",
		},
		tokens = {
			mark = "text.muted", verb = "text.primary", name = "tool.name", command = "text.primary",
			argument = "tool.argument", output = "text.secondary", failed_output = "text.primary",
			error = "tool.error", muted = "text.muted",
		},
	},
	summary = {
		icons = {
			shell = "\u{e795}", read = "\u{f0219}", edit = "\u{f03eb}", write = "\u{f0752}", codemode = "\u{f031e}",
			skill = "\u{f00ba}", other = "\u{f013}", failed = "\u{f0156}",
		},
		tokens = {
			shell = "tool.shell", read = "tool.read", edit = "tool.edit", write = "tool.write", codemode = "tool.codemode",
			other = "tool.read",
		},
		layouts = { edit = "one", write = "one", shell = "one_if_alone", codemode = "one_if_alone" },
		diff_rows = 8,
		code_rows = 5,
		command_rows = 2,
		output_rows = 5,
		duration = true,
		done_todos = false,
	},
	notices = false,
	render = nil,
}

local KINDS = { shell = true, read = true, edit = true, write = true, codemode = true }

-- The user's options over the defaults, one table level at a time.
local function with_defaults(defaults, given)
	if type(defaults) ~= "table" or type(given) ~= "table" then
		if given == nil then return defaults end
		return given
	end
	local out = {}
	for key, value in pairs(given) do out[key] = value end
	for key, value in pairs(defaults) do out[key] = with_defaults(value, given[key]) end
	return out
end

return {
	setup = function(given)
		local kit = make_kit(mote)

		-- The options now: a look can offer some, and the user's win.
		local function style()
			local out, owners = DEFAULTS, {}
			for owner, exports in pairs(mote.extensions.exports()) do
				if type(exports.tools_options) == "function" then owners[#owners + 1] = owner end
			end
			table.sort(owners)
			for _, owner in ipairs(owners) do
				out = with_defaults(out, mote.extensions.get(owner, "tools_options")())
			end
			return with_defaults(out, given)
		end

		-- What draws them, or nil for Mote itself.
		local function layout(look)
			if look.layout == "blocks" then return make_blocks(mote, kit, look.blocks) end
			if look.layout == "summary" then return make_summary(mote, kit, look.summary) end
		end

		mote.register_ui_tool_group(function(ctx)
			local look = style()
			local drawing = layout(look)
			local lines = drawing and drawing.group(ctx)
			if look.render then return look.render(ctx, lines) end
			return lines
		end)

		-- One call by itself, where a tool draws its own details.
		mote.register_ui_tools(function(ctx)
			local drawing = layout(style())
			if not drawing then return nil end
			local call = { status = ctx.status, argument = ctx.argument, summary = ctx.summary, nested = ctx.nested, exit = ctx.exit }
			call.name, call.kind = ctx.name or "", KINDS[ctx.name] and ctx.name or "generic"
			call.label = ctx.label or call.name
			-- A tool that describes its calls gives the rest as `summary`.
			if type(ctx.verb) == "string" and ctx.verb ~= "" then call.verb, call.arguments = ctx.verb, ctx.summary end
			return drawing.single(call)
		end)

		mote.register_ui_notice(function(notice, ctx)
			local look = style().notices
			if not look then return nil end
			local kind = look[notice.level] or look.info
			local width, lead, out = kit.width(ctx.width), kind.mark, {}
			-- Rows start at the wider of the two, so that every one fits.
			local room = width - math.max(mote.ui.display_width(kind.mark), mote.ui.display_width(look.rest))
			for text in tostring(notice.text):gmatch("[^\n]*") do
				for _, row in ipairs(kit.wrap(text, room)) do
					out[#out + 1] = kit.line(kit.fit({ kit.span(lead, kind.token), kit.span(row, kind.text) }, width))
					lead = look.rest
				end
			end
			return { lines = out }
		end)
	end,
}
