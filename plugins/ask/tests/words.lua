-- What each call of `ask` says it does, in Mote's own rows. A look puts the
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

local ONE = {
	questions = {
		{ question = "Which cache?", name = "Cache", options = { { label = "In memory" }, { label = "On disk" } } },
	},
}
local TWO = { questions = { { question = "Where to?", name = "Place" }, { question = "When?", name = "Time" } } }

test(
	"a call says what was asked and what the answer was",
	function()
		says("'mote.ask'", {
			{ "ask", ONE },
			{ "ask", ONE, "succeeded", "Cache: In memory" },
			{
				"ask",
				ONE,
				"succeeded",
				"The user closed the question without an answer. Go on if you can do so safely, or ask in your reply.",
			},
			{ "ask", TWO, "succeeded", "Place: Rome\nTime: May; June" },
			{ "ask", ONE, "failed", "nobody is at the terminal to answer" },
		}, {
			" · asking Which cache?",
			" • asked Which cache? · In memory",
			" • asked Which cache? · no answer",
			" • asked 2 questions · Place: Rome, Time: May; June",
			" × could not ask Which cache?",
		})
	end
)
