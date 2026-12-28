-- What each call of `todo` says it does, in Mote's own rows. A look puts the
-- same words in its own style.

local function says(plugin, cases, wanted)
	local s = open({ plugins = plugin })
	local shown = {}
	for _, case in ipairs(cases) do
		for _, row in ipairs(s:group({ case }, { width = 100 })) do
			shown[#shown + 1] = (row:gsub("%s+$", ""))
		end
	end
	local all = "\n" .. table.concat(shown, "\n") .. "\n"
	for _, row in ipairs(wanted) do
		assert(all:find("\n" .. row .. "\n", 1, true), ("no row %q in%s"):format(row, all))
	end
	return all
end

local TICK = { done = { 1 }, start = { 2 } }
local TWO = "0 of 2 done\n1  open  Write tests\n2  open  Update docs"

test(
	"each change says what was done to the list",
	function()
		says("'mote.todo'", {
			{ "todo", TICK },
			{
				"todo",
				TICK,
				"succeeded",
				"1 of 3 done\n1  done  Read the parser\n2  now   Write tests\n3  open  Update docs",
			},
			{ "todo", { add = { "Write tests", "Update docs" } }, "succeeded", TWO },
			{ "todo", { start = { 1 } }, "succeeded", "0 of 2 done\n1  now   Write tests\n2  open  Update docs" },
			{ "todo", { remove = { 2 } }, "succeeded", "0 of 1 done\n1  now   Write tests" },
			{ "todo", {}, "succeeded", "0 of 1 done\n1  now   Write tests" },
			{ "todo", { done = { 9 } }, "failed", "there is no todo 9; call todo without arguments to see them" },
		}, {
			" · updating todos",
			" • finished Read the parser · now Write tests",
			" • added 2 todos",
			"   Update docs",
			" • started Write tests · 0 of 2 done",
			" • removed 1 todo · 0 of 1 done",
			" • read todos · 0 of 1 done",
			" × could not update todos",
		})
	end
)
