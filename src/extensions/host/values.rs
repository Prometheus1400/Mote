//! Conversion between Lua values and JSON. Arrays produced from JSON (or
//! marked with `mote.json.array()`) keep their array identity through empty
//! tables, so `[]` and `{}` stay distinguishable in both directions.

use mlua::{Lua, MultiValue, Table, Value};
use serde_json::json;

use super::lua_error;
use crate::contracts::JsonValue;

pub(super) fn mark_array(lua: &Lua, table: &Table) -> mlua::Result<()> {
    let meta = lua.create_table()?;
    meta.raw_set("__mote_array", true)?;
    table.set_metatable(Some(meta))
}

fn is_marked_array(table: &Table) -> bool {
    table
        .metatable()
        .and_then(|meta| meta.raw_get::<bool>("__mote_array").ok())
        .unwrap_or(false)
}

/// Per-`Lua` JSON-null sentinel, cached in Lua app-data so every
/// conversion in one VM shares identity (`x == mote.null`). It is a
/// table carrying a `__mote_null` metatable marker (and a `__call`
/// that returns itself, so `lua.null()` also works). Unlike Nil it
/// survives nesting in arrays/objects without dropping fields or
/// punching holes, and round-trips back to JSON null.
struct NullSentinel(Value);

pub(super) fn null_sentinel(lua: &Lua) -> mlua::Result<Value> {
    if let Some(cached) = lua.app_data_ref::<NullSentinel>() {
        return Ok(cached.0.clone());
    }
    let table = lua.create_table()?;
    let meta = lua.create_table()?;
    meta.raw_set("__mote_null", true)?;
    meta.raw_set(
        "__call",
        lua.create_function(|_lua, args: MultiValue| {
            Ok(args.into_iter().next().unwrap_or(Value::Nil))
        })?,
    )?;
    table.set_metatable(Some(meta))?;
    let value = Value::Table(table);
    let _ = lua.set_app_data(NullSentinel(value.clone()));
    Ok(value)
}

fn is_null_sentinel(table: &Table) -> bool {
    table
        .metatable()
        .and_then(|meta| meta.raw_get::<bool>("__mote_null").ok())
        .unwrap_or(false)
}

pub(super) fn lua_to_json(value: &Value) -> anyhow::Result<JsonValue> {
    lua_to_json_depth(value, 0)
}

fn lua_to_json_depth(value: &Value, depth: usize) -> anyhow::Result<JsonValue> {
    if depth > 64 {
        anyhow::bail!("value nested too deeply");
    }
    match value {
        Value::Nil => Ok(JsonValue::Null),
        Value::Boolean(flag) => Ok(json!(*flag)),
        Value::Integer(number) => Ok(json!(*number)),
        Value::Number(number) => Ok(serde_json::Number::from_f64(*number)
            .map(JsonValue::Number)
            .unwrap_or(JsonValue::Null)),
        Value::String(text) => text
            .to_str()
            .map(|text| JsonValue::String(text.to_string()))
            .map_err(lua_error),
        Value::Table(table) => {
            if is_null_sentinel(table) {
                Ok(JsonValue::Null)
            } else {
                table_to_json(table, depth)
            }
        }
        other => Err(anyhow::anyhow!(
            "cannot convert {} to JSON",
            other.type_name()
        )),
    }
}

fn table_to_json(table: &Table, depth: usize) -> anyhow::Result<JsonValue> {
    let mut pairs: Vec<(Value, Value)> = Vec::new();
    for pair in table.pairs::<Value, Value>() {
        pairs.push(pair.map_err(lua_error)?);
    }
    let marked = is_marked_array(table);
    let array_like = marked
        || (!pairs.is_empty()
            && pairs.iter().all(|(key, _)| {
                matches!(key, Value::Integer(n) if *n >= 1 && (*n as usize) <= pairs.len())
            })
            && {
                let mut seen = std::collections::BTreeSet::new();
                pairs.iter().all(|(key, _)| {
                    let Value::Integer(n) = key else { unreachable!() };
                    seen.insert(*n)
                })
            });
    if array_like {
        let mut indexed: Vec<(i64, Value)> = pairs
            .into_iter()
            .filter_map(|(key, value)| match key {
                Value::Integer(n) => Some((n, value)),
                _ => None,
            })
            .collect();
        indexed.sort_by_key(|(n, _)| *n);
        let mut out = Vec::new();
        for (_, value) in indexed {
            out.push(lua_to_json_depth(&value, depth + 1)?);
        }
        return Ok(JsonValue::Array(out));
    }
    let mut object = serde_json::Map::new();
    for (key, value) in pairs {
        let key = match &key {
            Value::String(text) => text.to_str().map_err(lua_error)?.to_string(),
            Value::Integer(n) => n.to_string(),
            Value::Number(n) => {
                if n.fract() == 0.0 && *n <= i64::MAX as f64 && *n >= i64::MIN as f64 {
                    format!("{}", *n as i64)
                } else {
                    n.to_string()
                }
            }
            Value::Boolean(flag) => flag.to_string(),
            other => {
                anyhow::bail!("cannot use {} as a JSON object key", other.type_name());
            }
        };
        object.insert(key, lua_to_json_depth(&value, depth + 1)?);
    }
    Ok(JsonValue::Object(object))
}

pub(super) fn json_to_lua(lua: &Lua, value: &JsonValue) -> mlua::Result<Value> {
    Ok(match value {
        JsonValue::Null => null_sentinel(lua)?,
        JsonValue::Bool(flag) => Value::Boolean(*flag),
        JsonValue::Number(number) => {
            if let Some(int) = number.as_i64() {
                Value::Integer(int)
            } else if let Some(uint) = number.as_u64() {
                Value::Integer(uint as i64)
            } else {
                Value::Number(number.as_f64().unwrap_or(0.0))
            }
        }
        JsonValue::String(text) => Value::String(lua.create_string(text)?),
        JsonValue::Array(items) => {
            let table = lua.create_table()?;
            for (index, item) in items.iter().enumerate() {
                table.raw_set(index + 1, json_to_lua(lua, item)?)?;
            }
            mark_array(lua, &table)?;
            Value::Table(table)
        }
        JsonValue::Object(fields) => {
            let table = lua.create_table()?;
            for (key, item) in fields {
                table.raw_set(key.clone(), json_to_lua(lua, item)?)?;
            }
            Value::Table(table)
        }
    })
}

/// An empty Lua table where an array is expected decodes as an empty
/// array, not as a missing list.
pub(super) fn json_as_array(value: JsonValue) -> JsonValue {
    match value {
        JsonValue::Object(fields) if fields.is_empty() => JsonValue::Array(Vec::new()),
        other => other,
    }
}
