-- What each call of `agent` says it does, in Mote's own rows. A look puts the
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

local REVIEW = { action = "start", agent = "reviewer", task = "Check it", title = "Check the diff" }
local WAITING = { action = "start", agent = "reviewer", task = "Check it", title = "Check the diff", wait = true }

test(
	"each action says which agent and what for",
	function()
		says("'mote.subagents'", {
			{ "agent", WAITING },
			{
				"agent",
				WAITING,
				"succeeded",
				"Agent reviewer (a1) finished after 9s: Check the diff\n\nOne bug in web.rs",
			},
			{
				"agent",
				REVIEW,
				"succeeded",
				"Agent reviewer (a1) started: Check the diff\nYou get a message with its answer.",
			},
			{ "agent", REVIEW, "failed", "there is no agent reviewer; there is: general" },
			{
				"agent",
				{ action = "message", id = "a1", text = "also web.rs" },
				"succeeded",
				"Agent reviewer (a1) reads this at its next step.",
			},
			{
				"agent",
				{ action = "output", id = "a1" },
				"succeeded",
				"Agent reviewer (a1): finished, 9s, Check the diff\nAnswer:\nOne bug in web.rs",
			},
			{ "agent", { action = "stop", id = "a1" }, "succeeded", "Agent reviewer (a1): stopped." },
			{ "agent", { action = "list" }, "succeeded", "a1  reviewer  running, 4s  Check the diff" },
		}, {
			" · asking reviewer · Check the diff",
			" • asked reviewer · Check the diff",
			"   One bug in web.rs",
			" • started reviewer · Check the diff",
			" × could not start reviewer · Check the diff",
			" • told reviewer · also web.rs",
			" • read output of reviewer",
			" • stopped reviewer",
			" • listed 1 agent",
		})
	end
)
