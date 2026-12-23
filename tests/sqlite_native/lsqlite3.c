/*
 * Test-only native module implementing the conventional lsqlite3 API
 * subset used by examples/sqlite-store/sqlite-store.lua. It links the
 * system SQLite library and resolves Lua 5.4 C API symbols from the
 * production Mote process; no system Lua library is linked.
 */

#include "lua54_abi.h"

#include <sqlite3.h>
#include <stddef.h>

#define MOTE_DB_MT "__mote_test_lsqlite3_db"
#define MOTE_STMT_MT "__mote_test_lsqlite3_stmt"

typedef struct DbBox {
    sqlite3 *db;
} DbBox;

typedef struct StmtBox {
    sqlite3_stmt *stmt;
} StmtBox;

typedef struct Method {
    const char *name;
    lua_CFunction func;
} Method;

static int push_error(lua_State *L, const char *message) {
    lua_pushstring(L, message);
    return lua_error(L);
}

static void set_cfunc(lua_State *L, int table_index, const char *name, lua_CFunction func) {
    lua_pushcclosure(L, func, 0);
    lua_setfield(L, table_index, name);
}

static void register_metatable(lua_State *L, const char *registry_name,
                               const Method *methods, lua_CFunction gc) {
    int table_index = lua_gettop(L) + 1;
    lua_createtable(L, 0, 8);
    for (size_t i = 0; methods[i].name != NULL; i++) {
        set_cfunc(L, table_index, methods[i].name, methods[i].func);
    }
    lua_pushvalue(L, table_index);
    lua_setfield(L, table_index, "__index");
    if (gc != NULL) {
        set_cfunc(L, table_index, "__gc", gc);
    }
    lua_pushvalue(L, table_index);
    lua_setfield(L, LUA_REGISTRYINDEX, registry_name);
    lua_settop(L, table_index - 1);
}

static DbBox *check_db(lua_State *L, int index) {
    if (lua_type(L, index) != LUA_TUSERDATA) {
        push_error(L, "lsqlite3 database expected");
        return NULL;
    }
    DbBox *box = (DbBox *)lua_touserdata(L, index);
    if (box == NULL || box->db == NULL) {
        push_error(L, "lsqlite3 database is closed");
        return NULL;
    }
    return box;
}

static StmtBox *check_stmt(lua_State *L, int index) {
    if (lua_type(L, index) != LUA_TUSERDATA) {
        push_error(L, "lsqlite3 statement expected");
        return NULL;
    }
    StmtBox *box = (StmtBox *)lua_touserdata(L, index);
    if (box == NULL || box->stmt == NULL) {
        push_error(L, "lsqlite3 statement is finalized");
        return NULL;
    }
    return box;
}

static const char *check_string(lua_State *L, int index, const char *what) {
    if (lua_type(L, index) != LUA_TSTRING) {
        push_error(L, what);
        return NULL;
    }
    return lua_tolstring(L, index, NULL);
}

static int db_gc(lua_State *L) {
    if (lua_type(L, 1) == LUA_TUSERDATA) {
        DbBox *box = (DbBox *)lua_touserdata(L, 1);
        if (box != NULL && box->db != NULL) {
            sqlite3_close_v2(box->db);
            box->db = NULL;
        }
    }
    return 0;
}

static int db_exec(lua_State *L) {
    DbBox *box = check_db(L, 1);
    if (box == NULL) {
        return lua_error(L);
    }
    const char *sql = check_string(L, 2, "exec expects a SQL string");
    if (sql == NULL) {
        return lua_error(L);
    }
    int rc = sqlite3_exec(box->db, sql, NULL, NULL, NULL);
    lua_pushinteger(L, (lua_Integer)rc);
    return 1;
}

static int db_prepare(lua_State *L) {
    DbBox *box = check_db(L, 1);
    if (box == NULL) {
        return lua_error(L);
    }
    const char *sql = check_string(L, 2, "prepare expects a SQL string");
    if (sql == NULL) {
        return lua_error(L);
    }
    sqlite3_stmt *stmt = NULL;
    int rc = sqlite3_prepare_v2(box->db, sql, -1, &stmt, NULL);
    if (rc != SQLITE_OK) {
        lua_pushnil(L);
        lua_pushinteger(L, (lua_Integer)rc);
        return 2;
    }
    StmtBox *box_stmt = (StmtBox *)lua_newuserdatauv(L, sizeof(StmtBox), 0);
    box_stmt->stmt = stmt;
    lua_getfield(L, LUA_REGISTRYINDEX, MOTE_STMT_MT);
    lua_setmetatable(L, -2);
    return 1;
}

static int db_errmsg(lua_State *L) {
    DbBox *box = check_db(L, 1);
    if (box == NULL) {
        return lua_error(L);
    }
    lua_pushstring(L, sqlite3_errmsg(box->db));
    return 1;
}

static int db_changes(lua_State *L) {
    DbBox *box = check_db(L, 1);
    if (box == NULL) {
        return lua_error(L);
    }
    lua_pushinteger(L, (lua_Integer)sqlite3_changes(box->db));
    return 1;
}

static int stmt_gc(lua_State *L) {
    if (lua_type(L, 1) == LUA_TUSERDATA) {
        StmtBox *box = (StmtBox *)lua_touserdata(L, 1);
        if (box != NULL && box->stmt != NULL) {
            sqlite3_finalize(box->stmt);
            box->stmt = NULL;
        }
    }
    return 0;
}

static int stmt_bind_values(lua_State *L) {
    StmtBox *box = check_stmt(L, 1);
    if (box == NULL) {
        return lua_error(L);
    }
    int expected = sqlite3_bind_parameter_count(box->stmt);
    int supplied = lua_gettop(L) - 1;
    if (expected != supplied) {
        push_error(L, "bind_values argument count does not match parameters");
        return lua_error(L);
    }
    for (int i = 1; i <= expected; i++) {
        int rc = SQLITE_OK;
        int stack_index = i + 1;
        switch (lua_type(L, stack_index)) {
        case LUA_TNIL:
            rc = sqlite3_bind_null(box->stmt, i);
            break;
        case LUA_TBOOLEAN:
            rc = sqlite3_bind_int(box->stmt, i, lua_toboolean(L, stack_index) ? 1 : 0);
            break;
        case LUA_TNUMBER:
            if (lua_isinteger(L, stack_index)) {
                int isnum = 0;
                lua_Integer value = lua_tointegerx(L, stack_index, &isnum);
                rc = sqlite3_bind_int64(box->stmt, i, (sqlite3_int64)value);
            } else {
                int isnum = 0;
                lua_Number value = lua_tonumberx(L, stack_index, &isnum);
                rc = sqlite3_bind_double(box->stmt, i, (double)value);
            }
            break;
        case LUA_TSTRING: {
            size_t length = 0;
            const char *text = lua_tolstring(L, stack_index, &length);
            rc = sqlite3_bind_text(box->stmt, i, text, (int)length, SQLITE_TRANSIENT);
            break;
        }
        default:
            push_error(L, "bind_values received an unsupported value");
            return lua_error(L);
        }
        if (rc != SQLITE_OK) {
            lua_pushinteger(L, (lua_Integer)rc);
            return 1;
        }
    }
    lua_pushinteger(L, (lua_Integer)SQLITE_OK);
    return 1;
}

static int stmt_step(lua_State *L) {
    StmtBox *box = check_stmt(L, 1);
    if (box == NULL) {
        return lua_error(L);
    }
    int rc = sqlite3_step(box->stmt);
    lua_pushinteger(L, (lua_Integer)rc);
    return 1;
}

static int stmt_get_values(lua_State *L) {
    StmtBox *box = check_stmt(L, 1);
    if (box == NULL) {
        return lua_error(L);
    }
    int count = sqlite3_column_count(box->stmt);
    lua_createtable(L, count, 0);
    for (int i = 0; i < count; i++) {
        switch (sqlite3_column_type(box->stmt, i)) {
        case SQLITE_NULL:
            /* lsqlite3 stores NULL as nil, leaving a hole at this index. */
            lua_pushnil(L);
            break;
        case SQLITE_INTEGER:
            lua_pushinteger(L, (lua_Integer)sqlite3_column_int64(box->stmt, i));
            break;
        case SQLITE_FLOAT:
            lua_pushnumber(L, (lua_Number)sqlite3_column_double(box->stmt, i));
            break;
        case SQLITE_TEXT: {
            const unsigned char *text = sqlite3_column_text(box->stmt, i);
            int length = sqlite3_column_bytes(box->stmt, i);
            lua_pushlstring(L, (const char *)text, (size_t)length);
            break;
        }
        case SQLITE_BLOB: {
            const void *blob = sqlite3_column_blob(box->stmt, i);
            int length = sqlite3_column_bytes(box->stmt, i);
            lua_pushlstring(L, (const char *)blob, (size_t)length);
            break;
        }
        default:
            lua_pushnil(L);
            break;
        }
        lua_rawseti(L, -2, (lua_Integer)i + 1);
    }
    return 1;
}

static int stmt_finalize(lua_State *L) {
    StmtBox *box = check_stmt(L, 1);
    if (box == NULL) {
        return lua_error(L);
    }
    int rc = sqlite3_finalize(box->stmt);
    box->stmt = NULL;
    lua_pushinteger(L, (lua_Integer)rc);
    return 1;
}

static const Method DB_METHODS[] = {
    {"exec", db_exec},
    {"prepare", db_prepare},
    {"errmsg", db_errmsg},
    {"changes", db_changes},
    {NULL, NULL},
};

static const Method STMT_METHODS[] = {
    {"bind_values", stmt_bind_values},
    {"step", stmt_step},
    {"get_values", stmt_get_values},
    {"finalize", stmt_finalize},
    {NULL, NULL},
};

static int l_sqlite3_open(lua_State *L) {
    const char *path = check_string(L, 1, "sqlite3.open expects a file path");
    if (path == NULL) {
        return lua_error(L);
    }
    sqlite3 *db = NULL;
    int rc = sqlite3_open(path, &db);
    if (rc != SQLITE_OK) {
        const char *message = db != NULL ? sqlite3_errmsg(db) : sqlite3_errstr(rc);
        lua_pushnil(L);
        lua_pushinteger(L, (lua_Integer)rc);
        lua_pushstring(L, message);
        if (db != NULL) {
            sqlite3_close_v2(db);
        }
        return 3;
    }
    DbBox *box = (DbBox *)lua_newuserdatauv(L, sizeof(DbBox), 0);
    box->db = db;
    lua_getfield(L, LUA_REGISTRYINDEX, MOTE_DB_MT);
    lua_setmetatable(L, -2);
    return 1;
}

__attribute__((visibility("default")))
int luaopen_lsqlite3(lua_State *L) {
    lua_settop(L, 0);
    lua_createtable(L, 0, 12);
    register_metatable(L, MOTE_DB_MT, DB_METHODS, db_gc);
    register_metatable(L, MOTE_STMT_MT, STMT_METHODS, stmt_gc);

    set_cfunc(L, 1, "open", l_sqlite3_open);
    lua_pushinteger(L, SQLITE_OK);
    lua_setfield(L, 1, "OK");
    lua_pushinteger(L, SQLITE_ROW);
    lua_setfield(L, 1, "ROW");
    lua_pushinteger(L, SQLITE_DONE);
    lua_setfield(L, 1, "DONE");
    lua_pushinteger(L, SQLITE_OPEN_READONLY);
    lua_setfield(L, 1, "OPEN_READONLY");
    lua_pushinteger(L, SQLITE_OPEN_READWRITE);
    lua_setfield(L, 1, "OPEN_READWRITE");
    lua_pushinteger(L, SQLITE_OPEN_CREATE);
    lua_setfield(L, 1, "OPEN_CREATE");
    return 1;
}
