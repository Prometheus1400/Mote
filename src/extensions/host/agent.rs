//! `mote.agent`: messages to the agent, and checks on what it does.

use std::sync::Arc;

use mlua::{Function, Lua, Table, Value};

use super::{PluginCtx, domain, runtime_err};
use crate::contracts::{MessageDisplay, MessageStatus};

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
                let Some(opts) = opts else {
                    return c.send_to_agent(text, true, None);
                };
                let wake = opts.get::<Option<bool>>("wake")?.unwrap_or(true);
                let display = opts.get::<Option<Table>>("display")?;
                let display = display.map(|table| message_display(&table)).transpose()?;
                c.send_to_agent(text, wake, display)
            })?,
        )?;
    }
    Ok(())
}

fn message_display(table: &Table) -> mlua::Result<MessageDisplay> {
    let status = match table.get::<Option<String>>("status")?.as_deref() {
        None | Some("info") => MessageStatus::Info,
        Some("success") => MessageStatus::Success,
        Some("failed") => MessageStatus::Failed,
        Some(other) => {
            return Err(runtime_err(format!(
                "mote.agent.send: display.status must be \"info\", \"success\" or \"failed\", not {other:?}"
            )));
        }
    };
    let title = table.get::<Option<String>>("title")?;
    if title.as_ref().is_some_and(|title| title.trim().is_empty()) {
        return Err(runtime_err("mote.agent.send: display.title is empty"));
    }
    Ok(MessageDisplay {
        title,
        status,
        body: table.get("body")?,
        tail: table.get::<Option<bool>>("tail")?.unwrap_or(false),
    })
}
