-- A look with a hook for each surface and its own tool groups, for tests of the
-- hooks themselves. `/look` removes it and puts it back.
local function look()
	mote.register_ui_composer({ prompt = "look> " })
	mote.register_ui_messages(function(ctx) return "look " .. tostring(ctx.role) end)
	mote.register_ui_tools(function(ctx) return "look " .. tostring(ctx.name) end)
	mote.register_ui_status(function() return "look footer" end)
	mote.register_ui_picker({ title = "look picker" })
	mote.register_ui_tool_group(function(ctx)
		local lines = {}
		for _, call in ipairs(ctx.calls) do
			local row = ("look %s %s %s"):format(call.name, call.status, call.argument)
			lines[#lines + 1] = { spans = mote.ui.truncate_spans({ { text = row, token = "accent" } }, ctx.width, true) }
			for _, child in ipairs(call.children) do lines[#lines + 1] = "look > " .. child.name end
			if call.output ~= "" then lines[#lines + 1] = "look: " .. call.output:match("[^\n]*") end
		end
		return { lines = lines }
	end)
end

return { setup = function()
	local on = true
	mote.ui.set_look(look)
	mote.register_command("look", function()
		on = not on
		mote.ui.set_look(on and look or nil)
	end)
end }
