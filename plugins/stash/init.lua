-- mote.stash: put the text in the composer aside, and take it back later. See
-- README.md for the options and types.lua for the types.

local restyle = require("bundled.look")

local OWNER = "mote.stash"
local RETRY_MS = 1000

local DEFAULTS = {
	key = "ctrl+shift+s",
	command = "stash",
	line = {
		label = "stash",
		separator = " · ",
		preview_columns = 96,
		tokens = { label = "accent", separator = "text.muted", preview = "text.muted" },
		render = nil,
	},
}

local function blank(text) return text == nil or not text:find("%S") end

return {
	setup = function(given)
		given = type(given) == "table" and given or {}
		local opts = restyle.merge(DEFAULTS, given)
		-- The footer item now: a look can restyle it or leave it out, and the
		-- user's options win.
		local function style()
			local line = restyle.options(mote, "mote.stash", { line = DEFAULTS.line }, { line = given.line }).line
			-- A table of the user's over a look's `false` has no defaults under it.
			return line and restyle.merge(DEFAULTS.line, line)
		end
		-- `stashed` is known once it was read or set.
		local stashed, known = nil, false
		-- The newest change and the newest one that needs no more saving.
		local revision, written, reported = 0, 0, false

		local function get()
			if not known then
				local record = mote.history.latest(OWNER, "draft")
				-- It may have been set while the history was read.
				if not known then
					stashed, known = record and record.entry.payload.draft or nil, true
				end
			end
			return stashed
		end

		-- Save the newest stash. Outside a tool call the history takes nothing while
		-- a turn runs, so this tries again until it does. Any other failure stays.
		local function save()
			if written >= revision then return end
			local this = revision
			local ok, err = pcall(mote.history.record_extension, "stash", { draft = stashed or false })
			local failure = not ok and mote.errors.of(err)
			local category = failure and failure.category
			if category == "busy" or category == "stale_turn" then
				mote.timers.after("save", RETRY_MS, save)
			elseif category ~= "cancelled" then
				written = math.max(written, this)
				if not ok and not reported then
					mote.ui.notify(
						"The stash is not saved: " .. (failure and failure.message or tostring(err)),
						{ level = "error" }
					)
				end
				reported = not ok
			end
		end

		local function set(text)
			if blank(text) then text = nil end
			if get() == text then return end
			stashed, revision = text, revision + 1
			save()
			mote.emit("line.changed", {})
			mote.emit("stash.changed", { present = stashed ~= nil })
		end

		-- Put `draft` aside and return what was there. Without either, nothing.
		local function swap(draft)
			local before = get()
			if not before and blank(draft) then return nil end
			set(draft)
			return before or ""
		end

		mote.on("turn_ended", function()
			if written < revision then mote.timers.after("save", 0, save) end
		end)

		-- The footer is drawn without the history, so it shows what is known by then.
		if opts.line then
			mote.ui.after("load", 0, function()
				if get() then mote.emit("line.changed", {}) end
			end)
		end

		if opts.key then
			mote.ui.register_action(
				"stash",
				function(ctx) return { draft = swap(ctx.draft) } end,
				{ scope = "global", shortcut = opts.key }
			)
		end

		if opts.command then
			local name = opts.command
			mote.commands.register({
				name = name,
				target = "frontend",
				description = ("Take the stashed text back with /%s pop, or discard it with /%s clear."):format(
					name,
					name
				),
				completions = function(ctx) return #ctx.arguments == 0 and { "pop", "clear" } or {} end,
				handler = function(ctx)
					if ctx.args == "pop" then
						local before = get()
						set(nil)
						return before
					elseif ctx.args == "clear" then
						set(nil)
						return nil
					end
					error(("use /%s pop or /%s clear"):format(name, name), 0)
				end,
			})
		end

		-- For whichever plugin draws the footer, such as mote.line.
		if opts.line ~= false then
			mote.extensions.export("line_items", function(ctx)
				if not stashed then return {} end
				local style = style()
				if not style then return {} end
				local tokens = style.tokens
				local preview = mote.ui.truncate_text(stashed:gsub("%s+", " "):gsub("^ ", ""), style.preview_columns)
				local item = {
					id = "draft",
					spans = {
						{ text = style.label, token = tokens.label },
						{ text = style.separator, token = tokens.separator },
						{ text = preview, token = tokens.preview },
					},
				}
				if style.render then
					item = style.render(stashed, ctx, item)
					if not item then return {} end
					if type(item) == "string" then item = { text = item } end
					item.id = "draft"
				end
				return { item }
			end)
		end

		mote.extensions.export("get", get)
		mote.extensions.export("set", set)
	end,
}
