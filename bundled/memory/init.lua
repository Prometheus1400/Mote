return function(opts)
	local blocks = require("bundled.memory.blocks")(mote, opts)
	require("bundled.memory.manager").setup(mote, opts, blocks)
	require("bundled.memory.tools").setup(mote, opts, blocks)
	require("bundled.memory.guidance").setup(mote, opts)
	return true
end
