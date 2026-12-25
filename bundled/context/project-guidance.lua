-- Bundled project-instructions contributor (owner: bundled.project-guidance).
--
-- Independently replaceable: contributes the AGENTS.md texts discovered
-- by mote.discovery.discover (home first, then project root down to the
-- working directory), bounded and deduplicated by the Rust primitive;
-- this extension owns only the choice of what to contribute and in what
-- framing. The Rust primitives themselves are stateless.
--
-- The composed text is cached in this VM's Lua state, keyed by
-- directory; a VM rebuild (reload / session switch) starts empty.

---@class BundledProjectGuidanceContext
---@field directory string?

return {
	---@param _opts table?
	setup = function(_opts)
		---@type table<string, string|false>
		local cache = {}
		---@type fun(ctx: BundledProjectGuidanceContext?): string?
		local contribute = function(ctx)
			if mote.discovery == nil or mote.discovery.discover == nil then
				return nil
			end
			local directory = nil
			if ctx ~= nil then
				directory = ctx.directory
			end
			local key = directory or ""
			local hit = cache[key]
			if hit ~= nil then
				return hit or nil
			end
			---@type string[]
			local parts = {}
			local discovery = mote.discovery.discover(directory, "agents")
			for _, agent in ipairs(discovery and discovery.agents or {}) do
				if type(agent.text) == "string" and agent.text ~= "" then
					parts[#parts + 1] = agent.text
				end
			end
			if #parts == 0 then
				cache[key] = false
				return nil
			end
			local composed = "Project instructions:\n\n" .. table.concat(parts, "\n\n")
			cache[key] = composed
			return composed
		end
		mote.register_prompt_contributor(contribute)
	end,
}
