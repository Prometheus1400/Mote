//! `mote.context`: the role that decides what the model sees.

use std::sync::Arc;

use mlua::{Function, Lua, Table, Value};

use super::{PluginCtx, ROLE_CONTEXT_MANAGER, domain, runtime_err};

pub(super) fn install(lua: &Lua, mote: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let table = domain(lua, mote, "context")?;
    {
        let c = ctx.clone();
        table.raw_set(
            "register",
            lua.create_function(move |_lua, value: Value| {
                let table = value.as_table().ok_or_else(|| {
                    runtime_err("mote.context.register expects {select=fn, compact=fn}")
                })?;
                let mut registered = false;
                if let Ok(Some(func)) = table.get::<Option<Function>>("select") {
                    c.add_callback("context.select".to_string(), Value::Function(func));
                    registered = true;
                }
                if let Ok(Some(func)) = table.get::<Option<Function>>("compact") {
                    c.add_callback("context.compact".to_string(), Value::Function(func));
                    registered = true;
                }
                if !registered {
                    return Err(runtime_err(
                        "mote.context.register needs a select and/or compact function",
                    ));
                }
                c.add_candidate(ROLE_CONTEXT_MANAGER.to_string());
                Ok(())
            })?,
        )?;
    }
    Ok(())
}
