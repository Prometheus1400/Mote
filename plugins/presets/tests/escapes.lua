-- Text that tries to drive the terminal, in every field of a row that each look
-- draws.

for _, look in ipairs({ "mote", "quiet", "codex", "claude-code", "mote-minimal" }) do
	test(look .. " can't be used to control the terminal", function()
		local s = open({
			plugins = ("'mote.line', 'mote.dashboard', 'mote.tools', { 'mote.ui.presets', opts = { preset = '%s' } }"):format(
				look
			),
		})
		-- The one row of quiet doesn't say what a call was about.
		s:check_escapes(look == "quiet" and { "argument", "path" } or nil)
	end)
end
