//! `mote.agent`: messages to the agent, and checks on what it does.

use std::sync::Arc;

use mlua::{Function, Lua, Table, Value};

use super::{PluginCtx, domain};

pub(super) fn install(lua: &Lua, mote: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let table = domain(lua, mote, "agent")?;
    {
        let c = ctx.clone();
        let make_check = |c: Arc<PluginCtx>| {
            move |_lua: &Lua, (source, func): (String, Function)| {
                c.register(|regs| regs.checks.push((source, Value::Function(func))));
                Ok(())
            }
        };
        table.raw_set(
            "register_check",
            lua.create_function(make_check(c.clone()))?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "register_reply_filter",
            lua.create_function(move |lua, factory: Function| {
                // Only the newest reply is live. A new id means the last one
                // ended or was abandoned, so its filter state is dropped.
                let dispatch: Function = lua
                    .load(
                        r#"local factory = ...
local current, stream
return function(op, id, text)
    if id ~= current then
        current, stream = nil, factory()
        if type(stream) ~= "table" or type(stream.push) ~= "function" or type(stream.flush) ~= "function" then
            error("a reply filter factory must return push and flush functions")
        end
        current = id
    end
    if op == "push" then return stream.push(text) end
    local rest = stream.flush()
    current, stream = nil, nil
    return rest
end"#,
                    )
                    .set_name("reply-filter")
                    .call(factory)?;
                c.register(|regs| regs.reply_filters.push(Value::Function(dispatch)));
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "send",
            lua.create_function(move |_, (text, opts): (String, Option<Table>)| {
                let wake = match opts {
                    Some(opts) => opts.get::<Option<bool>>("wake")?.unwrap_or(true),
                    None => true,
                };
                c.send_to_agent(text, wake)
            })?,
        )?;
    }
    Ok(())
}
