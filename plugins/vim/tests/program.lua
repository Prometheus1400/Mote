-- Vim in the built program. Lua that is busy would stop a test in the same
-- process too.

-- A command that keeps Lua busy until the test writes a file, or for 10 s.
local BUSY = [[{ name = "test.busy", setup = function()
	mote.commands.register("busy", function()
		local folder = mote.session.directory() .. "/"
		assert(io.open(folder .. "busy", "w")):close()
		local start = os.clock()
		while os.clock() - start < 10 do
			local done = io.open(folder .. "done")
			if done then return done:close() end
		end
		error("the test never let go")
	end)
end },]]

test("keys typed while Lua is busy keep their order and their mode", function()
	local p = launch({ plugins = "'mote.vim'", entries = BUSY })
	p:send("/busy")
	p:until_file("busy")
	p:write("one two three")
	p:press("escape")
	p:write("bcwfour")
	p:write_file("done", "")
	p:shows("one two four", "the test never let go")
	p:press("ctrl+c")
	p:quit()
end)
