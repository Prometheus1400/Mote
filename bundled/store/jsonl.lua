-- Bundled JSONL session store policy (owner: bundled.store).
--
-- All layout/index/fork policy lives here; Rust supplies only rooted byte
-- primitives via mote.store.io.{list,open,create_exclusive,read_at,append,
-- len}. append() takes the byte length this policy expects and writes only
-- if the file still has it, under an exclusive lock. A position is
-- confirmed only after append() reports the expected contiguous length.
--
-- File layout, one file per session ("<id>.jsonl"):
--   line 1: header {"mote_header":1,"id":...,"directory":...,
--                   "parent":...,"forked_through":...}
--   rest:   one JSON RecordData per line, newline terminated, positions
--           contiguous from 1.
--
-- Entry payload contents (including extension entries) are opaque to the
-- store; it extracts only each record's kind and call/outcome ids for its
-- index. A fork copies exactly the prefix lines through `through` and later
-- entries are excluded by position alone.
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

local function build(mote)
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
	local function fail(message) error(message, 2) end

	---@param id any
	---@return string
	local function check_id(id)
		if type(id) ~= "string" or id == "" or id == "." or id == ".." then fail("invalid session id") end
		if string.find(id, "[/\\]") then fail("invalid session id: " .. id) end
		return id
	end

	---@param id string
	---@return string
	local function filename_for(id) return check_id(id) .. ".jsonl" end

	---@param name any
	---@return string?
	local function id_from_filename(name)
		if type(name) ~= "string" then return nil end
		local id = string.match(name, "^(.+)%.jsonl$")
		if id == nil or string.find(id, "[/\\]") then return nil end
		return id
	end

	---@param value any
	---@return boolean
	local function is_pos(value) return type(value) == "number" and value >= 0 and value == math.floor(value) end

	---@param header any
	---@param id string
	---@return boolean
	local function header_is_valid(header, id)
		if type(header) ~= "table" or header.mote_header ~= 1 then return false end
		if header.id ~= nil and header.id ~= id then return false end
		if type(header.directory) ~= "string" or header.directory == "" then return false end
		if header.parent ~= nil and (type(header.parent) ~= "string" or header.parent == "") then return false end
		if header.forked_through ~= nil and not (is_pos(header.forked_through) and header.forked_through >= 1) then
			return false
		end
		return true
	end

	-- Index metadata for one record: where its line lives, plus only the
	-- call shape a fork boundary needs. All other entry data is opaque.
	---@param record BundledJsonlRecord
	---@param offset number
	---@param byte_len number
	---@return BundledJsonlMeta
	local function meta_from_record(record, offset, byte_len)
		---@type BundledJsonlMeta
		local meta = mote.store.record_metadata(record)
		meta.pos = record.pos
		meta.offset = offset
		meta.byte_len = byte_len
		return meta
	end

	---@param meta BundledJsonlMeta
	---@return table
	local function compact_meta(meta)
		local out = { kind = meta.kind }
		if meta.kind == "assistant" then
			out.calls = meta.calls
		elseif meta.kind == "tool" and meta.outcome_id ~= nil then
			out.outcome_id = meta.outcome_id
		end
		return out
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
			if line == "" then fail("corrupt empty line in session " .. tostring(sess.id)) end
			if not sess.header_seen then
				local ok, header = pcall(mote.json.decode, line)
				if not ok or not header_is_valid(header, sess.id) then
					fail("corrupt session header in " .. tostring(sess.id))
				end
				sess.header_seen = true
				sess.directory = header.directory
				sess.parent = header.parent
				sess.forked_through = header.forked_through
				return
			end
			local ok, record = pcall(mote.store.decode_record, line)
			if not ok or type(record) ~= "table" or not is_pos(record.pos) or record.pos < 1 then
				if not terminated then
					return -- Torn final fragment: ignored, retried on append.
				end
				if pending_corrupt then fail("corrupt interior line in session " .. tostring(sess.id)) end
				pending_corrupt = true
				return
			end
			if record.pos ~= expected then
				fail(
					"corrupt session "
						.. tostring(sess.id)
						.. ": expected position "
						.. expected
						.. ", found "
						.. record.pos
				)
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
			if chunk == nil or #chunk == 0 then break end
			sess.file_len = sess.file_len + #chunk
			read_offset = read_offset + #chunk
			buffer = buffer .. chunk
			while true do
				local nl = string.find(buffer, "\n", 1, true)
				if nl == nil then break end
				process_line(string.sub(buffer, 1, nl - 1), line_offset, nl, true)
				line_offset = line_offset + nl
				buffer = string.sub(buffer, nl + 1)
			end
			if #chunk < 8192 then break end
		end
		if #buffer > 0 then
			sess.needs_separator = true
			process_line(buffer, line_offset, #buffer, false)
		end
		if pending_corrupt then fail("corrupt interior line in session " .. tostring(sess.id)) end
		if not sess.header_seen then fail("empty session file: " .. tostring(sess.id)) end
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
		if sess ~= nil then return sess end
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

	-- Write `bytes` after the length this policy expects. Rust checks that
	-- length, writes and confirms under one lock; nil means another writer
	-- moved the file and nothing was written.
	---@param sess BundledJsonlSession
	---@param bytes string
	---@return number
	local function write_all(sess, bytes)
		local expected = sess.file_len + #bytes
		local confirmed = mote.store.io.append(sess.handle, sess.file_len, bytes)
		if confirmed == nil then
			sess.broken = true
			fail("session " .. tostring(sess.id) .. " changed on disk since it was opened; restart Mote and resume it")
		end
		if confirmed ~= expected then
			sess.broken = true
			fail(
				"short durable write for "
					.. tostring(sess.id)
					.. ": expected "
					.. expected
					.. " bytes, confirmed "
					.. tostring(confirmed)
			)
		end
		sess.file_len = expected
		return expected
	end

	---@param chunk string
	---@param base number
	---@return number[]
	local function newline_offsets(chunk, base)
		local out = {}
		local at = 1
		while true do
			local nl = string.find(chunk, "\n", at, true)
			if nl == nil then break end
			out[#out + 1] = base + nl - 1
			at = nl + 1
		end
		return out
	end

	---@param line string
	---@return number?
	local function record_line_pos(line)
		if line == "" then return nil end
		local ok, record = pcall(mote.store.decode_record, line)
		if not ok or type(record) ~= "table" or not is_pos(record.pos) or record.pos < 1 then return nil end
		return record.pos
	end

	-- Descriptor without retaining an index for cold files: read the header
	-- and probe the tail. Reads grow geometrically up to the byte IO chunk
	-- limit and chunks are joined once. Handles are always closed; corrupt
	-- files are omitted from the listing without blocking other ids.
	---@param id string
	---@return BundledJsonlDescriptor?
	local function probe_descriptor(id)
		local open_ok, handle = pcall(mote.store.io.open, filename_for(id))
		if not open_ok then return nil end
		local ok, result = pcall(function()
			local file_len = mote.store.io.len(handle)
			if file_len <= 0 then return nil end
			local max_chunk = 8192
			local chunk_size = 512
			local offset = 0
			local header_parts = {}
			local header = nil
			local header_end = nil
			while offset < file_len do
				local take = math.min(chunk_size, file_len - offset)
				local chunk = mote.store.io.read_at(handle, offset, take)
				if chunk == nil or #chunk ~= take then return nil end
				local nl = string.find(chunk, "\n", 1, true)
				if nl ~= nil then
					if nl > 1 then header_parts[#header_parts + 1] = string.sub(chunk, 1, nl - 1) end
					local decoded_ok, value = pcall(mote.json.decode, table.concat(header_parts))
					if not decoded_ok or not header_is_valid(value, id) then return nil end
					header = value
					header_end = offset + nl
					break
				end
				header_parts[#header_parts + 1] = chunk
				offset = offset + #chunk
				chunk_size = math.min(chunk_size * 2, max_chunk)
			end
			if header == nil or header_end == nil then return nil end
			local confirmed = 0
			if file_len > header_end then
				local record_start = header_end
				local end_offset = file_len
				local chunk_size = 512
				local reverse_parts = {}
				local tail_start = file_len
				local latest_nl = nil
				local previous_nl = nil
				while end_offset > record_start and previous_nl == nil do
					local take = math.min(chunk_size, end_offset - record_start)
					local chunk_start = end_offset - take
					local chunk = mote.store.io.read_at(handle, chunk_start, take)
					if chunk == nil or #chunk ~= take then return nil end
					reverse_parts[#reverse_parts + 1] = chunk
					tail_start = chunk_start
					end_offset = chunk_start
					local found = newline_offsets(chunk, chunk_start)
					for i = #found, 1, -1 do
						if latest_nl == nil then
							latest_nl = found[i]
						else
							previous_nl = found[i]
							break
						end
					end
					chunk_size = math.min(chunk_size * 2, max_chunk)
				end
				local parts = {}
				for i = #reverse_parts, 1, -1 do
					parts[#parts + 1] = reverse_parts[i]
				end
				local tail = table.concat(parts)
				---@param line_start number
				---@param line_end number
				---@return number?
				local function pos_between(line_start, line_end)
					local from = line_start - tail_start + 1
					local to = line_end - tail_start
					if to < from then return nil end
					return record_line_pos(string.sub(tail, from, to))
				end
				local fragment_start = record_start
				if latest_nl ~= nil then fragment_start = latest_nl + 1 end
				if fragment_start < file_len then
					local pos = pos_between(fragment_start, file_len)
					if pos ~= nil then
						return {
							id = id,
							directory = header.directory,
							lineage = {
								parent = header.parent,
								forked_through = header.forked_through,
							},
							confirmed = pos,
						}
					end
				end
				if latest_nl ~= nil then
					local line_start = record_start
					if previous_nl ~= nil then line_start = previous_nl + 1 end
					local pos = pos_between(line_start, latest_nl)
					if pos == nil then return nil end
					confirmed = pos
				end
			end
			return {
				id = id,
				directory = header.directory,
				lineage = {
					parent = header.parent,
					forked_through = header.forked_through,
				},
				confirmed = confirmed,
			}
		end)
		pcall(mote.store.io.close, handle)
		if not ok or result == nil then return nil end
		return result
	end

	-- Fails where `list_sessions` would: the directory cannot be read. No file
	-- is opened. A damaged session is left to the listing, which skips it.
	local function ready() mote.store.io.list("") end

	---@return BundledJsonlDescriptor[]
	local function list_sessions()
		---@type BundledJsonlListEntry[]
		local files = mote.store.io.list("")
		---@type string[]
		local found = {}
		for i = 1, #files do
			local id = id_from_filename(files[i].name)
			if id ~= nil then found[#found + 1] = id end
		end
		table.sort(found)
		---@type BundledJsonlDescriptor[]
		local out = mote.json.array()
		for _, id in ipairs(found) do
			local sess = sessions[id]
			if sess ~= nil then
				out[#out + 1] = descriptor(sess)
			else
				local desc = probe_descriptor(id)
				if desc ~= nil then out[#out + 1] = desc end
			end
		end
		return out
	end

	---@param id string
	---@param directory any
	---@return BundledJsonlDescriptor
	local function create_session(id, directory)
		check_id(id)
		if type(directory) ~= "string" or directory == "" then fail("create requires a working directory") end
		if sessions[id] ~= nil then fail("session already exists: " .. id) end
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
		if sess == nil then fail("append with no open session") end
		---@cast sess -nil
		if sess.broken then fail("session store is broken after a failed write: " .. tostring(sess.id)) end
		if type(record) ~= "table" or not is_pos(record.pos) or record.pos < 1 then
			fail("append requires a record with a positive position")
		end
		local pos = record.pos
		if pos <= sess.confirmed then fail("append out of order: position " .. pos .. " already stored") end
		if pos ~= sess.confirmed + 1 then
			fail("append gap: position " .. (sess.confirmed + 1) .. " never stored before " .. pos)
		end
		local prefix = ""
		if sess.needs_separator then prefix = "\n" end
		local encoded_ok, encoded = pcall(mote.store.encode_record, record)
		if not encoded_ok then fail("cannot encode record: " .. tostring(encoded)) end
		local line = encoded .. "\n"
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
		local records = mote.json.array()
		if first <= sess.confirmed then
			local effective_last = math.min(last, sess.confirmed)
			for pos = first, effective_last do
				local meta = sess.index[pos]
				if meta == nil then fail("missing record " .. pos .. " in session " .. tostring(sess.id)) end
				---@cast meta -nil
				local bytes = mote.store.io.read_at(sess.handle, meta.offset, meta.byte_len)
				if #bytes ~= meta.byte_len then
					fail("short read for record " .. pos .. " in session " .. tostring(sess.id))
				end
				local ok, record = pcall(mote.store.decode_record, bytes)
				if not ok or type(record) ~= "table" or record.pos ~= pos then
					fail("corrupt record " .. pos .. " in session " .. tostring(sess.id))
				end
				---@cast record BundledJsonlRecord
				records[#records + 1] = record
			end
		end
		---@type number?
		local next_pos = nil
		if last < sess.confirmed then next_pos = last + 1 end
		return { records = records, next = next_pos }
	end

	---@param parent_id string
	---@param through number
	---@return table[]
	local function fork_metadata(parent_id, through)
		local parent = ensure_session(parent_id)
		local out = mote.json.array()
		local last = math.min(through, parent.confirmed)
		for pos = 1, last do
			local meta = parent.index[pos]
			if meta == nil then fail("missing record " .. pos .. " in session " .. tostring(parent_id)) end
			out[#out + 1] = compact_meta(meta)
		end
		return out
	end

	---@param req BundledJsonlForkRequest
	---@param boundary_checked boolean?
	---@return BundledJsonlDescriptor
	local function fork_session(req, boundary_checked)
		if type(req) ~= "table" then fail("fork requires a request table") end
		local parent_id = req.parent
		local through = req.through
		check_id(parent_id)
		if not is_pos(through) then fail("fork through must be a position") end
		local parent = ensure_session(parent_id)
		if boundary_checked ~= true then mote.store.fork_check(fork_metadata(parent_id, through), through) end
		if through > parent.confirmed then fail("fork through " .. through .. " unconfirmed position " .. through) end

		-- Child identity: the caller's, else deterministic and collision-free
		-- against the listing (no clock or randomness needed).
		local child_id = req.id
		if child_id ~= nil then
			check_id(child_id)
		else
			---@type BundledJsonlListEntry[]
			local files = mote.store.io.list("")
			---@type table<string, boolean>
			local taken = {}
			for i = 1, #files do
				local existing = id_from_filename(files[i].name)
				if existing ~= nil then taken[existing] = true end
			end
			for existing in pairs(sessions) do
				taken[existing] = true
			end
			local base = parent_id .. "-f" .. through
			child_id = base
			local n = 2
			while taken[child_id] do
				child_id = base .. "-" .. n
				n = n + 1
			end
		end

		-- Copy exactly the confirmed prefix lines and build the child index
		-- directly from the parent's indexed byte ranges.
		local directory = req.directory_override or parent.directory
		local handle = mote.store.io.create_exclusive(filename_for(child_id))
		---@type BundledJsonlSession
		local child = {
			id = child_id,
			directory = directory,
			parent = parent_id,
			forked_through = through,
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
		local header_bytes = write_all(child, mote.json.encode(header) .. "\n")

		---@type string[]
		local chunks = {}
		local chunk_bytes = 0
		local record_offset = header_bytes
		for pos = 1, through do
			local meta = parent.index[pos]
			if meta == nil then fail("missing record " .. pos .. " in session " .. tostring(parent_id)) end
			local bytes = mote.store.io.read_at(parent.handle, meta.offset, meta.byte_len)
			if #bytes ~= meta.byte_len then
				fail("short read forking record " .. pos .. " from " .. tostring(parent_id))
			end
			child.index[pos] = {
				pos = pos,
				offset = record_offset,
				byte_len = meta.byte_len,
				kind = meta.kind,
				calls = meta.calls,
				outcome_id = meta.outcome_id,
			}
			record_offset = record_offset + meta.byte_len
			chunks[#chunks + 1] = bytes
			chunk_bytes = chunk_bytes + #bytes
			if chunk_bytes >= 8192 then
				write_all(child, table.concat(chunks))
				chunks = {}
				chunk_bytes = 0
			end
		end
		if #chunks > 0 then write_all(child, table.concat(chunks)) end
		child.confirmed = through
		sessions[child_id] = child
		-- Forking does not switch the active session; only open does.
		return descriptor(child)
	end
	return {
		setup = function(_opts)
			mote.store.register({
				ready = ready,
				list = list_sessions,
				create = create_session,
				open = open_session,
				read = read_range,
				fork = fork_session,
				fork_metadata = fork_metadata,
				append = append_record,
			})
		end,
	}
end

return {
	with_mote = build,
	setup = function(opts) return build(mote).setup(opts) end,
}
