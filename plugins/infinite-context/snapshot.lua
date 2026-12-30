-- The newest figures of `blocks.accounting` and of the last request, kept so
-- that drawing them reads no history. `infinite-context.changed` says that they
-- differ from before.
-- A change of session restarts the plugin, so they are of the open one.
-- `peek` reads nothing, `get` reads history if nothing is kept yet.
return function(mote, blocks)
	local current
	-- What only the preparation of a request knows: its figures, and the state
	-- of the manager.
	local request, state = {}, nil

	local function copy(figures)
		local out = {}
		for key, value in pairs(figures) do
			out[key] = value
		end
		return out
	end

	local function differs(before, now)
		if not before then return true end
		for key, value in pairs(now) do
			if before[key] ~= value then return true end
		end
		for key in pairs(before) do
			if now[key] == nil then return true end
		end
		return false
	end

	local function refresh(of_request, of_manager)
		if of_request then
			request, state = of_request, of_manager
		end
		local ok, figures = pcall(blocks.accounting, state)
		-- Some callbacks cannot read history. What is kept stays.
		if not ok then return { unavailable = tostring(figures) } end
		for key, value in pairs(request) do
			figures[key] = value
		end
		if differs(current, figures) then
			current = figures
			mote.emit("infinite-context.changed", copy(figures))
		end
		return copy(current)
	end

	local function peek() return current and copy(current) end

	local function get() return peek() or refresh() end

	-- Mote saves a compaction after it is drafted and tells no one, so what is
	-- kept is dropped. The next request, fold or question computes it again.
	local function compacting()
		current, request, state = nil, {}, nil
		mote.emit("line.changed", {})
	end

	return { refresh = refresh, peek = peek, get = get, compacting = compacting }
end
