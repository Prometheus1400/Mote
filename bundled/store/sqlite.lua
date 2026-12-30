-- Default bundled session policy. SQLite is opened only from a store callback,
-- so the native handle is rooted in the active store service.
local jsonl
local db
local checked = false
local current
local sessions = {}

local SCHEMA_VERSION = 2
-- Unix time in milliseconds, inside a statement.
local NOW = "CAST(unixepoch('subsec')*1000 AS INTEGER)"

local function database()
	if db == nil then db = mote.sqlite.open("sessions.sqlite3") end
	return db
end

local function check_id(id)
	if type(id) ~= "string" or id == "" or id == "." or id == ".." or id:find("[/\\]") then
		error("invalid session id", 2)
	end
	return id
end

local function init()
	if checked then return end
	local d = database()
	local version = d:query_one("PRAGMA user_version").user_version
	if version > SCHEMA_VERSION then error("sessions database version is newer than this Mote") end
	if version > 0 and version < SCHEMA_VERSION then
		error("sessions.sqlite3 was made by an older Mote; move it out of the store directory to start fresh")
	end
	if version == 0 then
		-- Another Mote starting now may create the tables after this check.
		d:transaction({
			{
				sql = [[CREATE TABLE IF NOT EXISTS sessions(id TEXT PRIMARY KEY, directory TEXT NOT NULL, parent TEXT, forked_through INTEGER, confirmed INTEGER NOT NULL DEFAULT 0, created_at INTEGER, updated_at INTEGER)]],
			},
			{
				sql = [[CREATE TABLE IF NOT EXISTS records(session_id TEXT NOT NULL, pos INTEGER NOT NULL, encoded TEXT NOT NULL, metadata TEXT NOT NULL, PRIMARY KEY(session_id,pos), FOREIGN KEY(session_id) REFERENCES sessions(id))]],
			},
			{
				sql = [[CREATE TABLE IF NOT EXISTS extension_keys(session_id TEXT NOT NULL, pos INTEGER NOT NULL, owner TEXT NOT NULL, key TEXT NOT NULL, PRIMARY KEY(session_id,pos,owner,key), FOREIGN KEY(session_id,pos) REFERENCES records(session_id,pos))]],
			},
			{ sql = "CREATE INDEX IF NOT EXISTS extension_keys_lookup ON extension_keys(session_id,owner,key,pos)" },
			{ sql = "PRAGMA user_version=" .. SCHEMA_VERSION },
		})
	end
	checked = true
end

local function value(cell)
	if cell ~= mote.sqlite.NULL then return cell end
	return nil
end

local function descriptor(row)
	local parent = value(row.parent)
	local forked_through = value(row.forked_through)
	return {
		id = row.id,
		directory = row.directory,
		lineage = { parent = parent, forked_through = forked_through },
		confirmed = row.confirmed,
		title = value(row.title),
		preview = value(row.preview),
		created_at = value(row.created_at),
		updated_at = value(row.updated_at),
	}
end

-- Newest use first; a session with no times comes last. The preview is cut
-- here only to keep the reply small. Mote takes its first line. A message
-- from a plugin (`from`) is not the user's prompt.
local LIST = [[
SELECT s.*,
	(SELECT json_extract(r.encoded, '$.entry.payload.title')
		FROM extension_keys k JOIN records r ON r.session_id=k.session_id AND r.pos=k.pos
		WHERE k.session_id=s.id AND k.owner='mote.session' AND k.key='title'
		ORDER BY k.pos DESC LIMIT 1) AS title,
	COALESCE((SELECT substr(json_extract(r.encoded, '$.entry.text'), 1, 2000)
		FROM records r
		WHERE r.session_id=s.id AND json_extract(r.metadata, '$.kind')='user'
			AND json_extract(r.encoded, '$.entry.from') IS NULL
		ORDER BY r.pos LIMIT 1),
	(SELECT '!' || substr(json_extract(r.encoded, '$.entry.payload.command'), 1, 2000)
		FROM extension_keys k JOIN records r ON r.session_id=k.session_id AND r.pos=k.pos
		WHERE k.session_id=s.id AND k.owner='mote.shell' AND k.key='command'
		ORDER BY k.pos LIMIT 1)) AS preview
FROM sessions s ORDER BY s.updated_at DESC, s.id]]

local function list_sessions()
	init()
	local out = mote.json.array()
	for _, row in ipairs(database():query(LIST)) do
		out[#out + 1] = descriptor(row)
	end
	return out
end

-- The primary key refuses a taken ID too, but does not say which.
local function refuse_taken(id)
	if database():query_one("SELECT id FROM sessions WHERE id=?", { id }) then
		error("session already exists: " .. id)
	end
end

local function create(id, directory)
	check_id(id)
	if type(directory) ~= "string" or directory == "" then error("create requires a working directory") end
	init()
	refuse_taken(id)
	local d = database()
	d:execute(
		"INSERT INTO sessions(id,directory,confirmed,created_at,updated_at) VALUES(?,?,0," .. NOW .. "," .. NOW .. ")",
		{ id, directory }
	)
	local row = d:query_one("SELECT * FROM sessions WHERE id=?", { id })
	sessions[id] = row
	current = id
	return descriptor(row)
end

local function open(id)
	check_id(id)
	init()
	local row = database():query_one("SELECT * FROM sessions WHERE id=?", { id })
	if not row then
		error(
			"unknown session '"
				.. id
				.. "' in SQLite store; if this session was created with JSONL, set bundled.store opts.backend='jsonl'"
		)
	end
	sessions[id] = row
	current = id
	return { descriptor = descriptor(row) }
end

local function read(id, first, last)
	if type(first) ~= "number" or type(last) ~= "number" or first < 1 or last < first then
		error("invalid history range")
	end
	init()
	local d = database()
	local session = d:query_one("SELECT confirmed FROM sessions WHERE id=?", { check_id(id) })
	if not session then error("unknown session: " .. id) end
	local through = math.min(last, session.confirmed)
	local rows = {}
	if through >= first then
		rows = d:query(
			"SELECT pos,encoded FROM records WHERE session_id=? AND pos BETWEEN ? AND ? ORDER BY pos",
			{ id, first, through }
		)
	end
	local records = mote.json.array()
	local expected = first
	for _, row in ipairs(rows) do
		if row.pos ~= expected then error("missing record " .. expected .. " in session " .. tostring(id)) end
		records[#records + 1] = mote.store.decode_record(row.encoded)
		expected = expected + 1
	end
	if expected <= through then error("missing record " .. expected .. " in session " .. tostring(id)) end
	return { records = records, next = last < session.confirmed and last + 1 or nil }
end

local function metadata(id, through)
	init()
	local out = mote.json.array()
	for _, row in
		ipairs(
			database():query("SELECT metadata FROM records WHERE session_id=? AND pos<=? ORDER BY pos", { id, through })
		)
	do
		out[#out + 1] = mote.json.decode(row.metadata)
	end
	return out
end

local function fork(req, boundary_checked)
	if type(req) ~= "table" then error("fork requires a request table") end
	local parent = check_id(req.parent)
	local through = req.through
	if type(through) ~= "number" or through < 0 or through ~= math.floor(through) then
		error("fork through must be a position")
	end
	init()
	local d = database()
	local source = d:query_one("SELECT * FROM sessions WHERE id=?", { parent })
	if not source then error("unknown session: " .. parent) end
	if boundary_checked ~= true then mote.store.fork_check(metadata(parent, through), through) end
	if through > source.confirmed then error("fork through " .. through .. " unconfirmed position " .. through) end
	local id = req.id
	if id ~= nil then
		check_id(id)
		refuse_taken(id)
	else
		local base, suffix = parent .. "-f" .. through, 2
		id = base
		while d:query_one("SELECT id FROM sessions WHERE id=?", { id }) do
			id, suffix = base .. "-" .. suffix, suffix + 1
		end
	end
	local directory = req.directory_override or source.directory
	d:transaction({
		{
			sql = "INSERT INTO sessions(id,directory,parent,forked_through,confirmed,created_at,updated_at) VALUES(?,?,?,?,?,"
				.. NOW
				.. ","
				.. NOW
				.. ")",
			params = { id, directory, parent, through, through },
		},
		{
			sql = "INSERT INTO records(session_id,pos,encoded,metadata) SELECT ?,pos,encoded,metadata FROM records WHERE session_id=? AND pos<=?",
			params = { id, parent, through },
			expect_changes = through,
		},
		{
			sql = "INSERT INTO extension_keys(session_id,pos,owner,key) SELECT ?,pos,owner,key FROM extension_keys WHERE session_id=? AND pos<=?",
			params = { id, parent, through },
		},
	})
	return descriptor(d:query_one("SELECT * FROM sessions WHERE id=?", { id }))
end

local function append(record)
	if not current then error("append with no open session") end
	local session = sessions[current]
	if not session or record.pos ~= session.confirmed + 1 then error("append out of order") end
	local encoded = mote.store.encode_record(record)
	local meta = mote.store.record_metadata(record)
	local metadata_json = mote.json.encode(meta)
	local d = database()
	local statements = {
		{
			sql = "INSERT INTO records(session_id,pos,encoded,metadata) VALUES(?,?,?,?)",
			params = { current, record.pos, encoded, metadata_json },
		},
		{
			sql = "UPDATE sessions SET confirmed=?,updated_at=" .. NOW .. " WHERE id=?",
			params = { record.pos, current },
			expect_changes = 1,
		},
	}
	if meta.kind == "extension" then
		statements[#statements + 1] = {
			sql = [[INSERT INTO extension_keys(session_id,pos,owner,key) SELECT ?,?,json_extract(?, '$.entry.owner'),key FROM json_each(?, '$.entry.payload') WHERE typeof(key)='text']],
			params = { current, record.pos, encoded, encoded },
		}
	end
	d:transaction(statements)
	session.confirmed = record.pos
	return record.pos
end

local function latest(id, through, owner, key)
	init()
	local row = database():query_one(
		[[SELECT r.encoded FROM extension_keys k JOIN records r ON r.session_id=k.session_id AND r.pos=k.pos WHERE k.session_id=? AND k.pos<=? AND k.owner=? AND k.key=? ORDER BY k.pos DESC LIMIT 1]],
		{ id, through, owner, key }
	)
	return row and mote.store.decode_record(row.encoded) or nil
end

return {
	setup = function(opts)
		if opts and opts.backend ~= nil and opts.backend ~= "sqlite" and opts.backend ~= "jsonl" then
			error("unknown bundled.store backend '" .. tostring(opts.backend) .. "' (expected 'sqlite' or 'jsonl')")
		end
		if opts and opts.backend == "jsonl" then
			if jsonl == nil then jsonl = require("bundled.store.jsonl") end
			return jsonl.with_mote(mote).setup(opts)
		end
		mote.store.register({
			ready = init,
			list = list_sessions,
			create = create,
			open = open,
			read = read,
			fork = fork,
			fork_metadata = metadata,
			append = append,
			latest = latest,
		})
	end,
}
