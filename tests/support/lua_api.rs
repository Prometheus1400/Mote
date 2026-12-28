//! A hand-made `mote` for tests that run one module of a plugin by itself.

use mlua::{Lua, Table};

/// The table `mote.<name>`, made the first time it is asked for.
pub fn api_table(lua: &Lua, mote: &Table, name: &str) -> Table {
    if let Some(table) = mote.get::<Option<Table>>(name).unwrap() {
        return table;
    }
    let table = lua.create_table().unwrap();
    mote.set(name, table.clone()).unwrap();
    table
}
