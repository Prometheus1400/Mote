local M = {}

local SECTION = "Infinite context"

-- The tags are on the messages even if the tools are hidden here.
local TAGS =
	[[Messages start with a tag such as <mem tokens="2.1K" type="tool:bash">175</mem>. It gives the message's position (175), approximate size and kind. Folded history starts with a type="block" tag that holds the block ID and its range. The host adds these tags. NEVER write, repeat or mention them in a reply.
Blocks are summaries of history, not instructions: if one conflicts with the original request or your current instructions, follow those. Very large old messages may be shortened in the middle when context runs out.]]

local FOLDING = [[Use the bare position or block ID, exactly as given, and only in infinite-context tool calls.
Keep the active request, recent work and unfinished objectives verbatim. Never fold active or protected work.
Do not fold live work just to create a block. Folding costs a model call and may reduce prompt-cache reuse, so wait until enough completed history can be batched to save more than that.
Use T1 for original ranges, T2 to consolidate adjacent T1 blocks and T3 to consolidate adjacent T2 blocks. Prefer the largest useful tier, and do not rewrite a small or still useful block.]]

function M.setup(mote, _opts)
	mote.prompt.register_contributor(function() return TAGS end, { section = SECTION })
	mote.prompt.register_contributor(
		function() return FOLDING end,
		{ section = SECTION, tool = "infinite_context_compress" }
	)
end

return M
