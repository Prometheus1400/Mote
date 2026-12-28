-- What `quiet` asks of Mote and of the other plugins: a painted composer
-- without a border, painted messages of the user, one row for routine calls,
-- and a footer under the composer.

local function start()
	return open({
		plugins = "'mote.line', 'mote.dashboard', 'mote.tools', { 'mote.ui.presets', opts = { preset = 'quiet' } }",
	})
end

local BAND = "message.userBackground"

test(
	"the composer is painted and inset, with no prompt and no border",
	function()
		eq(start():hook("composer", {}), {
			prompt = "",
			border = false,
			gap_above = 1,
			background = BAND,
			padding = { top = 1, right = 1, bottom = 1, left = 1 },
			menu_selected = "",
			menu_unselected = "",
			tokens = { menu_selected_label = "accent", menu_selected_detail = "text.secondary" },
		})
	end
)

test(
	"the picker marks the selected row",
	function()
		eq(start():hook("picker", { surface = "picker" }), {
			markers = { selected = "›" },
			tokens = { selected = "accent" },
		})
	end
)

test("a message of the user is painted, and a reply is indented", function()
	local s = start()
	local rows, spans = s:draw("messages", { role = "user" })
	eq(rows, { "" })
	eq({ spans[1].background, spans[1][1].token }, { BAND, "message.user" })
	eq(spans[1].padding, { top = 1, right = 1, bottom = 1, left = 1 })

	rows, spans = s:draw("messages", { role = "assistant" })
	eq(rows, { " " })
	eq({ spans[1].background, spans[1][1].token }, { nil, "message.assistant" })
	eq(spans[1].padding, { top = 0, right = 0, bottom = 0, left = 0 })
end)

test("a call by itself is one compact row", function()
	local rows, spans = start():draw("tools", {
		name = "shell",
		label = "shell",
		kind = "shell",
		server = "",
		status = "success",
		argument = "cargo test",
		summary = "ok",
		nested = true,
	})
	eq(#rows, 1)
	assert(rows[1]:find("▸ shell", 1, true) == 1, rows[1])
	eq({ spans[1].background, spans[1].padding.left }, { nil, 1 })
end)

test("the footer is under the composer and follows the session", function()
	local s = start()
	local t = s:terminal()
	t:shows({ "Write a message", "scripted" })
	local rows, spans = s:draw("status", {
		width = 100,
		cwd = "/work/mote",
		branch = "main",
		provider = "openai",
		model = "gpt-5",
		context_window = 200000,
		context_used = 50000,
		active = true,
		now_ms = 2000,
		queued_count = 1,
		phase = "running",
	})
	eq(#spans, 1)
	for _, text in ipairs({ "/work/mote", "on main", "openai", "gpt-5", "25% context", "0s", "1 queued" }) do
		has(rows[1], text)
	end
end)
