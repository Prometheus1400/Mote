//! `mote.errors`: what kind of failure a `pcall` caught. A failed host call
//! raises a [`LuaFailure`], which keeps its category and code however often it
//! is wrapped or raised again. Its text is what `tostring` gives.

use std::fmt;

use mlua::{Lua, Table, Value};

use crate::contracts::Fault;
use crate::terminal::frontend::render::fault_label;

#[derive(Debug)]
pub(super) struct LuaFailure {
    category: &'static str,
    code: Option<String>,
    message: String,
}

impl fmt::Display for LuaFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for LuaFailure {}

fn category(fault: &Fault) -> &'static str {
    match fault {
        Fault::Busy => "busy",
        Fault::StaleTurn => "stale_turn",
        Fault::Cancelled => "cancelled",
        Fault::Invalid(_) => "invalid",
        Fault::Extension { .. } => "extension",
        Fault::Read(_) => "read",
        Fault::Save(_) => "save",
        Fault::Model(_) => "model",
        Fault::Budget => "budget",
        Fault::NoModel(_) => "no_model",
    }
}

fn text(fault: &Fault) -> String {
    match fault {
        Fault::Busy => "a turn is running".into(),
        Fault::StaleTurn => "the turn has ended".into(),
        Fault::Cancelled => "cancelled".into(),
        Fault::Invalid(message) => message.clone(),
        Fault::Model(error) => match &error.message {
            Some(message) => format!("{}: {message}", fault_label(fault)),
            None => fault_label(fault),
        },
        other => fault_label(other),
    }
}

/// `fault`, raised with `message` as its text.
pub(super) fn fault_as(fault: &Fault, message: String) -> mlua::Error {
    let code = match fault {
        Fault::Model(error) => error.code.clone(),
        _ => None,
    };
    mlua::Error::external(LuaFailure {
        category: category(fault),
        code,
        message,
    })
}

pub(super) fn fault_err(fault: Fault) -> mlua::Error {
    fault_as(&fault, text(&fault))
}

/// For `map_err`: a failure of the Lua function `api`.
pub(super) fn fault_in(api: &'static str) -> impl Fn(Fault) -> mlua::Error {
    move |fault| fault_as(&fault, format!("{api} failed: {}", text(&fault)))
}

pub(super) fn install(lua: &Lua, mote: &Table) -> mlua::Result<()> {
    let errors = lua.create_table()?;
    errors.raw_set(
        "of",
        lua.create_function(|lua, error: Value| {
            let Value::Error(error) = &error else {
                return Ok(None);
            };
            let Some(failure) = error.downcast_ref::<LuaFailure>() else {
                return Ok(None);
            };
            let table = lua.create_table()?;
            table.raw_set("category", failure.category)?;
            table.raw_set("code", failure.code.as_deref())?;
            table.raw_set("message", failure.message.as_str())?;
            Ok(Some(table))
        })?,
    )?;
    mote.raw_set("errors", errors)
}
