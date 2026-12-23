/*
 * Minimal Lua 5.4 native module used to prove the production Mote host
 * exports the Lua C API to shared objects. It uses only local declarations
 * so building it does not depend on a system Lua installation.
 */

typedef struct lua_State lua_State;
typedef double lua_Number;
typedef long long lua_Integer;

extern lua_Number lua_version(lua_State *L);
extern void lua_pushstring(lua_State *L, const char *s);
extern void lua_pushinteger(lua_State *L, lua_Integer n);
extern void lua_createtable(lua_State *L, int narr, int nrec);
extern void lua_setfield(lua_State *L, int idx, const char *k);

__attribute__((visibility("default")))
int luaopen_mote_native(lua_State *L) {
    lua_createtable(L, 0, 2);
    lua_pushstring(L, "mote-native-lua54");
    lua_setfield(L, -2, "marker");
    lua_pushinteger(L, (lua_Integer)lua_version(L));
    lua_setfield(L, -2, "version");
    return 1;
}
