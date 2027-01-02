//! Boolean regular expression matching in the Lua VM.

use mlua::{BorrowedStr, Lua, Table, Value};
use regex::RegexBuilder;

use super::runtime_err;

const MAX_PATTERN_BYTES: usize = 4 * 1024;
const MAX_TEXT_BYTES: usize = 1024 * 1024;
const AUTOMATON_SIZE_LIMIT: usize = 1024 * 1024;
const DFA_CACHE_LIMIT: usize = 1024 * 1024;

pub(super) fn install(lua: &Lua, mote: &Table) -> mlua::Result<()> {
    let regex = lua.create_table()?;
    regex.raw_set(
        "compile",
        lua.create_function(|lua, pattern: Value| {
            let pattern = bounded_text(&pattern, "pattern", MAX_PATTERN_BYTES)?;
            let compiled = RegexBuilder::new(&pattern)
                .size_limit(AUTOMATON_SIZE_LIMIT)
                .dfa_size_limit(DFA_CACHE_LIMIT)
                .build()
                .map_err(|error| runtime_err(format!("mote.regex.compile: {error}")))?;
            lua.create_function(move |_, text: Value| {
                let text = bounded_text(&text, "text", MAX_TEXT_BYTES)?;
                Ok(compiled.is_match(&text))
            })
        })?,
    )?;
    mote.raw_set("regex", regex)
}

fn bounded_text(value: &Value, argument: &str, max_bytes: usize) -> mlua::Result<BorrowedStr> {
    let Value::String(text) = value else {
        return Err(runtime_err(format!(
            "mote.regex: {argument} must be a string"
        )));
    };
    if text.as_bytes().len() > max_bytes {
        return Err(runtime_err(format!(
            "mote.regex: {argument} exceeds {max_bytes} bytes"
        )));
    }
    text.to_str()
        .map_err(|_| runtime_err(format!("mote.regex: {argument} must be valid UTF-8")))
}
