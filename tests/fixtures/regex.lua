local function rejects(call, value, message)
	local ok, err = pcall(call, value)
	assert(not ok, "expected regex error: " .. message)
	assert(tostring(err):find(message, 1, true), tostring(err))
end

return {
	setup = function()
		local compile = mote.regex.compile
		local is_ready = compile([[^ready on port \d+$]])
		assert(type(is_ready) == "function")

		mote.on("test.regex.match", function()
			assert(is_ready("ready on port 8080") == true)
			assert(is_ready("not ready on port 8080") == false)
			assert(is_ready("ready on port unknown") == false)
			assert(compile([[\p{Greek}+]])("letter: λ") == true)
			assert(compile("")("") == true)
		end)

		mote.on("test.regex.limits", function()
			local pattern = string.rep("é", 2048)
			assert(compile(pattern)(pattern))
			assert(compile("z$")(string.rep("a", 1024 * 1024 - 1) .. "z"))
			rejects(compile, "[", "unclosed character class")
			rejects(compile, [[\w{1000000}]], "exceeds size limit")
			rejects(compile, pattern .. "a", "pattern exceeds 4096 bytes")
			rejects(compile, 42, "pattern must be a string")
			rejects(compile, "\255", "pattern must be valid UTF-8")
			rejects(is_ready, string.rep("a", 1024 * 1024 + 1), "text exceeds 1048576 bytes")
			rejects(is_ready, 42, "text must be a string")
			rejects(is_ready, "\255", "text must be valid UTF-8")
		end)
	end,
}
