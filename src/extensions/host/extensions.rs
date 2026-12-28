//! `mote.extensions`: what plugins publish for each other, and which one has a role.

use std::collections::BTreeMap;
use std::sync::Arc;

use mlua::{Lua, Table, Value};
use serde_json::json;

use super::{PluginCtx, domain, json_to_lua, runtime_err};

pub(super) fn install(lua: &Lua, mote: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let table = domain(lua, mote, "extensions")?;
    {
        let c = ctx.clone();
        table.raw_set(
            "export",
            lua.create_function(move |_lua, (name, value): (String, Value)| {
                // Its fields are exports of their own, as `name.field`.
                let mut exports = Vec::new();
                match &value {
                    Value::Table(table) => {
                        for pair in table.pairs::<String, Value>() {
                            let (field, field_value) = pair?;
                            exports.push((format!("{name}.{field}"), field_value));
                        }
                    }
                    Value::Function(_) => {}
                    _ => {
                        return Err(runtime_err(
                            "mote.extensions.export expects a table or function",
                        ));
                    }
                }
                exports.push((name, value));
                c.register(|regs| regs.exports.extend(exports));
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "use",
            lua.create_function(move |_lua, (role, owner): (String, String)| {
                c.add_use(role, owner)
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "get",
            lua.create_function(move |_lua, (owner, name): (String, String)| {
                Ok(c.shared
                    .exports
                    .lock()
                    .unwrap()
                    .get(&(owner, name))
                    .cloned()
                    .unwrap_or(Value::Nil))
            })?,
        )?;
        let c = ctx.clone();
        table.raw_set(
            "exports",
            lua.create_function(move |lua: &Lua, ()| {
                let snapshot: Vec<((String, String), Value)> = c
                    .shared
                    .exports
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect();
                let out = lua.create_table()?;
                let mut by_owner: BTreeMap<String, Table> = BTreeMap::new();
                for ((owner, export), value) in snapshot {
                    if !by_owner.contains_key(&owner) {
                        by_owner.insert(owner.clone(), lua.create_table()?);
                    }
                    let table = by_owner.get(&owner).expect("just inserted");
                    let _ = table.raw_set(export, value);
                }
                for (owner, table) in by_owner {
                    out.raw_set(owner, table)?;
                }
                Ok(Value::Table(out))
            })?,
        )?;
        let c = ctx.clone();
        table.raw_set(
            "providers",
            lua.create_function(move |lua: &Lua, name: String| {
                // The map is ordered by owner.
                let found: Vec<(String, Value)> = {
                    let exports = c.shared.exports.lock().unwrap();
                    let named = exports
                        .iter()
                        .filter(|((_, export), value)| *export == name && value.is_function());
                    named
                        .map(|((owner, _), value)| (owner.clone(), value.clone()))
                        .collect()
                };
                let out = lua.create_table()?;
                for (owner, value) in found {
                    let provider = lua.create_table()?;
                    provider.raw_set("owner", owner)?;
                    provider.raw_set("call", value)?;
                    out.raw_push(provider)?;
                }
                Ok(out)
            })?,
        )?;
        let c = ctx.clone();
        table.raw_set(
            "owners",
            lua.create_function(move |lua: &Lua, ()| {
                let owners: Vec<String> = c
                    .shared
                    .committed_owners
                    .lock()
                    .unwrap()
                    .iter()
                    .cloned()
                    .collect();
                json_to_lua(lua, &json!(owners))
            })?,
        )?;
    }
    Ok(())
}
