return function(opts)
	local blocks = require("bundled.memory.blocks")(mote, opts)
	local runtime = { snapshot = nil, report = nil, session_id = nil }
	require("bundled.memory.manager").setup(mote, opts, blocks, runtime)
	require("bundled.memory.tools").setup(mote, opts, blocks, runtime)
	require("bundled.memory.guidance").setup(mote, opts)
	return true
end
