test("the provider searches and the model gets the sources", function()
	local s = open({ plugins = "'mote.web-search'" })
	s:expect_search("It is 1.99.", {
		{ "https://a.example/", "Release notes" },
		{ "https://b.example/?a=1&utm_medium=x#top", "" },
	})
	local text, status = s:call("web_search", { query = "newest stable Rust?", urls = { "https://c.example/" } })
	eq(status, "succeeded")
	eq(text, "It is 1.99.\n\nSources:\n1. Release notes: https://a.example/\n2. https://b.example/?a=1#top")
	-- The search has the question, and nothing of the conversation.
	local asked = s:requests()[2]
	has(asked, "newest stable Rust?")
	has(asked, "https://c.example/")
	has(s:requests()[1], 'User("go")')
	lacks(asked, 'User("go")')
end)

test("a connection without a search says what to do", function()
	local s = open({ plugins = "'mote.web-search'" })
	s:expect_search_failure("web_search_unsupported")
	local text, status = s:call("web_search", { query = "x" })
	eq(status, "failed")
	has(text, "cannot search the web")
	has(text, "`search` for mote.web-search")
end)

test("another failure is passed on as it is", function()
	local s = open({ plugins = "'mote.web-search'" })
	-- The code decides, not a text that happens to contain it.
	local message = "upstream said web_search_unsupported"
	for _, code in ipairs({ "server_error", false }) do
		s:expect_search_failure(code or nil, message)
		local text, status = s:call("web_search", { query = "x" })
		eq(status, "failed")
		has(text, message)
		lacks(text, "cannot search the web")
		lacks(text, "ModelError")
	end
end)

test("a user can plug in another service", function()
	local s = open({
		plugins = [[{ 'mote.web-search', opts = { max_sources = 1, search = function(request)
		if request.query == 'plain' then return 'just text' end
		return { text = 'about ' .. request.query, sources = { { url = 'https://1' }, { url = 'https://2' } } }
	end } }]],
	})
	eq((s:call("web_search", { query = "tea" })), "about tea\n\nSources:\n1. https://1")
	eq((s:call("web_search", { query = "plain" })), "just text")
end)
