-- A change that the session does not take at once. The session is a scripted
-- one that refuses saves.

local function add(title) return { add = { title } } end

test("a busy session gets the newest state once it is free", function()
	local plugin = bare("todo")
	plugin:refuse({ "busy", "busy", "stale_turn" })
	plugin:call("change", add("first"))
	plugin:call("change", add("second"))
	eq(#plugin:tried(), 2)
	plugin:sleep(1500)
	eq(#plugin:tried(), 1, "one retry for both")
	plugin:sleep(1500)
	local tried = plugin:tried()
	eq(#tried, 1, "saved once")
	assert(tried[1]:find("second", 1, true), tried[1])
	eq(#plugin:notices(), 0)
end)

test("a failure that stays is reported once and not tried again", function()
	local plugin = bare("todo")
	plugin:refuse({ "disk full", "disk full" })
	plugin:call("change", add("first"))
	plugin:sleep(1500)
	eq(#plugin:tried(), 1)
	local notices = plugin:notices()
	eq(#notices, 1)
	assert(notices[1]:find("save failed: disk full", 1, true), notices[1])
	-- A later change is a new try, and says nothing new.
	plugin:call("change", add("second"))
	eq(#plugin:tried(), 1)
	eq(#plugin:notices(), 0)
end)

test("nothing is saved for a session that is closed", function()
	-- Closed when the change is made.
	local plugin = bare("todo")
	plugin:refuse({ "cancelled" })
	plugin:call("change", add("first"))
	plugin:sleep(1500)
	eq(#plugin:tried(), 1)
	eq(#plugin:notices(), 0)

	-- Closed before the next try.
	plugin:refuse({ "busy" })
	plugin:call("change", add("second"))
	plugin:close()
	plugin:sleep(1500)
	eq(#plugin:tried(), 1)
end)
