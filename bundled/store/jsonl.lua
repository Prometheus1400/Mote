-- Bundled JSONL session store policy (owner: bundled.store).
--
-- All layout/index/fork policy lives here; Rust supplies only rooted byte
-- primitives via mote.store.io.{list,open,create_exclusive,read_at,append,
-- sync}. A position is confirmed only after sync() reports the expected
-- contiguous byte length.
--
-- File layout, one file per session ("<id>.jsonl"):
--   line 1: header {"mote_header":1,"id":...,"directory":...,
--                   "parent":...,"forked_through":...}
--   rest:   one JSON RecordData per line, newline terminated, positions
--           contiguous from 1.
--
-- Entry payloads (including extension entries) are opaque to the store:
-- it never inspects them, so a fork copies exactly the prefix lines
-- through `through` and later entries are excluded by position alone.
--
-- Cold open scans a file once in buffered chunks, building a pos ->
-- byte-range index, and fails on any interior corruption: undecodable
-- terminated lines (other than a torn fragment retried at the same
-- position), gaps, duplicates, or short reads. A torn final fragment
-- (no trailing newline) is not indexed; the next append terminates it
-- with a separator newline and retries the same position. Warm reads
-- and opens use the cached index directly: they never re-list the
-- directory or rescan, so unconfirmed concurrent bytes are invisible.
--
-- A fork is valid only at a finished boundary: a completed call group
-- or an assistant answer, optionally followed by trailing extension
-- entries. Bare user prompts and splits inside a call group are
-- rejected. Forking does not change the active session; only an
-- explicit open does.

---@class BundledJsonlHeader
---@field mote_header number?
---@field id string?
---@field directory string?
---@field parent string?
---@field forked_through number?

---@class BundledJsonlMeta
---@field pos number
---@field offset number
---@field byte_len number
---@field kind string?
---@field calls string[]
---@field outcome_id string?

---@class BundledJsonlSession
---@field id string
---@field directory string?
---@field parent string?
---@field forked_through number?
---@field handle number
---@field file_len number
---@field index table<integer, BundledJsonlMeta>
---@field confirmed number
---@field needs_separator boolean
---@field header_seen boolean
---@field broken boolean

---@class BundledJsonlLineage
---@field parent string?
---@field forked_through number?

---@class BundledJsonlDescriptor
---@field id string
---@field directory string?
---@field lineage BundledJsonlLineage
---@field confirmed number

---@class BundledJsonlListEntry
---@field name string

---@class BundledJsonlRecord
---@field pos number
---@field entry table?

---@class BundledJsonlReadResult
---@field records BundledJsonlRecord[]
---@field next number?

---@class BundledJsonlOpenResult
---@field descriptor BundledJsonlDescriptor

---@class BundledJsonlForkRequest
---@field parent string
---@field through number
---@field directory_override string?

---@type table<string, BundledJsonlSession>
local sessions = {}
---@type BundledJsonlSession?
local current = nil

---@param message string
local function fail(message)
	error(message, 2)
end

---@param id any
---@return string
local function check_id(id)
	if type(id) ~= "string" or id == "" or id == "." or id == ".." then
		fail("invalid session id")
	end
	if string.find(id, "[/\\]") then
		fail("invalid session id: " .. id)
	end
	return id
end

---@param id string
---@return string
local function filename_for(id)
	return check_id(id) .. ".jsonl"
end

---@param name any
---@return string?
local function id_from_filename(name)
	if type(name) ~= "string" then
		return nil
	end
	local id = string.match(name, "^(.+)%.jsonl$")
	if id == nil or string.find(id, "[/\\]") then
		return nil
	end
	return id
end

---@param value any
---@return boolean
local function is_pos(value)
	return type(value) == "number" and value >= 0 and value == math.floor(value)
end

-- An assistant reply's `calls` must encode as an array even when empty;
-- an absent/empty table would become `{}` or vanish across the boundary.
---@param record BundledJsonlRecord
---@return BundledJsonlRecord
local function normalize_calls(record)
	if type(record) ~= "table" then
		return record
	end
	local entry = record.entry
	if type(entry) ~= "table" then
		return record
	end
	if entry.kind ~= "assistant" then
		return record
	end
	local target = entry.reply
	if type(target) ~= "table" then
		target = entry
	end
	if target.calls == nil or (type(target.calls) == "table" and #target.calls == 0) then
		target.calls = mote.array()
	end
	return record
end

-- Index metadata for one record: where its line lives, plus only the
-- call shape a fork boundary needs. All other entry data is opaque.
---@param record BundledJsonlRecord
---@param offset number
---@param byte_len number
---@return BundledJsonlMeta
local function meta_from_record(record, offset, byte_len)
	local entry = record.entry or {}
	local meta = {
		pos = record.pos,
		offset = offset,
		byte_len = byte_len,
		kind = entry.kind,
		calls = {},
		outcome_id = nil,
	}
	if entry.kind == "assistant" then
		local reply = entry.reply or entry
		local calls = reply.calls
		if type(calls) == "table" then
			for i = 1, #calls do
				local call = calls[i]
				if type(call) == "table" and call.id ~= nil then
					meta.calls[#meta.calls + 1] = call.id
				end
			end
		end
	elseif entry.kind == "tool" then
		local outcome = entry.outcome or {}
		meta.outcome_id = outcome.id
	end
	return meta
end

---@param sess BundledJsonlSession
---@return BundledJsonlDescriptor
local function descriptor(sess)
	return {
		id = sess.id,
		directory = sess.directory,
		lineage = {
			parent = sess.parent,
			forked_through = sess.forked_through,
		},
		confirmed = sess.confirmed,
	}
end

-- Scan a whole file once through `handle` in buffered chunks, building
-- the byte-range index. Positions must be contiguous from 1; anything
-- else is corruption, except a torn final fragment (see file header).
---@param sess BundledJsonlSession
---@param handle number
---@return BundledJsonlSession
local function scan_into(sess, handle)
	sess.handle = handle
	sess.index = {}
	sess.confirmed = 0
	sess.file_len = 0
	sess.needs_separator = false
	sess.header_seen = false

	local expected = 1
	-- A terminated undecodable line is corruption unless the next valid
	-- record retries exactly the expected position (torn-write retry).
	local pending_corrupt = false

	---@param line string
	---@param offset number
	---@param byte_len number
	---@param terminated boolean
	local function process_line(line, offset, byte_len, terminated)
		if line == "" then
			fail("corrupt empty line in session " .. tostring(sess.id))
		end
		if not sess.header_seen then
			local ok, header = pcall(mote.json.decode, line)
			if not ok or type(header) ~= "table" or header.mote_header ~= 1 then
				fail("corrupt session header in " .. tostring(sess.id))
			end
			if header.id ~= nil and header.id ~= sess.id then
				fail("corrupt session header id in " .. tostring(sess.id))
			end
			sess.header_seen = true
			sess.directory = header.directory
			sess.parent = header.parent
			sess.forked_through = header.forked_through
			return
		end
		local ok, record = pcall(mote.json.decode, line)
		if not ok or type(record) ~= "table" or not is_pos(record.pos) or record.pos < 1 then
			if not terminated then
				return -- Torn final fragment: ignored, retried on append.
			end
			if pending_corrupt then
				fail("corrupt interior line in session " .. tostring(sess.id))
			end
			pending_corrupt = true
			return
		end
		if record.pos ~= expected then
			fail("corrupt session "
				.. tostring(sess.id)
				.. ": expected position "
				.. expected
				.. ", found "
				.. record.pos)
		end
		pending_corrupt = false
		---@cast record BundledJsonlRecord
		sess.index[record.pos] = meta_from_record(record, offset, byte_len)
		expected = expected + 1
	end

	local read_offset = 0
	local line_offset = 0
	local buffer = ""
	while true do
		---@type string?
	local chunk = mote.store.io.read_at(handle, read_offset, 8192)
		if chunk == nil or #chunk == 0 then
			break
		end
		sess.file_len = sess.file_len + #chunk
		read_offset = read_offset + #chunk
		buffer = buffer .. chunk
		while true do
			local nl = string.find(buffer, "\n", 1, true)
			if nl == nil then
				break
			end
			process_line(string.sub(buffer, 1, nl - 1), line_offset, nl, true)
			line_offset = line_offset + nl
			buffer = string.sub(buffer, nl + 1)
		end
		if #chunk < 8192 then
			break
		end
	end
	if #buffer > 0 then
		sess.needs_separator = true
		process_line(buffer, line_offset, #buffer, false)
	end
	if pending_corrupt then
		fail("corrupt interior line in session " .. tostring(sess.id))
	end
	if not sess.header_seen then
		fail("empty session file: " .. tostring(sess.id))
	end
	sess.confirmed = expected - 1
	return sess
end

-- Cached sessions are returned directly: warm opens and reads never
-- list the directory, so bytes appended by someone else but not yet
-- synced stay invisible instead of corrupting the index mid-read.
-- A cache miss opens and scans the file once.
---@param id string
---@return BundledJsonlSession
local function ensure_session(id)
	check_id(id)
	local sess = sessions[id]
	if sess ~= nil then
		return sess
	end
	local handle = mote.store.io.open(filename_for(id))
	---@type BundledJsonlSession
	sess = {
		id = id,
		handle = handle,
		index = {},
		confirmed = 0,
		file_len = 0,
		needs_separator = false,
		header_seen = false,
		broken = false,
	}
	scan_into(sess, handle)
	sessions[id] = sess
	return sess
end

---@param sess BundledJsonlSession
---@param bytes string
---@return number
local function write_all(sess, bytes)
	mote.store.io.append(sess.handle, bytes)
	local expected = sess.file_len + #bytes
	local synced = mote.store.io.sync(sess.handle)
	if synced ~= expected then
		sess.broken = true
		fail("short durable write for " .. tostring(sess.id)
			.. ": expected " .. expected .. " bytes, confirmed " .. tostring(synced))
	end
	sess.file_len = expected
	return expected
end

---@return BundledJsonlDescriptor[]
local function list_sessions()
	---@type BundledJsonlListEntry[]
	local files = mote.store.io.list("")
	---@type table<string, boolean>
	local found = {}
	for i = 1, #files do
		local id = id_from_filename(files[i].name)
		if id ~= nil then
			found[#found + 1] = id
		end
	end
	table.sort(found)
	---@type BundledJsonlDescriptor[]
	local out = mote.array()
	for _, id in ipairs(found) do
		out[#out + 1] = descriptor(ensure_session(id))
	end
	return out
end

---@param id string
---@param directory any
---@return BundledJsonlDescriptor
local function create_session(id, directory)
	check_id(id)
	if type(directory) ~= "string" or directory == "" then
		fail("create requires a working directory")
	end
	if sessions[id] ~= nil then
		fail("session already exists: " .. id)
	end
	local handle = mote.store.io.create_exclusive(filename_for(id))
	---@type BundledJsonlSession
	local sess = {
		id = id,
		directory = directory,
		parent = nil,
		forked_through = nil,
		handle = handle,
		file_len = 0,
		index = {},
		confirmed = 0,
		needs_separator = false,
		header_seen = true,
		broken = false,
	}
	local header = { mote_header = 1, id = id, directory = directory }
	write_all(sess, mote.json.encode(header) .. "\n")
	sessions[id] = sess
	current = sess
	return descriptor(sess)
end

---@param id string
---@return BundledJsonlOpenResult
local function open_session(id)
	local sess = ensure_session(id)
	current = sess
	return { descriptor = descriptor(sess) }
end

---@param record BundledJsonlRecord
---@return number
local function append_record(record)
	local sess = current
	if sess == nil then
		fail("append with no open session")
	end
	---@cast sess -nil
	if sess.broken then
		fail("session store is broken after a failed write: " .. tostring(sess.id))
	end
	if type(record) ~= "table" or not is_pos(record.pos) or record.pos < 1 then
		fail("append requires a record with a positive position")
	end
	normalize_calls(record)
	local pos = record.pos
	if pos <= sess.confirmed then
		fail("append out of order: position " .. pos .. " already stored")
	end
	if pos ~= sess.confirmed + 1 then
		fail("append gap: position " .. (sess.confirmed + 1) .. " never stored before " .. pos)
	end
	local prefix = ""
	if sess.needs_separator then
		prefix = "\n"
	end
	local line = mote.json.encode(record) .. "\n"
	local record_offset = sess.file_len + #prefix
	write_all(sess, prefix .. line)
	sess.needs_separator = false
	sess.index[pos] = meta_from_record(record, record_offset, #line)
	sess.confirmed = pos
	return pos
end

---@param id string
---@param first number
---@param last number
---@return BundledJsonlReadResult
local function read_range(id, first, last)
	if not is_pos(first) or not is_pos(last) or first < 1 or last < first then
		fail("invalid history range " .. tostring(first) .. ".." .. tostring(last))
	end
	local sess = ensure_session(id)
	---@type BundledJsonlRecord[]
	local records = mote.array()
	if first <= sess.confirmed then
		local effective_last = math.min(last, sess.confirmed)
		for pos = first, effective_last do
			local meta = sess.index[pos]
			if meta == nil then
				fail("missing record " .. pos .. " in session " .. tostring(sess.id))
			end
			---@cast meta -nil
			local bytes = mote.store.io.read_at(sess.handle, meta.offset, meta.byte_len)
			if #bytes ~= meta.byte_len then
				fail("short read for record " .. pos .. " in session " .. tostring(sess.id))
			end
			local ok, record = pcall(mote.json.decode, bytes)
			if not ok or type(record) ~= "table" or record.pos ~= pos then
				fail("corrupt record " .. pos .. " in session " .. tostring(sess.id))
			end
			---@cast record BundledJsonlRecord
			normalize_calls(record)
			records[#records + 1] = record
		end
	end
	---@type number?
	local next_pos = nil
	if last < sess.confirmed then
		next_pos = last + 1
	end
	return { records = records, next = next_pos }
end

---@param req BundledJsonlForkRequest
---@return BundledJsonlDescriptor
local function fork_session(req)
	if type(req) ~= "table" then
		fail("fork requires a request table")
	end
	local parent_id = req.parent
	local through = req.through
	check_id(parent_id)
	if not is_pos(through) then
		fail("fork through must be a position")
	end
	local parent = ensure_session(parent_id)
	if through > parent.confirmed then
		fail("fork through unconfirmed position " .. through)
	end

	-- The boundary must be finished: a completed call group or an
	-- assistant answer, optionally followed by trailing extension
	-- entries (which neither open nor close a group). A bare user
	-- prompt, or any unmatched call, is not a valid boundary.
	---@type table<string, boolean>
	local pending = {}
	local complete = false
	for pos = 1, through do
		local meta = parent.index[pos]
		if meta == nil then
			fail("missing record " .. pos .. " in session " .. tostring(parent_id))
		end
		---@cast meta -nil
		if meta.kind == "user" then
			complete = false
		elseif meta.kind == "assistant" then
			if #meta.calls == 0 then
				complete = true
			else
				for _, call_id in ipairs(meta.calls) do
					pending[call_id] = true
				end
				complete = false
			end
		elseif meta.kind == "tool" and meta.outcome_id ~= nil and pending[meta.outcome_id] then
			pending[meta.outcome_id] = nil
			complete = next(pending) == nil
		end
		-- Extension and other entries leave `complete` unchanged.
	end
	for _ in pairs(pending) do
		fail("fork through " .. through .. " splits a call group")
	end
	if not complete then
		fail("fork through " .. through
			.. " is not a complete boundary (bare user prompt or incomplete turn)")
	end

	-- Child identity: deterministic, collision-free against the listing
	-- (no clock or randomness needed).
	---@type BundledJsonlListEntry[]
	local files = mote.store.io.list("")
	---@type table<string, boolean>
	local taken = {}
	for i = 1, #files do
		local existing = id_from_filename(files[i].name)
		if existing ~= nil then
			taken[existing] = true
		end
	end
	for existing in pairs(sessions) do
		taken[existing] = true
	end
	local base = parent_id .. "-f" .. through
	local child_id = base
	local n = 2
	while taken[child_id] do
		child_id = base .. "-" .. n
		n = n + 1
	end

	-- Copy exactly the confirmed prefix lines. Entry payloads are
	-- opaque, so nothing is dropped or rewritten based on content;
	-- entries past `through` are excluded by position alone.
	local directory = req.directory_override or parent.directory
	local handle = mote.store.io.create_exclusive(filename_for(child_id))
	---@type BundledJsonlSession
	local child = {
		id = child_id,
		directory = directory,
		handle = handle,
		file_len = 0,
		index = {},
		confirmed = 0,
		needs_separator = false,
		header_seen = true,
		broken = false,
	}
	local header = {
		mote_header = 1,
		id = child_id,
		directory = directory,
		parent = parent_id,
		forked_through = through,
	}
	write_all(child, mote.json.encode(header) .. "\n")

	---@type string[]
	local chunks = {}
	local chunk_bytes = 0
	for pos = 1, through do
		local meta = parent.index[pos]
		local bytes = mote.store.io.read_at(parent.handle, meta.offset, meta.byte_len)
		if #bytes ~= meta.byte_len then
			fail("short read forking record " .. pos .. " from " .. tostring(parent_id))
		end
		chunks[#chunks + 1] = bytes
		chunk_bytes = chunk_bytes + #bytes
		if chunk_bytes >= 8192 then
			write_all(child, table.concat(chunks))
			chunks = {}
			chunk_bytes = 0
		end
	end
	if #chunks > 0 then
		write_all(child, table.concat(chunks))
	end

	scan_into(child, handle)
	sessions[child_id] = child
	-- Forking does not switch the active session; only open does.
	return descriptor(child)
end

return {
	---@param _opts table?
	setup = function(_opts)
		---@type MoteStoreSpec
		local spec = {
			list = list_sessions,
			create = create_session,
			open = open_session,
			read = read_range,
			fork = fork_session,
			append = append_record,
		}
		mote.register_store(spec)
	end,
}
