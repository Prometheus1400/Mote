//! `mote.prompt`: the system prompt and what plugins add to it.

use std::sync::Arc;

use mlua::{Function, Lua, Table, Value};

use super::{PluginCtx, ROLE_PROMPT_BUILDER, domain};

pub(super) fn install(lua: &Lua, mote: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let table = domain(lua, mote, "prompt")?;
    {
        let c = ctx.clone();
        table.raw_set(
            "register_builder",
            lua.create_function(move |_lua, func: Function| {
                c.add_callback("prompt.build".to_string(), Value::Function(func));
                c.add_candidate(ROLE_PROMPT_BUILDER.to_string());
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "register_contributor",
            lua.create_function(move |_lua, func: Function| {
                c.add_contribution(Value::Function(func));
                Ok(())
            })?,
        )?;
    }
    Ok(())
}
