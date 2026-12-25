local M = {}

function M.setup(mote, _opts)
	mote.register_prompt_contributor(function()
		return table.concat({
			"Reversible memory tools:",
			"- compress({ranges={{first, last, topic, summary, block_id?}, ...}}): summarize completed, unprotected history ranges. Include the requested fields as named keys; block_id is optional when revising an existing block.",
			"- decompress({block_id, full?, first?, last?}): return original evidence from a memory block; narrow first/last when needed. This does not remove the block.",
			"- search_context({query, limit?}): search retained history and folded originals.",
			"- acp_status({}): inspect memory blocks and context budget.",
			"Keep the active request and recent work verbatim. Compress only completed ranges and use returned block IDs for later recall.",
		}, "\n")
	end)
end

return M
