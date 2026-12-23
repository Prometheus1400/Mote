-- Bundled project-instructions contributor (owner: bundled.project-guidance).
--
-- Independently replaceable: contributes AGENTS.md texts (home first,
-- then project root down to the working directory) built from the Rust
-- primitives mote.context.home/project_dirs/read_text; this extension
-- owns only the choice of what to contribute and in what framing. The
-- project walk stops at the nearest .git ancestor (Rust-side), and
-- file reads are bounded there.
--
-- The composed text is cached in this VM's Lua state, keyed by
-- directory; a VM rebuild (reload / session switch) starts empty.
-- The Rust primitives themselves are stateless.

---@class BundledProjectGuidanceContext
---@field directory string?

return {
	---@param _opts table?
	setup = function(_opts)
		---@type table<string, string|false>
		local cache = {}
		---@type fun(ctx: BundledProjectGuidanceContext?): string?
		local contribute = function(ctx)
			if mote.context == nil then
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
			local function add(path)
				local text = mote.context.read_text(path)
				if type(text) == "string" and text ~= "" then
					parts[#parts + 1] = text
				end
			end
			if mote.context.project_dirs ~= nil and mote.context.read_text ~= nil then
				if mote.context.home ~= nil then
					local home = mote.context.home()
					if home ~= nil and home ~= "" then
						add(home .. "/AGENTS.md")
					end
				end
				for _, dir in ipairs(mote.context.project_dirs(directory) or {}) do
					add(dir .. "/AGENTS.md")
				end
			else
				return nil
			end
			if #parts == 0 then
				cache[key] = false
				return nil
			end
			local composed = "Project instructions:\n\n" .. table.concat(parts, "\n\n")
			cache[key] = composed
			return composed
		end
		mote.contribute(contribute)
	end,
}
