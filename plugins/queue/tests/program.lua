-- The queue in the built program, with real keys and a real screen.

test("a message is queued, steered and sent while the terminal changes size", function()
	local p = launch({ plugins = "'mote.queue'" })
	local first = p:reply_held("The start of an answer that is too long for a narrow terminal.\n\n", "The rest of it.")
	p:send("begin")
	p:shows("The start of an answer that is too long for a narrow terminal.")
	p:send("later")
	p:send("sooner")
	p:shows({ "queue later", "queue sooner" })
	p:press("up")
	p:shows("▸ queue sooner")
	p:press("enter")
	p:shows({ "steer sooner", "queue later" })
	p:press("escape")

	-- The terminal breaks the line inside a word, then Mote draws it anew.
	p:resize(50, 20)
	p:shows({ "too long for a\n", "narrow terminal.", "steer sooner", "queue later", "Write a message" })

	p:reply("Answered sooner.")
	p:reply("Answered later.")
	first:release()
	p:shows("Answered later.", { "steer sooner", "queue later" })
	eq(p:asked(), { "begin", "sooner", "later" })

	local at, all = 1, p:quit()
	for _, text in ipairs({
		"begin",
		"The start of an answer",
		"The rest of it.",
		"sooner",
		"Answered sooner.",
		"later",
		"Answered later.",
	}) do
		local from, to = all:find(text, at, true)
		if not from then error(("%s is not after the others in\n%s"):format(text, all)) end
		at = to + 1
	end
end)
