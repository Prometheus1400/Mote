-- Experimental wrapper around the public SQLite store example.
-- Model-selection and context-summary entries are indexed in side tables;
-- the public MoteStoreSpec remains the example's standard store contract.
local sqlite_store = require("sqlite-store")
local sqlite3 = require("lsqlite3")

local M = {}

function M.create(mote, opts)
    local store = sqlite_store.create(mote, opts)
    local db = assert(sqlite3.open(opts.path))
    assert(db:exec([[CREATE TABLE IF NOT EXISTS mote_model_selections (
        session_id TEXT NOT NULL, pos INTEGER NOT NULL, connection TEXT NOT NULL,
        account TEXT, model TEXT NOT NULL, PRIMARY KEY(session_id,pos));
        CREATE INDEX IF NOT EXISTS mote_model_latest
        ON mote_model_selections(session_id,pos DESC);
        CREATE TABLE IF NOT EXISTS mote_compaction_checkpoints (
        session_id TEXT NOT NULL, covered_through INTEGER NOT NULL,
        payload TEXT NOT NULL, PRIMARY KEY(session_id,covered_through));]]) == sqlite3.OK)
    local current
    local base_create, base_open, base_append = store.create, store.open, store.append

    store.create = function(id, directory)
        local descriptor = base_create(id, directory)
        current = id
        return descriptor
    end
    store.open = function(id)
        local opened = base_open(id)
        current = id
        return opened
    end
    store.append = function(record)
        local confirmed = base_append(record)
        local entry = record.entry
        if current and type(entry) == "table" and entry.kind == "extension" then
            local kind, payload = entry.entry_kind, entry.payload
            if kind == "model_selection" and type(payload) == "table" then
                local stmt = assert(db:prepare([[INSERT OR REPLACE INTO mote_model_selections
                    (session_id,pos,connection,account,model) VALUES(?,?,?,?,?)]]))
                assert(stmt:bind_values(current, record.pos, payload.connection,
                    payload.account, payload.model) == sqlite3.OK)
                assert(stmt:step() == sqlite3.DONE)
                stmt:finalize()
            elseif kind == "summary" and type(payload) == "table" then
                local stmt = assert(db:prepare([[INSERT OR REPLACE INTO mote_compaction_checkpoints
                    (session_id,covered_through,payload) VALUES(?,?,?)]]))
                assert(stmt:bind_values(current, payload.covered_through,
                    mote.store.encode_record(record)) == sqlite3.OK)
                assert(stmt:step() == sqlite3.DONE)
                stmt:finalize()
            end
        end
        return confirmed
    end

    function store.latest_model(before_pos)
        local stmt = assert(db:prepare([[SELECT connection,account,model,pos
            FROM mote_model_selections WHERE session_id=? AND pos<=?
            ORDER BY pos DESC LIMIT 1]]))
        assert(stmt:bind_values(current, before_pos) == sqlite3.OK)
        local code = stmt:step()
        local value
        if code == sqlite3.ROW then value = stmt:get_values() end
        stmt:finalize()
        return value
    end
    function store.checkpoint(through)
        local stmt = assert(db:prepare([[SELECT payload FROM mote_compaction_checkpoints
            WHERE session_id=? AND covered_through<=? ORDER BY covered_through DESC LIMIT 1]]))
        assert(stmt:bind_values(current, through) == sqlite3.OK)
        local code = stmt:step()
        local value
        if code == sqlite3.ROW then value = stmt:get_values()[1] end
        stmt:finalize()
        return value
    end
    return store
end

function M.install(mote, opts)
    mote.register_store(M.create(mote, opts))
end

return M
