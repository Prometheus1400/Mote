-- What each call of `process` says it does, in Mote's own rows. A look puts the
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

local START = { action = "start", name = "web", command = "npm run dev" }

test(
	"each action says what it does and to which process",
	function()
		says("'mote.processes'", {
			{ "process", START },
			{ "process", START, "succeeded", "Process web (p1): running, pid 7.\nOutput:\nlistening on 80" },
			{ "process", START, "failed", "Process web (p1): failed with exit code 1, pid 7.\nOutput:\nport in use" },
			{ "process", { action = "stop", id = "p1" }, "succeeded", "Process web (p1): stopped." },
			{
				"process",
				{ action = "update", id = "p1", watches = { mode = "append", items = { { pattern = "ready" } } } },
				"succeeded",
				'Process web (p1): 1 active watches.\n"ready" · literal · both · once · turn',
			},
			{ "process", { action = "write", id = "p1", text = "y\n" }, "succeeded", "Sent to process web (p1)." },
			{ "process", { action = "output", id = "p9" }, "failed", "there is no process p9; use the list action" },
			{ "process", { action = "list" }, "succeeded", "p1  web  running, 4s  npm run dev" },
		}, {
			" · starting web · npm run dev",
			" • started web · npm run dev",
			"   listening on 80",
			" × could not start web · npm run dev",
			"   port in use",
			" • stopped web",
			" • updated watches on web · append",
			'   "ready" · literal · both · once · turn',
			' • wrote to web · "y"',
			" × could not read output of p9",
			" • listed 1 process",
		})
	end
)

test("a start that was stopped is not told as done", function()
	local s = open({ plugins = "'mote.processes'" })
	local shown = table.concat(s:group({ { "process", START, "cancelled", "" } }, { width = 100 }), "\n"):lower()
	lacks(shown, "started")
	has(shown, "web")
	eq(select(2, shown:gsub("npm run dev", "")), 1)
	assert(shown:find("cancelled", 1, true) or shown:find("interrupted", 1, true), shown)
end)
