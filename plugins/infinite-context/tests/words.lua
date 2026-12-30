-- What each call of `infinite_context_*` says it does, in Mote's own rows. A look puts the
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

local FOLD = { ranges = { { first = 1, last = 9, topic = "retry fix", summary = "s" } } }

test(
	"each tool says what it did to the context",
	function()
		says("'mote.infinite-context'", {
			{ "infinite_context_compress", FOLD },
			{
				"infinite_context_compress",
				FOLD,
				"succeeded",
				"Compressed blocks: 1 of 1. Estimated savings: 580 tokens.\nb1 [1–9] retry fix",
			},
			{
				"infinite_context_compress",
				{ ranges = { FOLD.ranges[1], { first = 13, last = 18, summary = "t" } } },
				"succeeded",
				"Compressed blocks: 1 of 2. Estimated savings: 580 tokens.\nb1 [1–9] retry fix\nSkipped:\n13–18: protected",
			},
			{ "infinite_context_compress", FOLD, "succeeded", "Nothing folded: already folded" },
			{ "infinite_context_compress", FOLD, "succeeded", "Compression failed: overlaps b1" },
			{
				"infinite_context_recall",
				{ block_id = "b1" },
				"succeeded",
				"Evidence page offset=0; items=1; total_items=3\nposition 1 (user): hi",
			},
			{
				"infinite_context_search",
				{ query = "retry" },
				"succeeded",
				"Search results:\nposition 4, block b1\nretry twice",
			},
			{
				"infinite_context_status",
				{},
				"succeeded",
				"Infinite context status: scope=uncompressed; view=ranges\nBudget: a\nb\nc",
			},
			{
				"infinite_context_cache",
				{},
				"succeeded",
				"Cache report: partial=false input=10 cached=9 output=1 hit_pct=90.0 new=1 repay=0 unknown=0\nx",
			},
		}, {
			" · folding 1 range · retry fix",
			" • folded 1 range · saved ≈580 · retry fix",
			" • folded 1 of 2 ranges · saved ≈580",
			"   13–18: protected",
			" • skipped folding",
			"   Nothing folded: already folded",
			" • could not fold 1 range · retry fix",
			"   Compression failed: overlaps b1",
			" • recalled block b1 · 1 of 3 items",
			" • searched infinite-context for retry · 1 match",
			" • checked infinite-context",
			" • checked the infinite-context cache · 90% cached",
		})
	end
)
