/*
 * Minimal Lua 5.4 ABI declarations for the test-only lsqlite3 module.
 * The module is built without including or linking a system Lua library;
 * Mote's production process exports the Lua C API to the shared object.
 */

#ifndef MOTE_TEST_LUA54_ABI_H
#define MOTE_TEST_LUA54_ABI_H

#include <stddef.h>

typedef struct lua_State lua_State;
typedef double lua_Number;
typedef long long lua_Integer;
typedef int (*lua_CFunction)(lua_State *L);

#define LUA_REGISTRYINDEX (-1001000)

#define LUA_TNIL 0
#define LUA_TBOOLEAN 1
#define LUA_TLIGHTUSERDATA 2
#define LUA_TNUMBER 3
#define LUA_TSTRING 4
#define LUA_TTABLE 5
#define LUA_TFUNCTION 6
#define LUA_TUSERDATA 7
#define LUA_TTHREAD 8

int lua_gettop(lua_State *L);
void lua_settop(lua_State *L, int idx);
int lua_type(lua_State *L, int idx);
const char *lua_tolstring(lua_State *L, int idx, size_t *len);
lua_Number lua_tonumberx(lua_State *L, int idx, int *isnum);
lua_Integer lua_tointegerx(lua_State *L, int idx, int *isnum);
int lua_isinteger(lua_State *L, int idx);
void *lua_touserdata(lua_State *L, int idx);
int lua_toboolean(lua_State *L, int idx);

void lua_pushnil(lua_State *L);
void lua_pushnumber(lua_State *L, lua_Number n);
void lua_pushinteger(lua_State *L, lua_Integer n);
const char *lua_pushlstring(lua_State *L, const char *s, size_t len);
const char *lua_pushstring(lua_State *L, const char *s);
void lua_pushboolean(lua_State *L, int b);
void lua_pushcclosure(lua_State *L, lua_CFunction fn, int n);
void lua_pushvalue(lua_State *L, int idx);

void lua_createtable(lua_State *L, int narr, int nrec);
int lua_getfield(lua_State *L, int idx, const char *k);
void lua_setfield(lua_State *L, int idx, const char *k);
void lua_rawseti(lua_State *L, int idx, lua_Integer n);
void *lua_newuserdatauv(lua_State *L, size_t size, int nuvalue);
int lua_setmetatable(lua_State *L, int objindex);
int lua_error(lua_State *L);

#endif
