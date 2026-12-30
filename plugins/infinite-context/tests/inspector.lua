-- The list that /infinite-context opens.

local ALL = "preserve_recent_messages = 0, preserve_recent_tokens = 0, min_range_chars = 0, min_summary_chars = 0"

local function folded(opts)
	local s = open({
		plugins = "{ 'mote.infinite-context', opts = { " .. (opts or ALL) .. " } }",
		files = { ["a.txt"] = ("first evidence "):rep(100) },
	})
	s:expect_call("read", { path = "a.txt" })
	s:turn("Read it")
	s:call(
		"infinite_context_compress",
		{ ranges = { { first = 1, last = 4, topic = "evidence", summary = "The evidence was read." } } }
	)
	return s, s:terminal()
end

local function inspect(t)
	t:send("/infinite-context")
	t:shows("Overview")
end

test("the figures, the folds and their originals can be looked at, and nothing changes", function()
	local s, t = folded()
	local through, asked = s:through(), #s:requests()
	inspect(t)
	t:shows("of the conversation")
	t:press("tab")
	t:shows("b1 evidence")
	t:shows("The evidence was read.")
	t:press("enter")
	t:shows("1 user")
	t:press("down")
	t:shows("Read it")
	t:press("escape")
	t:hides("1 user")
	t:handled()
	eq({ s:through(), #s:requests() }, { through, asked })
end)

test("the cache has its own tab", function()
	local s, t = folded()
	inspect(t)
	t:press("tab")
	t:shows("b1 evidence")
	t:press("tab")
	t:shows("Fold of 1–4")
end)

test("what the provider read from its cache is on the cache tab", function()
	local s = open({ plugins = "'mote.infinite-context'" })
	s:expect({ text = "one", usage = { input_tokens = 20000, cached_tokens = 15000, output_tokens = 10 } })
	s:run("first")
	s:turn("second")
	local t = s:terminal()
	inspect(t)
	t:press("tab")
	t:shows("nothing folded yet")
	t:press("tab")
	t:shows("Input from cache")
end)

test("the list takes other words", function()
	local _, t = folded(ALL .. ", inspector = { title = 'Folds so far', labels = { folded = 'Held' } }")
	t:send("/infinite-context")
	t:shows("Folds so far")
	t:shows("Held")
end)
