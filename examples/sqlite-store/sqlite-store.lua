-- Example SQLite session store for Mote (requires Lua 5.4 + lsqlite3).
--
-- This module is a pure factory: it never reads an implicit `mote` global.
-- Call `create(mote, opts)` with the host's `mote` table to get a public
-- MoteStoreSpec, or `install(mote, opts)` to register it.
--
-- `opts.path` is the SQLite database file. Schema:
--   mote_sessions(id TEXT PRIMARY KEY, directory TEXT, parent TEXT,
--                 forked_through INTEGER, confirmed INTEGER)
--   mote_records(session_id TEXT, pos INTEGER, payload TEXT,
--                PRIMARY KEY (session_id, pos))
-- `payload` is the encoded MoteRecordData; entry contents are opaque to the
-- store, so forks copy the exact prefix strings.
--
-- SQLite is trusted, in-process, and synchronous here. Every call blocks the
-- Lua host thread while SQLite runs; transactions keep append/fork atomic on
-- disk but do not move work off the executor.

---@alias ExampleSqlite3Row table<integer, any>

---@class ExampleSqlite3Statement
---@field bind_values fun(self: ExampleSqlite3Statement, ...: any): integer
---@field step fun(self: ExampleSqlite3Statement): integer
---@field get_values fun(self: ExampleSqlite3Statement): ExampleSqlite3Row
---@field finalize fun(self: ExampleSqlite3Statement): integer

---@class ExampleSqlite3Database
---@field exec fun(self: ExampleSqlite3Database, sql: string): integer
---@field prepare fun(self: ExampleSqlite3Database, sql: string): ExampleSqlite3Statement?, string|integer?
---@field errmsg fun(self: ExampleSqlite3Database): string
---@field changes fun(self: ExampleSqlite3Database): integer

---@class ExampleSqlite3Module
---@field OK integer
---@field ROW integer
---@field DONE integer
---@field open fun(path: string): ExampleSqlite3Database?, integer?, string?

---@class ExampleSqliteStoreOptions
---@field path string SQLite database file path (parent directory must exist)

---@class ExampleSqliteStoreModule
---@field create fun(mote: table, opts: ExampleSqliteStoreOptions): MoteStoreSpec
---@field install fun(mote: table, opts: ExampleSqliteStoreOptions): nil

local M = {}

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

---@param value any
---@return boolean
local function is_pos(value)
	return type(value) == "number" and value >= 0 and value == math.floor(value)
end

-- An assistant reply's `calls` must encode as an array even when empty.
---@param record MoteRecordData
---@param mote table
---@return MoteRecordData
local function normalize_calls(record, mote)
	if type(record) ~= "table" then
		return record
	end
	local entry = record.entry
	if type(entry) ~= "table" or entry.kind ~= "assistant" then
		return record
	end
	---@type table
	local shape = entry
	local reply = shape.reply
	if type(reply) ~= "table" then
		reply = shape
	end
	if reply.calls == nil or (type(reply.calls) == "table" and #reply.calls == 0) then
		reply.calls = mote.array()
	end
	return record
end

---@param mote table
---@param opts ExampleSqliteStoreOptions
---@return MoteStoreSpec
function M.create(mote, opts)
	if type(mote) ~= "table" then
		fail("sqlite store requires the mote table")
	end
	if type(opts) ~= "table" then
		fail("sqlite store requires opts with path")
	end
	local path = opts.path
	if type(path) ~= "string" or path == "" then
		fail("sqlite store requires opts.path")
	end

	---@type ExampleSqlite3Module
	local sqlite3 = require("lsqlite3")
	local OK = sqlite3.OK or 0
	local ROW = sqlite3.ROW or 100
	local DONE = sqlite3.DONE or 101

	local db, open_code, open_err = sqlite3.open(path)
	if not db then
		local reason = open_err or tostring(open_code or "unknown error")
		fail("sqlite store cannot open " .. path .. ": " .. reason)
	end
	---@cast db -nil

	---@param sql string
	---@param context string
	local function exec_ok(sql, context)
		local code = db:exec(sql)
		if code ~= OK then
			fail("sqlite " .. context .. " failed: " .. tostring(db:errmsg()))
		end
	end

	exec_ok("PRAGMA foreign_keys = ON", "schema setup")
	exec_ok([[
		CREATE TABLE IF NOT EXISTS mote_sessions (
			id TEXT PRIMARY KEY NOT NULL,
			directory TEXT NOT NULL,
			parent TEXT,
			forked_through INTEGER,
			confirmed INTEGER NOT NULL
		);
		CREATE TABLE IF NOT EXISTS mote_records (
			session_id TEXT NOT NULL REFERENCES mote_sessions(id),
			pos INTEGER NOT NULL,
			payload TEXT NOT NULL,
			PRIMARY KEY (session_id, pos)
		);
	]], "schema setup")

	---@param sql string
	---@return ExampleSqlite3Statement
	local function prepare(sql)
		local stmt = db:prepare(sql)
		if not stmt then
			fail("sqlite prepare failed: " .. tostring(db:errmsg()))
		end
		---@cast stmt -nil
		return stmt
	end

	---@param stmt ExampleSqlite3Statement
	---@param ... any
	local function bind(stmt, ...)
		local code = stmt:bind_values(...)
		if code ~= OK then
			fail("sqlite bind failed: " .. tostring(db:errmsg()))
		end
	end

	---@param sql string
	---@param args table
	---@param on_row fun(row: ExampleSqlite3Row)
	local function query(sql, args, on_row)
		local stmt = prepare(sql)
		local ok, err = pcall(function()
			bind(stmt, table.unpack(args))
			while true do
				local code = stmt:step()
				if code == ROW then
					on_row(stmt:get_values())
				elseif code == DONE then
					break
				else
					fail("sqlite query failed: " .. tostring(db:errmsg()))
				end
			end
		end)
		stmt:finalize()
		if not ok then
			error(err, 0)
		end
	end

	---@param sql string
	---@param args table
	---@return ExampleSqlite3Row?
	local function query_one(sql, args)
		local row = nil
		query(sql, args, function(values)
			if row == nil then
				row = values
			end
		end)
		return row
	end

	---@param sql string
	---@param args table
	---@return number changes
	local function execute(sql, args)
		local stmt = prepare(sql)
		local ok, changes = pcall(function()
			bind(stmt, table.unpack(args))
			local code = stmt:step()
			if code ~= DONE then
				fail("sqlite statement failed: " .. tostring(db:errmsg()))
			end
			return db:changes()
		end)
		stmt:finalize()
		if not ok then
			error(changes, 0)
		end
		return changes
	end

	---@param context string
	---@param body fun(): any
	---@return any
	local function transaction(context, body)
		exec_ok("BEGIN IMMEDIATE", context)
		local ok, result = pcall(body)
		if not ok then
			_ = db:exec("ROLLBACK")
			error(result, 0)
		end
		local code = db:exec("COMMIT")
		if code ~= OK then
			local message = tostring(db:errmsg())
			_ = db:exec("ROLLBACK")
			fail("sqlite " .. context .. " commit failed: " .. message)
		end
		return result
	end

	---@param id string
	---@param directory string
	---@param parent string?
	---@param forked_through number?
	---@param confirmed number
	---@return MoteSessionDescriptor
	local function descriptor(id, directory, parent, forked_through, confirmed)
		local lineage = {}
		if parent ~= nil then
			lineage.parent = parent
		end
		if forked_through ~= nil then
			lineage.forked_through = forked_through
		end
		return {
			id = id,
			directory = directory,
			lineage = lineage,
			confirmed = confirmed,
		}
	end

	---@type string?
	local current = nil

	---@return MoteSessionDescriptor[]
	local function list_sessions()
		local out = mote.array()
		query(
			"SELECT id, directory, parent, forked_through, confirmed FROM mote_sessions ORDER BY id",
			{},
			function(row)
				out[#out + 1] = descriptor(row[1], row[2], row[3], row[4], row[5])
			end
		)
		return out
	end

	---@param id string
	---@param directory string
	---@return MoteSessionDescriptor
	local function create_session(id, directory)
		check_id(id)
		if type(directory) ~= "string" or directory == "" then
			fail("create requires a working directory")
		end
		local desc = transaction("create", function()
			if query_one("SELECT 1 FROM mote_sessions WHERE id = ?", { id }) ~= nil then
				fail("session already exists: " .. id)
			end
			execute(
				"INSERT INTO mote_sessions(id, directory, parent, forked_through, confirmed) VALUES(?, ?, NULL, NULL, 0)",
				{ id, directory }
			)
			return descriptor(id, directory, nil, nil, 0)
		end)
		current = id
		return desc
	end

	---@param id string
	---@return { descriptor: MoteSessionDescriptor }
	local function open_session(id)
		check_id(id)
		local row = query_one(
			"SELECT directory, parent, forked_through, confirmed FROM mote_sessions WHERE id = ?",
			{ id }
		)
		if row == nil then
			fail("unknown session: " .. id)
		end
		---@cast row -nil
		current = id
		return { descriptor = descriptor(id, row[1], row[2], row[3], row[4]) }
	end

	---@param record MoteRecordData
	---@return number
	local function append_record(record)
		if current == nil then
			fail("append with no open session")
		end
		local session_id = current
		if type(record) ~= "table" or not is_pos(record.pos) or record.pos < 1 then
			fail("append requires a record with a positive position")
		end
		normalize_calls(record, mote)
		local pos = record.pos
		local encoded_ok, payload = pcall(mote.json.encode, record)
		if not encoded_ok then
			fail("cannot encode record: " .. tostring(payload))
		end
		return transaction("append", function()
			local row = query_one("SELECT confirmed FROM mote_sessions WHERE id = ?", { session_id })
			if row == nil then
				fail("append with no open session")
			end
			---@cast row -nil
			local confirmed = row[1]
			if pos <= confirmed then
				fail("append out of order: position " .. pos .. " already stored")
			end
			if pos ~= confirmed + 1 then
				fail("append gap: position " .. (confirmed + 1) .. " never stored before " .. pos)
			end
			execute(
				"INSERT INTO mote_records(session_id, pos, payload) VALUES(?, ?, ?)",
				{ session_id, pos, payload }
			)
			local changes = execute(
				"UPDATE mote_sessions SET confirmed = ? WHERE id = ? AND confirmed = ?",
				{ pos, session_id, confirmed }
			)
			if changes ~= 1 then
				fail("append did not confirm position " .. pos)
			end
			return pos
		end)
	end

	---@param id string
	---@param first number
	---@param last number
	---@return MotePageData
	local function read_range(id, first, last)
		if not is_pos(first) or not is_pos(last) or first < 1 or last < first then
			fail("invalid history range " .. tostring(first) .. ".." .. tostring(last))
		end
		local session_row = query_one("SELECT confirmed FROM mote_sessions WHERE id = ?", { id })
		if session_row == nil then
			fail("unknown session: " .. id)
		end
		---@cast session_row -nil
		local confirmed = session_row[1]
		local records = mote.array()
		if first <= confirmed then
			local effective_last = math.min(last, confirmed)
			local expected = first
			query(
				"SELECT pos, payload FROM mote_records WHERE session_id = ? AND pos >= ? AND pos <= ? ORDER BY pos ASC",
				{ id, first, effective_last },
				function(row)
					if row[1] ~= expected then
						fail("missing record " .. expected .. " in session " .. id)
					end
					local decoded_ok, record = pcall(mote.json.decode, row[2])
					if not decoded_ok or type(record) ~= "table" or record.pos ~= expected then
						fail("corrupt record " .. expected .. " in session " .. id)
					end
					normalize_calls(record, mote)
					records[#records + 1] = record
					expected = expected + 1
				end
			)
			if expected ~= effective_last + 1 then
				fail("missing record " .. expected .. " in session " .. id)
			end
		end
		local out = { records = records }
		if last < confirmed then
			out.next = last + 1
		end
		return out
	end

	---@param req MoteForkRequest
	---@return MoteSessionDescriptor
	local function fork_session(req)
		if type(req) ~= "table" then
			fail("fork requires a request table")
		end
		local parent_id = check_id(req.parent)
		local through = req.through
		if not is_pos(through) then
			fail("fork through must be a position")
		end
		local directory_override = req.directory_override
		return transaction("fork", function()
			local parent = query_one(
				"SELECT directory, confirmed FROM mote_sessions WHERE id = ?",
				{ parent_id }
			)
			if parent == nil then
				fail("unknown session: " .. parent_id)
			end
			---@cast parent -nil
			local parent_directory = parent[1]
			local confirmed = parent[2]
			if through > confirmed then
				fail("fork through unconfirmed position " .. through)
			end

			local pending = {}
			local complete = false
			local expected = 1
			query(
				"SELECT pos, payload FROM mote_records WHERE session_id = ? AND pos <= ? ORDER BY pos ASC",
				{ parent_id, through },
				function(row)
					if row[1] ~= expected then
						fail("missing record " .. expected .. " in session " .. parent_id)
					end
					local decoded_ok, record = pcall(mote.json.decode, row[2])
					if not decoded_ok or type(record) ~= "table" then
						fail("corrupt record " .. expected .. " in session " .. parent_id)
					end
					local entry = record.entry or {}
					if entry.kind == "user" then
						complete = false
					elseif entry.kind == "assistant" then
						local reply = entry.reply
						if type(reply) ~= "table" then
							reply = entry
						end
						local call_ids = {}
						local calls = reply.calls
						if type(calls) == "table" then
							for i = 1, #calls do
								local call = calls[i]
								if type(call) == "table" and call.id ~= nil then
									call_ids[#call_ids + 1] = call.id
								end
							end
						end
						if #call_ids == 0 then
							complete = true
						else
							for _, call_id in ipairs(call_ids) do
								pending[call_id] = true
							end
							complete = false
						end
					elseif entry.kind == "tool" then
						local outcome = entry.outcome or {}
						local outcome_id = outcome.id
						if outcome_id ~= nil and pending[outcome_id] then
							pending[outcome_id] = nil
							complete = next(pending) == nil
						end
					end
					expected = expected + 1
				end
			)
			if expected ~= through + 1 then
				fail("missing record " .. expected .. " in session " .. parent_id)
			end
			if next(pending) ~= nil then
				fail("fork through " .. through .. " splits a call group")
			end
			if not complete then
				fail("fork through " .. through .. " is not a complete boundary")
			end

			local taken = {}
			query("SELECT id FROM mote_sessions", {}, function(row)
				taken[row[1]] = true
			end)
			local base = parent_id .. "-f" .. math.floor(through)
			local child_id = base
			local n = 2
			while taken[child_id] do
				child_id = base .. "-" .. n
				n = n + 1
			end

			local directory = directory_override
			if directory == nil then
				directory = parent_directory
			end
			if type(directory) ~= "string" or directory == "" then
				fail("fork requires a working directory")
			end

			execute(
				"INSERT INTO mote_sessions(id, directory, parent, forked_through, confirmed) VALUES(?, ?, ?, ?, ?)",
				{ child_id, directory, parent_id, through, through }
			)
			local copied = execute(
				"INSERT INTO mote_records(session_id, pos, payload) SELECT ?, pos, payload FROM mote_records WHERE session_id = ? AND pos BETWEEN 1 AND ?",
				{ child_id, parent_id, through }
			)
			if copied ~= through then
				fail("fork could not copy complete prefix")
			end
			-- Forking does not switch the active session; only open does.
			return descriptor(child_id, directory, parent_id, through, through)
		end)
	end

	---@type MoteStoreSpec
	local spec = {
		list = list_sessions,
		create = create_session,
		open = open_session,
		read = read_range,
		fork = fork_session,
		append = append_record,
	}
	return spec
end

---@param mote table
---@param opts ExampleSqliteStoreOptions
function M.install(mote, opts)
	if type(mote) ~= "table" or type(mote.register_store) ~= "function" then
		fail("sqlite store install requires a mote table with register_store")
	end
	mote.register_store(M.create(mote, opts))
end

return M
