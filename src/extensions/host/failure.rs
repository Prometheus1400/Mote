//! `mote.errors`: what kind of failure a `pcall` caught. A failed host call
//! raises a [`LuaFailure`], which keeps its category and code however often it
//! is wrapped or raised again. Its text is what `tostring` gives.

use mlua::{Lua, Table, Value};

use crate::contracts::Fault;

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub(super) struct LuaFailure {
    category: &'static str,
    code: Option<String>,
    message: String,
}

fn text(fault: &Fault) -> String {
    match fault {
        Fault::Busy => "a turn is running".into(),
        Fault::StaleTurn => "the turn has ended".into(),
        Fault::Cancelled => "cancelled".into(),
        Fault::Invalid(message) => message.clone(),
        Fault::Model(error) => match &error.message {
            Some(message) => format!("{}: {message}", fault.short_label()),
            None => fault.short_label(),
        },
        other => other.short_label(),
    }
}

/// A Lua error without its stack traceback, which says nothing to the user.
pub fn without_traceback(message: &str) -> &str {
    let message = message
        .split("\nstack traceback:")
        .next()
        .unwrap_or(message);
    message.strip_prefix("runtime error: ").unwrap_or(message)
}

/// Why the callback of a plugin failed, for a message that names the plugin.
pub(crate) fn callback_error(fault: &Fault) -> String {
    match fault {
        Fault::Extension { message, .. } => without_traceback(message).to_string(),
        other => text(other),
    }
}

/// `fault`, raised with `message` as its text.
pub(super) fn fault_as(fault: &Fault, message: String) -> mlua::Error {
    let code = match fault {
        Fault::Model(error) => error.code.clone(),
        _ => None,
    };
    mlua::Error::external(LuaFailure {
        category: fault.category(),
        code,
        message,
    })
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "Used directly with map_err to translate owned Rust faults into Lua failures"
)]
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ModelError, Stop};

    #[test]
    fn model_failure_text_keeps_the_label_and_sanitized_cause() {
        let fault = Fault::Model(ModelError::with_code(
            Stop::Limit,
            "unsafe code!",
            "quota\u{1b}[31m exhausted",
        ));
        let failure = fault_err(fault);
        assert_eq!(
            failure.to_string(),
            "model: usage limit reached: quota[31m exhausted"
        );
    }

    #[test]
    fn model_failure_metadata_uses_the_contract_category_and_code() {
        let fault = Fault::Model(ModelError::with_code(
            Stop::Limit,
            "usage_limit",
            "quota exhausted",
        ));
        let failure = fault_as(&fault, text(&fault));
        let failure = failure.downcast_ref::<LuaFailure>().unwrap();
        assert_eq!(failure.category, "model");
        assert_eq!(failure.code.as_deref(), Some("usage_limit"));
        assert_eq!(
            failure.message,
            "model: usage limit reached (usage_limit): quota exhausted"
        );
    }
}
