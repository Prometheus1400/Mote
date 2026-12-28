-- What a new session shows, by itself, with options and in each look.

local function starts(opts, more)
	local s = open({
		plugins = ("{ 'mote.dashboard', opts = %s }%s"):format(opts or "{}", more and ", " .. more or ""),
		init = [[NEWS = { name = "me.news", setup = function()
			mote.extensions.export("dashboard_items", function() return {
				{ id = "latest", label = "latest news", text = "it works" },
				{ id = "list", rows = { "one", { text = "two", token = "accent" } } },
			} end)
		end }]],
		entries = "NEWS,",
	})
	return s:terminal(), s
end

test("it lines up the facts, takes items of other plugins, and goes away", function()
	local t, s = starts()
	t:shows({
		"Mote ",
		"cwd          ",
		"model        scripted",
		"latest news  it works",
		"one",
		"two",
		"/help commands",
	})
	s:expect_answers(1)
	t:send("hello")
	t:hides("latest news")
	t:printed("ok")
end)

test("the user chooses the rows and the words", function()
	local t = starts([[{
		rows = { "logo", "title", "", function() return "a row of mine" end, "me.news/latest", "hints", "cwd" },
		logo = { "( o )" }, title = "Workshop", version = false,
		hints = { { "/todo", "what is left" }, { "/login", "sign in", when = "no_model" } }, stacked = true,
		items = { cwd = false, ["me.news/latest"] = { label = "News", render = function(row) return { text = row.spans[1].text:upper() } end } },
		frame = { border = { "+", "-", "+", "|", "+", "+" } },
	}]])
	t:shows({ "| ( o )", "| Workshop", "| a row of mine", "| News  IT WORKS", "| /todo what is left", "+--" }, "cwd")
	t:hides("sign in")
end)

for look, wanted in pairs({
	mote = "Mote ",
	quiet = "Mote ",
	codex = "│ >_ Mote (v",
	["claude-code"] = "│ ✻ Welcome to Mote",
}) do
	test("the look " .. look .. " has a dashboard of its own", function()
		local t = starts("{}", ("{ 'mote.ui.presets', opts = { preset = '%s' } }"):format(look))
		t:shows({ wanted, "scripted", "it works" })
	end)
end

test("a plugin that fails is named, and the rest is there", function()
	local s = open({
		plugins = "'mote.dashboard'",
		init = [[BAD = { name = "me.bad", setup = function()
			mote.extensions.export("dashboard_items", function() error("no news", 0) end)
		end }]],
		entries = "BAD,",
	})
	s:terminal():shows({ "Mote ", "me.bad: no news" })
end)

test("it shows the facts and a hint that fits", function()
	local s = open({ plugins = "'mote.dashboard'" })
	local function rows(width, model)
		return (
			s:draw("startup", {
				width = width,
				height = 24,
				version = "1.2",
				cwd = "~/mote",
				model = model,
				provider = model and "fixture",
			})
		)
	end
	eq(rows(40, "scripted"), {
		"Mote 1.2",
		"cwd    ~/mote",
		"model  scripted · fixture",
		"/model choose model   /help commands",
	})
	local narrow = rows(24, "scripted")
	eq({ narrow[4], narrow[5] }, { "/model choose model", "/help commands" })
	for _, row in ipairs(narrow) do
		assert(utf8.len(row) <= 24, row)
	end
	local without = rows(24)
	eq({ without[3], without[4], without[5] }, { "model  none connected", "/login connect a model", "/help commands" })
end)
