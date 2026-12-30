return function(opts)
	local blocks = require("./blocks.lua")(mote, opts)
	local runtime = { snapshot = nil, report = nil, session_id = nil }
	runtime.figures = require("./snapshot.lua")(mote, blocks)
	mote.extensions.export("status", runtime.figures.get)
	require("./footer.lua")(mote, opts, runtime.figures)
	runtime.inspect = require("./inspector.lua")(mote, opts, blocks, runtime)
	require("./manager.lua").setup(mote, opts, blocks, runtime)
	require("./tools.lua").setup(mote, opts, blocks, runtime)
	require("./guidance.lua").setup(mote, opts)
	mote.agent.register_reply_filter(require("./echo.lua"))
	return true
end
