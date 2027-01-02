//! `mote.store`: the role that keeps sessions, and its files.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use mlua::{Function, Lua, Table, Value};
use serde_json::{Value as JsonValue, json};

use super::{
    PluginCtx, ROLE_SESSION_STORE, domain, failure::fault_err, json_as_array, json_to_lua,
    lua_to_json, runtime_err, services_or_err,
};
use crate::contracts::{ByteStore, StoreHandle};
use crate::extensions::runtime::HostServices;

fn store_io(services: &Arc<HostServices>) -> mlua::Result<Arc<dyn ByteStore>> {
    services
        .store_io
        .clone()
        .ok_or_else(|| runtime_err("no byte store in this callback"))
}

#[expect(
    clippy::too_many_lines,
    reason = "the store registration fallback, record helpers and byte I/O are one Lua capability; keeping them together shows which helpers registration relies on"
)]
pub(super) fn install(lua: &Lua, mote: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let table = domain(lua, mote, "store")?;
    {
        let c = ctx.clone();
        table.raw_set(
            "root",
            lua.create_function(move |lua, ()| {
                let root = c
                    .shared
                    .services_for(lua)
                    .and_then(|services| services.store_io.as_ref()?.root().map(Path::to_path_buf))
                    .or_else(|| {
                        c.shared
                            .session_link
                            .lock()
                            .unwrap()
                            .as_ref()?
                            .store_root
                            .clone()
                    });
                Ok(root.filter(|path| path.is_absolute()))
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "register",
            lua.create_function(move |lua, value: Value| {
                let table = value.as_table().ok_or_else(|| {
                    runtime_err("mote.store.register expects {list=fn, create=fn, ...}")
                })?;
                let mut registered = false;
                for field in [
                    "ready", "list", "create", "open", "read", "fork", "append", "latest",
                ] {
                    if let Ok(Some(func)) = table.get::<Option<Function>>(field) {
                        c.add_callback(format!("store.{field}"), Value::Function(func));
                        registered = true;
                    }
                }
                if !registered {
                    return Err(runtime_err("mote.store.register needs store functions"));
                }
                let fork_metadata =
                    if let Some(func) = table.get::<Option<Function>>("fork_metadata")? {
                        func
                    } else {
                        let read = table.get::<Option<Function>>("read")?;
                        let helpers: Table = lua.named_registry_value("mote.store.helpers")?;
                        let record_metadata: Function = helpers.raw_get("record_metadata")?;
                        let array: Function = helpers.raw_get("array")?;
                        lua.load(
                            r#"local read, record_metadata, array = ...
return function(parent, through)
    if read == nil then error("store read is required for fork validation") end
    local page = read(parent, 1, through)
    local records = (page and page.records) or {}
    local out = array()
    for i = 1, #records do
        local record = records[i]
        if type(record) ~= "table" or record.pos ~= i then
            error("store.read returned invalid fork record sequence at position " .. tostring(i))
        end
        out[i] = record_metadata(record)
    end
    if #records > through then
        error("store.read returned records beyond fork boundary")
    end
    return out
end"#,
                        )
                        .set_name("store-fork-metadata")
                        .call((read, record_metadata, array))?
                    };
                c.add_callback(
                    "store.fork_metadata".to_string(),
                    Value::Function(fork_metadata),
                );
                c.add_candidate(ROLE_SESSION_STORE.to_string());
                Ok(())
            })?,
        )?;
    }
    {
        let io_table = lua.create_table()?;
        // list(path) -> [{name, len}]
        {
            let c = ctx.clone();
            io_table.raw_set(
                "list",
                lua.create_async_function(move |lua: Lua, path: String| {
                    let c = c.clone();
                    async move {
                        let services = services_or_err(&c.shared, &lua)?;
                        let store = store_io(&services)?;
                        let files = store
                            .list(Path::new(&path))
                            .await
                            .map_err(|fault| fault_err(&fault))?;
                        json_to_lua(&lua, &serde_json::to_value(&files).unwrap_or(json!([])))
                    }
                })?,
            )?;
        }
        {
            let c = ctx.clone();
            io_table.raw_set(
                "open",
                lua.create_async_function(move |lua: Lua, path: String| {
                    let c = c.clone();
                    async move {
                        let services = services_or_err(&c.shared, &lua)?;
                        let store = store_io(&services)?;
                        let handle = store
                            .open(PathBuf::from(path))
                            .await
                            .map_err(|fault| fault_err(&fault))?;
                        Ok(Value::Integer(handle.0 as i64))
                    }
                })?,
            )?;
        }
        {
            let c = ctx.clone();
            io_table.raw_set(
                "create_exclusive",
                lua.create_async_function(move |lua: Lua, path: String| {
                    let c = c.clone();
                    async move {
                        let services = services_or_err(&c.shared, &lua)?;
                        let store = store_io(&services)?;
                        let handle = store
                            .create_exclusive(Path::new(&path))
                            .await
                            .map_err(|fault| fault_err(&fault))?;
                        Ok(Value::Integer(handle.0 as i64))
                    }
                })?,
            )?;
        }
        {
            let c = ctx.clone();
            io_table.raw_set(
                "read_at",
                lua.create_async_function(
                    move |lua: Lua, (handle, offset, len): (u64, u64, usize)| {
                        let c = c.clone();
                        async move {
                            let services = services_or_err(&c.shared, &lua)?;
                            let store = store_io(&services)?;
                            let bytes = store
                                .read_at(StoreHandle(handle), offset, len)
                                .await
                                .map_err(|fault| fault_err(&fault))?;
                            Ok(Value::String(lua.create_string(&bytes)?))
                        }
                    },
                )?,
            )?;
        }
        {
            let c = ctx.clone();
            io_table.raw_set(
                "append",
                lua.create_async_function(
                    move |lua: Lua, (handle, expected, bytes): (u64, u64, mlua::LuaString)| {
                        let c = c.clone();
                        async move {
                            let services = services_or_err(&c.shared, &lua)?;
                            let store = store_io(&services)?;
                            let confirmed = store
                                .append(StoreHandle(handle), expected, bytes.as_bytes().to_vec())
                                .await
                                .map_err(|fault| fault_err(&fault))?;
                            Ok(confirmed
                                .map(|len| Value::Integer(len as i64))
                                .unwrap_or(Value::Nil))
                        }
                    },
                )?,
            )?;
        }
        {
            let c = ctx.clone();
            io_table.raw_set(
                "len",
                lua.create_async_function(move |lua: Lua, handle: u64| {
                    let c = c.clone();
                    async move {
                        let services = services_or_err(&c.shared, &lua)?;
                        let store = store_io(&services)?;
                        let len = store
                            .len(StoreHandle(handle))
                            .await
                            .map_err(|fault| fault_err(&fault))?;
                        Ok(Value::Integer(len as i64))
                    }
                })?,
            )?;
        }
        {
            let c = ctx.clone();
            io_table.raw_set(
                "close",
                lua.create_async_function(move |lua: Lua, handle: u64| {
                    let c = c.clone();
                    async move {
                        let services = services_or_err(&c.shared, &lua)?;
                        let store = store_io(&services)?;
                        store
                            .close(StoreHandle(handle))
                            .await
                            .map_err(|fault| fault_err(&fault))?;
                        Ok(Value::Boolean(true))
                    }
                })?,
            )?;
        }
        let record_metadata_fn = lua.create_function(move |lua, value: Value| {
            let json = lua_to_json(&value).map_err(runtime_err)?;
            let entry = crate::store::ForkEntry::from_record_json(&json).map_err(runtime_err)?;
            let serialized =
                serde_json::to_value(entry).map_err(|err| runtime_err(err.to_string()))?;
            json_to_lua(lua, &serialized)
        })?;
        let encode_record_fn = lua.create_function(move |_lua, value: Value| {
            let mut json = lua_to_json(&value).map_err(runtime_err)?;
            crate::store::canonicalize_record_json(&mut json);
            serde_json::to_string(&json).map_err(|err| runtime_err(err.to_string()))
        })?;
        let decode_record_fn = lua.create_function(move |lua, text: String| {
            let mut json: JsonValue = serde_json::from_str(&text)
                .map_err(|err| runtime_err(format!("store.decode_record: {err}")))?;
            crate::store::canonicalize_record_json(&mut json);
            json_to_lua(lua, &json)
        })?;
        let fork_check_fn =
            lua.create_function(move |_lua, (entries, through): (Value, u64)| {
                let json = lua_to_json(&entries).map_err(runtime_err)?;
                let entries: Vec<crate::store::ForkEntry> =
                    serde_json::from_value(json_as_array(json)).map_err(|err| {
                        runtime_err(format!("store.fork_check invalid metadata: {err}"))
                    })?;
                crate::store::validate_fork_entries(&entries, through).map_err(runtime_err)?;
                Ok(true)
            })?;
        table.raw_set("io", io_table)?;
        table.raw_set("encode_record", encode_record_fn)?;
        table.raw_set("decode_record", decode_record_fn)?;
        table.raw_set("record_metadata", record_metadata_fn.clone())?;
        table.raw_set("fork_check", fork_check_fn)?;
        let helpers = lua.create_table()?;
        helpers.raw_set("record_metadata", record_metadata_fn)?;
        let json: Table = mote.raw_get("json")?;
        helpers.raw_set("array", json.raw_get::<Function>("array")?)?;
        lua.set_named_registry_value("mote.store.helpers", helpers)?;
    }
    Ok(())
}
