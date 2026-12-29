//! Checks of the tables and lists that Lua gives Mote.

use std::collections::BTreeMap;

use mlua::{FromLua, Lua, Table, Value};

use super::runtime_err;

/// Refuse a field of `table` that is not one of `known`.
pub(super) fn only_fields(table: &Table, what: &str, known: &[&str]) -> mlua::Result<()> {
    for pair in table.pairs::<Value, Value>() {
        let field = pair?.0.to_string()?;
        crate::fields::only([field.as_str()], what, known).map_err(runtime_err)?;
    }
    Ok(())
}

/// The program and arguments of a `command` list: the values under keys
/// 1..=n, and nothing else in the table. Numbers count as Lua writes them.
pub(super) fn command_words(lua: &Lua, list: &Table) -> Result<(String, Vec<String>), String> {
    let mut slots = BTreeMap::new();
    for pair in list.pairs::<Value, Value>() {
        let (key, value) = pair.map_err(|error| error.to_string())?;
        match key {
            Value::Integer(index) if index >= 1 => {
                slots.insert(index, value);
            }
            _ => return Err("`command` must be a list of strings".into()),
        }
    }
    let mut words = Vec::with_capacity(slots.len());
    for index in 1..=slots.len() as i64 {
        let Some(value) = slots.remove(&index) else {
            return Err(format!("`command` list has a gap at position {index}"));
        };
        let word = String::from_lua(value, lua)
            .map_err(|_| "`command` must be a list of strings".to_string())?;
        words.push(word);
    }
    let mut words = words.into_iter();
    let program = words
        .next()
        .ok_or_else(|| "`command` must be a command line or a list".to_string())?;
    Ok((program, words.collect()))
}

pub(super) fn table_string_field(table: &Table, field: &str) -> Option<String> {
    table.get::<Option<String>>(field).ok().flatten()
}

pub(super) fn table_bool_field(table: &Table, field: &str) -> Option<bool> {
    table.get::<Option<bool>>(field).ok().flatten()
}
