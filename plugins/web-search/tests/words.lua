-- What each call of `web_search` says it does, in Mote's own rows. A look puts the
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

local QUERY = { query = "newest Rust" }

test(
	"a call says what was searched for and how many sources came",
	function()
		says("'mote.web-search'", {
			{ "web_search", QUERY },
			{
				"web_search",
				QUERY,
				"succeeded",
				"It is 1.99.\n\nSources:\n1. Notes: https://a.example/\n2. https://b.example/",
			},
			{ "web_search", QUERY, "failed", "no search" },
		}, {
			" · searching the web for newest Rust",
			" • searched the web for newest Rust · 2 sources",
			" × could not search the web for newest Rust",
		})
	end
)
