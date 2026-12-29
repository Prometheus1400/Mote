-- Text that tries to drive the terminal, in every field of a row that each look
-- draws.

for _, look in ipairs({ "mote", "codex", "claude-code", "mote-minimal" }) do
	test(look .. " can't be used to control the terminal", function()
		local s = open({
			plugins = ("'mote.line', 'mote.dashboard', 'mote.tools', { 'mote.ui.presets', opts = { preset = '%s' } }"):format(
				look
			),
		})
		s:check_escapes()
	end)
end
